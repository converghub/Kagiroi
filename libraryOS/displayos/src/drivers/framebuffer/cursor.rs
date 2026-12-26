use core::sync::atomic::Ordering;

use super::{
    GLYPH_H, HUD_MAX_RQ_CORES, HudRunqueueCore, REPAINTING, TEXT_CONSOLE_ENABLED,
    caret_hide_if_visible, clear_screen, cursor_bbox, cursor_hide_if_visible, cursor_move_by,
    cursor_show_if_hidden, draw_pixel, draw_status, fill_rect_rgb, hud_orch_label,
    hud_policy_label, sb_compute_cols, state,
};
use crate::orchestrator;
use libos_common::telemetry_ring as ring;
// Cursor position accessor.
pub fn cursor_xy_px() -> (usize, usize) {
    unsafe {
        (
            (*state::state_ptr()).cursor_x.max(0) as usize,
            (*state::state_ptr()).cursor_y.max(0) as usize,
        )
    }
}

/// Current cursor bounding box in pixels (x,y,w,h).
pub fn cursor_bbox_px() -> Option<(i32, i32, i32, i32)> {
    unsafe {
        if !(*state::state_ptr()).cursor_init_done {
            return None;
        }
        let (x, y, w, h) = cursor_bbox();
        if w == 0 || h == 0 {
            None
        } else {
            Some((x as i32, y as i32, w as i32, h as i32))
        }
    }
}

/// Whether a software cursor overlay is expected to be visible.
pub fn cursor_overlay_active() -> bool {
    unsafe { (*state::state_ptr()).cursor_init_done && (*state::state_ptr()).cursor_visible }
}

/// Set cursor position in absolute pixel coordinates.
pub fn cursor_set_xy_px(x: i32, y: i32) {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() || !(*state::state_ptr()).cursor_init_done {
            return;
        }
    }
    let (cx, cy) = cursor_xy_px();
    let dx = (x - cx as i32).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    let dy = (y - cy as i32).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    if dx != 0 || dy != 0 {
        cursor_move_by(dx, dy);
    }
}

/// Check if current cursor bbox intersects given rect (x,y,w,h in px).
pub fn cursor_intersects_rect(x: i32, y: i32, w: i32, h: i32) -> bool {
    unsafe {
        if w <= 0 || h <= 0 {
            return false;
        }
        let (cx, cy, cw, ch) = cursor_bbox();
        let x0 = core::cmp::max(cx as i32, x);
        let y0 = core::cmp::max(cy as i32, y);
        let x1 = core::cmp::min((cx + cw) as i32, x + w);
        let y1 = core::cmp::min((cy + ch) as i32, y + h);
        x0 < x1 && y0 < y1
    }
}

/// Guard begin: hide cursor only if it intersects the target rect. Returns true if hidden.
pub fn cursor_guard_rect_begin(x: i32, y: i32, w: i32, h: i32) -> bool {
    unsafe {
        if cursor_intersects_rect(x, y, w, h) {
            cursor_hide_if_visible();
            return true;
        }
        false
    }
}

/// Guard end: if it was hidden by begin, show it back.
pub fn cursor_guard_rect_end(was_hidden: bool) {
    unsafe {
        if was_hidden {
            cursor_show_if_hidden();
        }
    }
}

#[inline(always)]
fn hud_write_byte(buf: &mut [u8], n: &mut usize, b: u8) {
    if *n < buf.len() {
        buf[*n] = b;
        *n += 1;
    }
}

#[inline(always)]
fn hud_write_str(buf: &mut [u8], n: &mut usize, s: &str) {
    for &b in s.as_bytes() {
        hud_write_byte(buf, n, b);
    }
}

#[inline(always)]
pub(super) fn hud_write_dec(buf: &mut [u8], n: &mut usize, mut v: u64) {
    let mut tmp = [0u8; 20];
    let mut m = 0;
    if v == 0 {
        tmp[m] = b'0';
        m += 1;
    } else {
        while v > 0 {
            tmp[m] = b'0' + (v % 10) as u8;
            m += 1;
            v /= 10;
        }
    }
    while m > 0 {
        m -= 1;
        hud_write_byte(buf, n, tmp[m]);
    }
}

