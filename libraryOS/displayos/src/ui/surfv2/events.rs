use core::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

use super::buffer::{
    SURF_V2, SurfV2Ctx, ensure_backbuffer, front_buffer_ptr, os_demo_needs_initial_draw,
    seed_backbuffer, zero_copy_active,
};
use crate::ui::theme::TITLE_BAR_H;
use crate::{drivers::framebuffer, ui::runtime};

static FENCE_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static SCANOUT_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static SCANOUT_LAST_TSC: AtomicU64 = AtomicU64::new(0);
static SCANOUT_FRAME_COUNT: AtomicU32 = AtomicU32::new(0);
static CTRL_BAD_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static DMG_BAD_LOG_COUNT: AtomicU32 = AtomicU32::new(0);

#[inline]
pub fn is_active_for(win_id: u16) -> bool {
    let ctxs = SURF_V2.lock();
    ctxs.iter()
        .any(|c| c.as_ref().is_some_and(|ctx| ctx.win_id == win_id))
}

#[inline]
fn clamp_rect_to(
    w: usize,
    h: usize,
    mut x: i32,
    mut y: i32,
    mut rw: i32,
    mut rh: i32,
) -> (usize, usize, usize, usize) {
    if rw < 0 {
        rw = 0;
    }
    if rh < 0 {
        rh = 0;
    }
    if x < 0 {
        rw += x;
        x = 0;
    }
    if y < 0 {
        rh += y;
        y = 0;
    }
    let x1 = (x as usize).saturating_add(rw as usize).min(w);
    let y1 = (y as usize).saturating_add(rh as usize).min(h);
    let x0 = (x as usize).min(x1);
    let y0 = (y as usize).min(y1);
    (x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
}

pub fn tick() -> bool {
    let mut ctxs = SURF_V2.lock();
    let mut damaged_any = false;
    for ctx in ctxs.iter_mut().flatten() {
        damaged_any |= tick_ctx(ctx);
    }
    damaged_any
}

pub fn tick_input_budgeted(input_critical: bool) -> bool {
    if !progress_drive_allowed(input_critical) {
        return false;
    }
    tick()
}

pub fn progress_drive_allowed(input_critical: bool) -> bool {
    !input_critical || needs_continuous_draw()
}

fn refresh_ctx_from_ctrl(ctx: &mut SurfV2Ctx, ctrl: &abi::surfv2::CtrlPageV2) {
    let w = ctrl.w.max(0) as usize;
    let h = ctrl.h.max(0) as usize;
    let stride = ctrl.stride.max(0) as usize;
    let pixels = ctrl.dest_uva as *const u32;
    if w != ctx.w || h != ctx.h || stride != ctx.stride || pixels != ctx.pixels {
        ctx.w = w;
        ctx.h = h;
        ctx.stride = stride;
        ctx.pixels = pixels;
        ctx.backbuf.w = 0;
        ctx.backbuf.h = 0;
        ctx.backbuf.needs_seed = true;
    }
    let depth = ctrl.depth.max(1);
    let depth_usize = depth as usize;
    let front_idx = (ctrl.front_idx as usize).min(depth_usize.saturating_sub(1)) as u8;
    let back_idx = (ctrl.back_idx as usize).min(depth_usize.saturating_sub(1)) as u8;
    ctx.depth = depth;
    ctx.front_idx = front_idx;
    ctx.back_idx = back_idx;
}

fn tick_ctx(ctx: &mut SurfV2Ctx) -> bool {
    let ctrl = unsafe { &*(ctx.ctrl_uva as *const abi::surfv2::CtrlPageV2) };
    if ctrl.magic != abi::surfv2::CTRL_MAGIC || ctrl.version != abi::surfv2::CTRL_VER_V2 {
        let n = CTRL_BAD_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if n < 8 || n.is_power_of_two() {
            crate::serial_println!(
                "[SURF2] tick_skip bad_ctrl win={} ctrl=0x{:x} magic=0x{:x} ver={}",
                ctx.win_id,
                ctx.ctrl_uva,
                ctrl.magic,
                ctrl.version
            );
        }
        return false;
    }
    refresh_ctx_from_ctrl(ctx, ctrl);
    let zero_copy = zero_copy_active(ctx);
    if !zero_copy && !ensure_backbuffer(ctx) {
        return false;
    }
    let fence_val = ctrl.fence_id;
    ctx.fence_last = fence_val;
    let advanced = crate::ui::compositor::update_surface_fence(ctx.win_id, fence_val);
    if advanced {
        let n = FENCE_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if n < 8 || n.is_power_of_two() {
            crate::serial_println!("[SURF2] fence win={} value={}", ctx.win_id, fence_val);
        }
        let now = runtime::rdtsc();
        let last = SCANOUT_LAST_TSC.load(Ordering::Relaxed);
        if last == 0 {
            SCANOUT_LAST_TSC.store(now, Ordering::Relaxed);
            SCANOUT_FRAME_COUNT.store(0, Ordering::Relaxed);
        } else {
            let frames = SCANOUT_FRAME_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
            let delta = now.wrapping_sub(last);
            let tsc_hz = framebuffer::hud_tsc_hz();
            let cyc_limit = if tsc_hz > 0 {
                (tsc_hz / 2).max(200_000_000u64)
            } else {
                500_000_000u64
            };
            let frame_limit = 60u32;
            if delta >= cyc_limit || frames >= frame_limit {
                let fps_est = if tsc_hz > 0 && frames > 0 && delta > 0 {
                    ((frames as u128 * tsc_hz as u128) / (delta as u128)).min(u32::MAX as u128)
                        as u32
                } else {
                    0
                };
                let frame_us = if tsc_hz > 0 && frames > 0 {
                    ((delta as u128 * 1_000_000u128) / (frames as u128 * tsc_hz as u128))
                        .min(u32::MAX as u128) as u32
                } else {
                    0
                };
                let log_count = SCANOUT_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
                if log_count < 8 || log_count.is_power_of_two() {
                    crate::serial_println!(
                        "[SURF2] latency fps={} ft_us={} src=tsc",
                        fps_est,
                        frame_us
                    );
                }
                SCANOUT_LAST_TSC.store(now, Ordering::Relaxed);
                SCANOUT_FRAME_COUNT.store(0, Ordering::Relaxed);
            }
        }
    }

    // 初回は外部ピクセル全体をバックバッファへシードし、全面ダメージを発行
    let mut surface_damage = false;
    if ctx.backbuf.needs_seed {
        if zero_copy {
            if let Some(r) = crate::ui::compositor::get_window_rect(ctx.win_id) {
                let bar_h = TITLE_BAR_H;
                let dest_x = r.x + 1;
                let dest_y = r.y + bar_h + 1;
                crate::ui::compositor::damage_rect(dest_x, dest_y, r.w - 2, r.h - bar_h - 2);
                surface_damage = true;
            }
            ctx.backbuf.needs_seed = false;
        } else {
            if seed_backbuffer(ctx) {
                if let Some(r) = crate::ui::compositor::get_window_rect(ctx.win_id) {
                    let bar_h = TITLE_BAR_H;
                    let dest_x = r.x + 1;
                    let dest_y = r.y + bar_h + 1;
                    crate::ui::compositor::damage_rect(dest_x, dest_y, r.w - 2, r.h - bar_h - 2);
                    surface_damage = true;
                }
            }
        }
    }

    // Read ring header
    let hdr = unsafe { &*(ctx.dmg_hdr_uva as *const abi::surfv2::DamageRingHdr) };
    if hdr.magic != abi::surfv2::DMG_MAGIC || hdr.size == 0 {
        let n = DMG_BAD_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if n < 8 || n.is_power_of_two() {
            crate::serial_println!(
                "[SURF2] tick_skip bad_dmg win={} magic=0x{:x} size={}",
                ctx.win_id,
                hdr.magic,
                hdr.size
            );
        }
        return surface_damage;
    }
    let cap = hdr.size as usize;
    // SAFETY: ring buffer immediately follows header
    let buf = (ctx.dmg_hdr_uva + core::mem::size_of::<abi::surfv2::DamageRingHdr>()) as *const u8;
    // Load prod/cons (volatile)
    let prod = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(hdr.prod)) } as usize;
    let cons = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(hdr.cons)) } as usize;
    fence(Ordering::Acquire);
    unsafe {
        static mut DBG_TICKS: u32 = 0;
        if DBG_TICKS < 64 {
            crate::serial_println!(
                "[SURF2][tick] win={} prod={} cons={} size={}",
                ctx.win_id,
                prod,
                cons,
                cap
            );
            DBG_TICKS = DBG_TICKS.saturating_add(1);
        }
    }
    if prod == cons {
        return surface_damage;
    }
    let mut c = cons;
    // Drain up to N rects per tick to keep latency low
    let mut drained_any = false;
    let budget = 256usize;
    let mut n = 0usize;
    while n < budget {
        // need at least 4 bytes len
        if c == prod {
            break;
        }
        // read len (u32 LE) across wrap
        let mut lenb = [0u8; 4];
        for (i, byte) in lenb.iter_mut().enumerate() {
            let off = (c + i) % cap;
            *byte = unsafe { *buf.add(off) };
        }
        let len = u32::from_le_bytes(lenb) as usize;
        if !(16..=4096).contains(&len) {
            // invalid -> skip one byte to resync
            c = (c + 1) % cap;
            continue;
        }
        // wait until full record available
        let avail = if prod >= c {
            prod - c
        } else {
            cap - (c - prod)
        };
        if avail < 4 + len {
            break;
        }
        // read rect payload
        let mut pb = [0u8; 16];
        for (i, byte) in pb.iter_mut().enumerate() {
            let off = (c + 4 + i) % cap;
            *byte = unsafe { *buf.add(off) };
        }
        let x = i32::from_le_bytes([pb[0], pb[1], pb[2], pb[3]]);
        let y = i32::from_le_bytes([pb[4], pb[5], pb[6], pb[7]]);
        let w = i32::from_le_bytes([pb[8], pb[9], pb[10], pb[11]]);
        let h = i32::from_le_bytes([pb[12], pb[13], pb[14], pb[15]]);
        // copy damaged rect from external pixels to OS-side compose buffer
        let (x0, y0, rw, rh) = clamp_rect_to(ctx.w, ctx.h, x, y, w, h);
        if rw > 0 && rh > 0 {
            if !zero_copy {
                // source slice from external pixels
                let src_ptr = front_buffer_ptr(ctx);
                if src_ptr.is_null() {
                    return surface_damage;
                }
                let src = unsafe {
                    core::slice::from_raw_parts(src_ptr, ctx.h.saturating_mul(ctx.stride))
                };
                // destination backbuffer
                let dst = unsafe {
                    core::slice::from_raw_parts_mut(
                        ctx.backbuf.ptr,
                        ctx.backbuf.h.saturating_mul(ctx.backbuf.stride),
                    )
                };
                for row in 0..rh {
                    let sy = y0 + row;
                    let sx = x0;
                    let dy = y0 + row;
                    let dx = x0;
                    let soff = sy.saturating_mul(ctx.stride).saturating_add(sx);
                    let doff = dy.saturating_mul(ctx.backbuf.stride).saturating_add(dx);
                    let len = rw;
                    let s = &src[soff..soff + len];
                    let d = &mut dst[doff..doff + len];
                    d.copy_from_slice(s);
                }
            }
            drained_any = true;
            unsafe {
                static mut DBG_DRAIN: u32 = 0;
                if DBG_DRAIN < 32 {
                    crate::serial_println!(
                        "[SURF2][dmg] win={} x={} y={} w={} h={}",
                        ctx.win_id,
                        x0,
                        y0,
                        rw,
                        rh
                    );
                    DBG_DRAIN = DBG_DRAIN.saturating_add(1);
                }
            }
            if let Some(r) = crate::ui::compositor::get_window_rect(ctx.win_id) {
                let bar_h = TITLE_BAR_H;
                let dest_x = r.x + 1 + x0 as i32;
                let dest_y = r.y + bar_h + 1 + y0 as i32;
                crate::ui::compositor::damage_rect(dest_x, dest_y, rw as i32, rh as i32);
            }
        }
        // advance cons
        c = (c + 4 + len) % cap;
        n += 1;
    }
    // store cons back
    fence(Ordering::Release);
    let hdr_ptr = ctx.dmg_hdr_uva as *const abi::surfv2::DamageRingHdr;
    let cons_ptr = unsafe { core::ptr::addr_of!((*hdr_ptr).cons) as *mut u32 };
    unsafe {
        core::ptr::write_volatile(cons_ptr, c as u32);
    }
    if drained_any {
        crate::ui::compositor::mark_dirty();
    }
    surface_damage || drained_any
}

#[inline]
pub fn is_active() -> bool {
    let ctxs = SURF_V2.lock();
    ctxs.iter().any(|c| c.is_some())
}

/// 外部サーフェスが「今すぐ再描画を要求する」かを判定する。
/// pending ダメージが残っている場合のみ true を返し、単に登録されているだけなら false。
pub fn needs_continuous_draw() -> bool {
    let ctxs = SURF_V2.lock();
    for ctx in ctxs.iter().filter_map(|c| c.as_ref()) {
        let hdr = unsafe { &*(ctx.dmg_hdr_uva as *const abi::surfv2::DamageRingHdr) };
        if hdr.magic != abi::surfv2::DMG_MAGIC || hdr.size == 0 {
            continue;
        }
        let prod = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(hdr.prod)) } as usize;
        let cons = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(hdr.cons)) } as usize;
        fence(Ordering::Acquire);
        if prod != cons {
            return true;
        }
    }
    os_demo_needs_initial_draw()
}