#[inline(always)]
fn hud_write_sdec(buf: &mut [u8], n: &mut usize, v: i64) {
    if v < 0 {
        hud_write_byte(buf, n, b'-');
        hud_write_dec(buf, n, v.wrapping_neg() as u64);
    } else {
        hud_write_dec(buf, n, v as u64);
    }
}

#[inline(always)]
pub(super) fn hud_write_hex(buf: &mut [u8], n: &mut usize, mut v: u64, digits: usize) {
    let digits = digits.min(16);
    for i in (0..digits).rev() {
        let shift = i * 4;
        let nib = ((v >> shift) & 0xF) as u8;
        hud_write_byte(buf, n, b"0123456789ABCDEF"[nib as usize]);
    }
}

pub fn hud_status_rect_px() -> Option<(i32, i32, i32, i32)> {
    unsafe {
        if !(*state::state_ptr()).hud_enabled {
            return None;
        }
        let info = (*state::state_ptr()).fb_info?;
        let row = (*state::state_ptr()).status_row as i32;
        let y = row.saturating_mul(GLYPH_H as i32);
        let h = GLYPH_H as i32;
        Some((0, y, info.width as i32, h))
    }
}

pub fn hud_render() {
    unsafe {
        if !(*state::state_ptr()).hud_enabled {
            return;
        }
    }
    // Render a compact status line at (*state::state_ptr()).status_row
    // Example: "PF:12  SPAWN:3"
    let mut buf_storage = [0u8; 192];
    let max_cols = sb_compute_cols().max(1);
    let cap = core::cmp::min(buf_storage.len(), max_cols);
    let buf = &mut buf_storage[..cap];
    let mut n = 0usize;
    let now_ms = orchestrator::monotonic_ms();
    unsafe {
        hud_write_str(buf, &mut n, "PF:");
        hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_pf_count);
        hud_write_str(buf, &mut n, "  SPAWN:");
        hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_spawn_count);
        hud_write_str(buf, &mut n, "  ROUTE:");
        if (*state::state_ptr()).hud_route_ring {
            hud_write_str(buf, &mut n, "Ring");
        } else {
            hud_write_str(buf, &mut n, "Serial");
        }
        hud_write_str(buf, &mut n, "  MCP ");
        if (*state::state_ptr()).hud_ops_seen == 0
            || (*state::state_ptr()).hud_ops_ready == 0
            || (*state::state_ptr()).hud_ops_timebase != ring::OPS_TIMEBASE_MONO_MS
        {
            hud_write_str(buf, &mut n, "--");
        } else {
            let last_rx_ms = (*state::state_ptr()).hud_ops_last_rx_ms;
            let now_ms = if (*state::state_ptr()).hud_diag_mono_ms != 0 {
                (*state::state_ptr()).hud_diag_mono_ms
            } else {
                now_ms
            };
            let mut age_valid = false;
            let mut age_ms = 0u64;
            if last_rx_ms != 0 && last_rx_ms <= now_ms {
                age_ms = now_ms.wrapping_sub(last_rx_ms);
                age_valid = true;
            }
            let stale = age_valid && age_ms > 1000;
            if stale {
                hud_write_str(buf, &mut n, "ST");
            } else {
                hud_write_str(buf, &mut n, "RY");
            }
            hud_write_str(buf, &mut n, " age=");
            if age_valid {
                hud_write_dec(buf, &mut n, age_ms);
                hud_write_str(buf, &mut n, "ms");
            } else {
                hud_write_str(buf, &mut n, "--");
            }
            hud_write_str(buf, &mut n, " in=");
            hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_ops_inflight as u64);
            hud_write_str(buf, &mut n, " q=");
            hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_ops_sendq_len as u64);
            hud_write_str(buf, &mut n, " rl=");
            hud_write_dec(
                buf,
                &mut n,
                (*state::state_ptr()).hud_ops_rate_limited_total,
            );
            hud_write_str(buf, &mut n, " err=");
            hud_write_dec(
                buf,
                &mut n,
                (*state::state_ptr()).hud_ops_last_err_code as u64,
            );
        }
        hud_write_str(buf, &mut n, "  UP:");
        hud_write_dec(buf, &mut n, now_ms / 1000);
        hud_write_str(buf, &mut n, "s");
        if (*state::state_ptr()).hud_sched_version != 0 {
            hud_write_str(buf, &mut n, "  SCHED:v=");
            hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_sched_version as u64);
            hud_write_str(buf, &mut n, " q=");
            hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_sched_preempts);
            hud_write_str(buf, &mut n, " tick=");
            hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_sched_ticks);
            hud_write_str(buf, &mut n, " uPF=");
            hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_sched_user_pf);
            if (*state::state_ptr()).hud_sched_version >= 2 {
                hud_write_str(buf, &mut n, " lastPF@");
                hud_write_hex(
                    buf,
                    &mut n,
                    (*state::state_ptr()).hud_sched_last_pf_addr,
                    12,
                );
                hud_write_str(buf, &mut n, "/");
                hud_write_hex(
                    buf,
                    &mut n,
                    (*state::state_ptr()).hud_sched_last_pf_code as u64,
                    4,
                );
                if (*state::state_ptr()).hud_sched_last_pf_pid != 0 {
                    hud_write_str(buf, &mut n, " pid=");
                    hud_write_dec(
                        buf,
                        &mut n,
                        (*state::state_ptr()).hud_sched_last_pf_pid as u64,
                    );
                }
            }
            if (*state::state_ptr()).hud_runqueue_count > 0 {
                hud_write_str(buf, &mut n, " rq:");
                let display = (*state::state_ptr()).hud_runqueue_count.min(2);
                for idx in 0..display {
                    let info = (*state::state_ptr()).hud_runqueue[idx];
                    if !info.is_active() {
                        continue;
                    }
                    hud_write_str(buf, &mut n, " C");
                    hud_write_dec(buf, &mut n, info.core as u64);
                    hud_write_byte(buf, &mut n, b'(');
                    hud_write_str(buf, &mut n, hud_policy_label(info.policy));
                    hud_write_byte(buf, &mut n, b')');
                    hud_write_byte(buf, &mut n, b':');
                    if info.next_hint != 0 {
                        hud_write_dec(buf, &mut n, info.next_hint as u64);
                        hud_write_str(buf, &mut n, "->");
                    }
                    hud_write_byte(buf, &mut n, b'[');
                    let mut emitted = false;
                    for head in info.head.iter() {
                        if *head == 0 {
                            continue;
                        }
                        if emitted {
                            hud_write_byte(buf, &mut n, b',');
                        }
                        hud_write_dec(buf, &mut n, *head as u64);
                        emitted = true;
                    }
                    if !emitted {
                        hud_write_byte(buf, &mut n, b'-');
                    }
                    hud_write_byte(buf, &mut n, b']');
                }
            }
        }
        // Append ABI short form when available
        if (*state::state_ptr()).abi_major != 0 || (*state::state_ptr()).abi_minor != 0 {
            hud_write_str(buf, &mut n, "  ABI:");
            hud_write_dec(buf, &mut n, (*state::state_ptr()).abi_major as u64);
            hud_write_str(buf, &mut n, ".");
            hud_write_dec(buf, &mut n, (*state::state_ptr()).abi_minor as u64);
        }
        // Append GUI metrics when available
        if (*state::state_ptr()).hud_gui_frames != 0 || (*state::state_ptr()).hud_gui_cyc_avg != 0 {
            // 変換: 平均描画サイクル -> ft(ms), fps
            let hz = (*state::state_ptr()).hud_tsc_hz.max(1);
            let cyc = (*state::state_ptr()).hud_gui_cyc_avg.max(1);
            // ft_ms_x10 = cycles * 10000 / hz （小数1位まで）
            let ft_x10 = cyc.saturating_mul(10_000).saturating_div(hz);
            let ft_ms = ft_x10 / 10;
            let ft_d = ft_x10 % 10;
            // fps ≈ hz / cycles
            let fps = hz.saturating_div(cyc);

            hud_write_str(buf, &mut n, "  GUI:");
            hud_write_str(buf, &mut n, "f=");
            hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_gui_frames as u64);
            hud_write_str(buf, &mut n, " ft=");
            hud_write_dec(buf, &mut n, ft_ms);
            hud_write_str(buf, &mut n, ".");
            hud_write_dec(buf, &mut n, ft_d);
            hud_write_str(buf, &mut n, "ms fps=");
            hud_write_dec(buf, &mut n, fps);
        }
        let show_rt = (*state::state_ptr()).hud_rt_in_enq != 0
            || (*state::state_ptr()).hud_rt_ren_enq != 0
            || (*state::state_ptr()).hud_rt_in_len != 0
            || (*state::state_ptr()).hud_rt_ren_len != 0
            || (*state::state_ptr()).hud_rt_ren_pending != 0
            || (*state::state_ptr()).hud_rt_ptr_seen != 0
            || (*state::state_ptr()).hud_rt_last_input_age_ms != 0;
        if show_rt {
            hud_write_str(buf, &mut n, "  RT:");
            hud_write_str(buf, &mut n, "i=");
            hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_rt_in_enq);
            if (*state::state_ptr()).hud_rt_in_drop != 0 {
                hud_write_str(buf, &mut n, "!");
                hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_rt_in_drop);
            }
            hud_write_str(buf, &mut n, " r=");
            hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_rt_ren_enq);
            if (*state::state_ptr()).hud_rt_ren_drop != 0 {
                hud_write_str(buf, &mut n, "!");
                hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_rt_ren_drop);
            }
            hud_write_str(buf, &mut n, " age=");
            if (*state::state_ptr()).hud_rt_last_input_age_ms == 0 {
                hud_write_str(buf, &mut n, "--");
            } else {
                hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_rt_last_input_age_ms);
                hud_write_str(buf, &mut n, "ms");
            }
            hud_write_str(buf, &mut n, " q=");
            hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_rt_in_len as u64);
            hud_write_byte(buf, &mut n, b'/');
            hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_rt_ren_len as u64);
            if (*state::state_ptr()).hud_rt_ren_pending != 0 {
                hud_write_str(buf, &mut n, " p=1");
            }
            if (*state::state_ptr()).hud_rt_ptr_seen != 0 {
                hud_write_str(buf, &mut n, " ptr=");
                hud_write_sdec(buf, &mut n, (*state::state_ptr()).hud_rt_ptr_x as i64);
                hud_write_byte(buf, &mut n, b',');
                hud_write_sdec(buf, &mut n, (*state::state_ptr()).hud_rt_ptr_y as i64);
                hud_write_str(buf, &mut n, " b=");
                hud_write_hex(buf, &mut n, (*state::state_ptr()).hud_rt_ptr_btn as u64, 2);
            }
        }

        // Ordinance HUD (resource/lease/doorbell/gate/commit-ish)
        if (*state::state_ptr()).hud_caps_total != 0
            || (*state::state_ptr()).hud_lease_active != 0
            || (*state::state_ptr()).hud_lease_revoking != 0
            || (*state::state_ptr()).hud_lease_revoked != 0
            || (*state::state_ptr()).hud_db_total != 0
            || (*state::state_ptr()).hud_orch_state != 0
            || (*state::state_ptr()).hud_spec_hash_valid != 0
        {
            hud_write_str(buf, &mut n, "  C:");
            hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_caps_total as u64);
            if (*state::state_ptr()).hud_lease_known {
                hud_write_str(buf, &mut n, " L:");
                hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_lease_active as u64);
                hud_write_byte(buf, &mut n, b'/');
                hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_lease_revoking as u64);
                hud_write_byte(buf, &mut n, b'/');
                hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_lease_revoked as u64);
            }
            hud_write_str(buf, &mut n, " DB:");
            hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_db_active as u64);
            hud_write_str(buf, &mut n, " t=");
            hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_db_total);
            if (*state::state_ptr()).hud_db_suppressed != 0 {
                hud_write_str(buf, &mut n, "!");
                hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_db_suppressed);
            }
            if (*state::state_ptr()).hud_db_coalesced != 0 {
                hud_write_str(buf, &mut n, " c=");
                hud_write_dec(buf, &mut n, (*state::state_ptr()).hud_db_coalesced);
            }
            hud_write_str(buf, &mut n, " G:");
            hud_write_str(
                buf,
                &mut n,
                hud_orch_label((*state::state_ptr()).hud_orch_state),
            );
            if (*state::state_ptr()).hud_spec_hash_valid != 0 {
                hud_write_str(buf, &mut n, " H:");
                hud_write_hex(
                    buf,
                    &mut n,
                    (*state::state_ptr()).hud_spec_hash_prefix as u64,
                    8,
                );
            }
        }
    }
    // draw the status line
    let s = core::str::from_utf8(&buf[..n]).unwrap_or("");
    draw_status(s);
}

pub fn hud_update_scheduler(t: ioos::sched::SchedulerTelemetry) {
    unsafe {
        (*state::state_ptr()).hud_sched_version = t.version;
        (*state::state_ptr()).hud_sched_preempts = t.quantum_preempts;
        (*state::state_ptr()).hud_sched_ticks = t.scheduler_ticks;
        (*state::state_ptr()).hud_sched_user_pf = t.user_page_faults;
        (*state::state_ptr()).hud_sched_last_pf_addr = t.last_user_page_fault_addr;
        (*state::state_ptr()).hud_sched_last_pf_code = t.last_user_page_fault_code;
        (*state::state_ptr()).hud_sched_last_pf_pid = t.last_user_page_fault_pid;
    }
}

pub fn hud_update_runqueues(summary: &[ioos::sched::RunqueueCoreSnapshot]) {
    unsafe {
        let mut next_slot = 0usize;
        let mut changed = false;
        for snapshot in summary.iter() {
            if next_slot >= HUD_MAX_RQ_CORES {
                break;
            }
            let info = HudRunqueueCore::from_snapshot(snapshot);
            if !info.is_active() {
                continue;
            }
            if (*state::state_ptr()).hud_runqueue[next_slot] != info {
                (*state::state_ptr()).hud_runqueue[next_slot] = info;
                changed = true;
            }
            next_slot += 1;
        }
        for idx in next_slot..HUD_MAX_RQ_CORES {
            if (*state::state_ptr()).hud_runqueue[idx].is_active() {
                (*state::state_ptr()).hud_runqueue[idx] = HudRunqueueCore::empty();
                changed = true;
            }
        }
        if (*state::state_ptr()).hud_runqueue_count != next_slot {
            (*state::state_ptr()).hud_runqueue_count = next_slot;
            changed = true;
        }
        if changed {
            crate::serial_println!(
                "[SCHED][RQ] summary updated cores={}",
                (*state::state_ptr()).hud_runqueue_count
            );
            for entry in (*state::state_ptr())
                .hud_runqueue
                .iter()
                .take((*state::state_ptr()).hud_runqueue_count)
            {
                crate::serial_println!(
                    "[SCHED][RQ] core={} policy={} len={} next={} head0={} head1={} head2={}",
                    entry.core,
                    hud_policy_label(entry.policy),
                    entry.len,
                    entry.next_hint,
                    entry.head[0],
                    entry.head[1],
                    entry.head[2]
                );
            }
            hud_render();
        }
    }
}

pub fn hud_update_ordinance(
    caps_total: u32,
    lease: Option<abi::lease::LeaseStatsV1>,
    doorbell: abi::eventtx::EventTxStatsV1,
    orch_state: u8,
    spec_hash_prefix: u32,
) {
    unsafe {
        let mut changed = false;
        if (*state::state_ptr()).hud_lease_known != lease.is_some() {
            (*state::state_ptr()).hud_lease_known = lease.is_some();
            changed = true;
        }
        let lease = lease.unwrap_or_default();
        if (*state::state_ptr()).hud_caps_total != caps_total {
            (*state::state_ptr()).hud_caps_total = caps_total;
            changed = true;
        }
        if (*state::state_ptr()).hud_lease_active != lease.active
            || (*state::state_ptr()).hud_lease_revoking != lease.revoking
            || (*state::state_ptr()).hud_lease_revoked != lease.revoked
        {
            (*state::state_ptr()).hud_lease_active = lease.active;
            (*state::state_ptr()).hud_lease_revoking = lease.revoking;
            (*state::state_ptr()).hud_lease_revoked = lease.revoked;
            changed = true;
        }
        if (*state::state_ptr()).hud_db_active != doorbell.active_events
            || (*state::state_ptr()).hud_db_total != doorbell.signals_total
            || (*state::state_ptr()).hud_db_suppressed != doorbell.signals_suppressed
            || (*state::state_ptr()).hud_db_coalesced != doorbell.signals_coalesced
        {
            (*state::state_ptr()).hud_db_active = doorbell.active_events;
            (*state::state_ptr()).hud_db_total = doorbell.signals_total;
            (*state::state_ptr()).hud_db_suppressed = doorbell.signals_suppressed;
            (*state::state_ptr()).hud_db_coalesced = doorbell.signals_coalesced;
            changed = true;
        }
        if (*state::state_ptr()).hud_orch_state != orch_state {
            (*state::state_ptr()).hud_orch_state = orch_state;
            changed = true;
        }
        if (*state::state_ptr()).hud_spec_hash_valid == 0
            || (*state::state_ptr()).hud_spec_hash_prefix != spec_hash_prefix
        {
            (*state::state_ptr()).hud_spec_hash_prefix = spec_hash_prefix;
            (*state::state_ptr()).hud_spec_hash_valid = 1;
            changed = true;
        }
        if changed {
            hud_render();
        }
    }
}

/// 前景色・背景色を設定（RGB）
pub fn set_colors(fg: [u8; 3], bg: [u8; 3]) {
    unsafe {
        (*state::state_ptr()).cur_fg_rgb = fg;
        (*state::state_ptr()).cur_bg_rgb = bg;
        // 更新をデフォルトにも反映（ANSIリセット時に戻す基準）
        (*state::state_ptr()).def_fg_rgb = fg;
        (*state::state_ptr()).def_bg_rgb = bg;
    }
}

#[inline(always)]
pub fn repaint_begin() {
    REPAINTING.store(true, Ordering::SeqCst);
    // 描画中はマウスカーソルを隠す（下地復元）
    unsafe {
        cursor_hide_if_visible();
        // テキストケアットも隠す（下地復元）
        caret_hide_if_visible();
    }
}
#[inline(always)]
pub fn repaint_end() {
    // まず描画フェーズを終了したことを示し、その後にカーソルを最終位置で表示
    REPAINTING.store(false, Ordering::SeqCst);
    unsafe {
        cursor_show_if_hidden();
    }
}

pub fn text_console_set_enabled(on: bool) {
    TEXT_CONSOLE_ENABLED.store(on, Ordering::Release);
}
pub fn text_console_enabled() -> bool {
    TEXT_CONSOLE_ENABLED.load(Ordering::Acquire)
}
#[inline(always)]
pub fn is_repainting() -> bool {
    REPAINTING.load(Ordering::Acquire)
}

/// テーマを適用（light=true: 明るい配色、false: 暗い配色）
pub fn apply_theme(light: bool) {
    repaint_begin();
    unsafe {
        (*state::state_ptr()).theme_light = light;
    }
    if light {
        // 白文字/紺背景から、暗めの背景＋明るい文字に（見やすさ重視）
        set_colors([0, 0, 0], [220, 220, 220]);
    } else {
        // 暗色テーマ（デフォルト相当）: 明るい文字/暗い背景
        set_colors([200, 255, 200], [0, 0, 0]);
    }
    // 画面をクリアしてテーマ反映を明確化
    clear_screen();
    draw_status(" Kagiroi DisplayOS | theme applied ");
    repaint_end();
}

/// テーマをトグル（ライト←→ダーク）
pub fn toggle_theme() {
    let new_light = unsafe { !(*state::state_ptr()).theme_light };
    apply_theme(new_light);
}

// --- Modern theme helpers (light, minimal, subtle gradient) ---

#[inline(always)]
fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    let af = a as f32;
    let bf = b as f32;
    ((af + (bf - af) * t).clamp(0.0, 255.0)) as u8
}

/// Fill a rectangle with the same diagonal gradient used for the full screen.
pub fn fill_gradient_diagonal_rect(x: i32, y: i32, w: i32, h: i32, c0: [u8; 3], c1: [u8; 3]) {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() {
            return;
        }
        let Some(info) = (*state::state_ptr()).fb_info else {
            return;
        };
        let fbw = info.width as i32;
        let fbh = info.height as i32;
        if fbw <= 0 || fbh <= 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(fbw);
        let y1 = (y + h).min(fbh);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let denom = (fbw + fbh) as f32;
        if denom <= 0.0 {
            return;
        }
        for yy in y0..y1 {
            for xx in x0..x1 {
                let t = ((xx + yy) as f32) / denom;
                let r = lerp_u8(c0[0], c1[0], t);
                let g = lerp_u8(c0[1], c1[1], t);
                let b = lerp_u8(c0[2], c1[2], t);
                draw_pixel(xx as usize, yy as usize, [r, g, b]);
            }
        }
    }
}

/// Fill a rounded rectangle (solid) with a small integer radius.
pub fn fill_round_rect_rgb(x: i32, y: i32, w: i32, h: i32, radius: i32, rgb: [u8; 3]) {
    if w <= 0 || h <= 0 {
        return;
    }
    let r = radius.max(0).min(w / 2).min(h / 2);
    if r <= 0 {
        fill_rect_rgb(x, y, w, h, rgb);
        return;
    }
    // Center + side strips
    fill_rect_rgb(x + r, y, w - 2 * r, h, rgb);
    fill_rect_rgb(x, y + r, r, h - 2 * r, rgb);
    fill_rect_rgb(x + w - r, y + r, r, h - 2 * r, rgb);

    // Rounded corners (quarter circle)
    let r2 = (r - 1) * (r - 1);
    for dy in 0..r {
        for dx in 0..r {
            if dx * dx + dy * dy <= r2 {
                let x0 = x + r - 1 - dx;
                let y0 = y + r - 1 - dy;
                let x1 = x + w - r + dx;
                let y1 = y + r - 1 - dy;
                let x2 = x + r - 1 - dx;
                let y2 = y + h - r + dy;
                let x3 = x + w - r + dx;
                let y3 = y + h - r + dy;
                draw_pixel(x0 as usize, y0 as usize, rgb);
                draw_pixel(x1 as usize, y1 as usize, rgb);
                draw_pixel(x2 as usize, y2 as usize, rgb);
                draw_pixel(x3 as usize, y3 as usize, rgb);
            }
        }
    }
}

pub(super) fn draw_accent_top_line(color: [u8; 3]) {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() {
            return;
        }
        if let Some(info) = (*state::state_ptr()).fb_info {
            let w = info.width as usize;
            for x in 0..w {
                draw_pixel(x, 0, color);
                draw_pixel(x, 1, color);
            }
        }
    }
}

// =====================
