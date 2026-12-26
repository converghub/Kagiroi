use crate::ui::theme::TITLE_BAR_H;
use crate::util::sync::Mutex;
use core::sync::atomic::{AtomicBool, Ordering, fence};
use kagiroi_compat_rt as host;

// Minimal runtime wiring for SURF v2: Control V2 + Damage Ring reader

#[derive(Clone, Copy)]
pub(super) struct BackBuf {
    pub(super) base: usize,
    pub(super) ptr: *mut u32,
    pub(super) stride: usize,
    pub(super) w: usize,
    pub(super) h: usize,
    pub(super) needs_seed: bool,
}
unsafe impl Send for BackBuf {}
unsafe impl Sync for BackBuf {}

#[derive(Clone, Copy)]
pub(super) struct SurfV2Ctx {
    pub(super) win_id: u16,
    pub(super) ctrl_uva: usize,
    pub(super) dmg_hdr_uva: usize,
    pub(super) dmg_size: usize,
    pub(super) pixels: *const u32,
    pub(super) stride: usize,
    pub(super) w: usize,
    pub(super) h: usize,
    pub(super) depth: u16,
    pub(super) front_idx: u8,
    pub(super) back_idx: u8,
    pub(super) fence_last: u32,
    pub(super) zero_copy: bool,
    pub(super) zero_copy_live: bool,
    pub(super) backbuf: BackBuf,
}
unsafe impl Send for SurfV2Ctx {}
unsafe impl Sync for SurfV2Ctx {}

const MAX_SURF_CTX: usize = 4;
#[cfg(target_arch = "aarch64")]
const BACKBUF_UVA_BASE: usize = 0x0000_0003_3800_0000; // base UVA for OS-side back buffers
#[cfg(not(target_arch = "aarch64"))]
const BACKBUF_UVA_BASE: usize = 0x7500_0000; // base UVA for OS-side back buffers
const BACKBUF_SPAN_BYTES: usize = 0x0200_0000; // 32MiB per backbuffer slot
pub(super) static SURF_V2: Mutex<[Option<SurfV2Ctx>; MAX_SURF_CTX]> =
    Mutex::new([None; MAX_SURF_CTX]);
static OS_DEMO_ACTIVE: AtomicBool = AtomicBool::new(false);
static OS_DEMO_DRAWN: AtomicBool = AtomicBool::new(false);
const OS_DEMO_WIN_ID: u16 = 2;

fn backbuf_base_for_slot(slot: usize) -> usize {
    BACKBUF_UVA_BASE + slot.saturating_mul(BACKBUF_SPAN_BYTES)
}

pub(super) fn ensure_backbuffer(ctx: &mut SurfV2Ctx) -> bool {
    let need_bytes = ctx
        .w
        .saturating_mul(ctx.h)
        .saturating_mul(core::mem::size_of::<u32>());
    if need_bytes == 0 {
        return false;
    }
    if need_bytes > BACKBUF_SPAN_BYTES {
        crate::serial_println!(
            "[SURF2] backbuffer too large win={} need={} span={}",
            ctx.win_id,
            need_bytes,
            BACKBUF_SPAN_BYTES
        );
        return false;
    }
    let pages = need_bytes.div_ceil(4096);
    if ctx.backbuf.w == ctx.w && ctx.backbuf.h == ctx.h && ctx.backbuf.stride == ctx.stride {
        return true;
    }
    for i in 0..pages {
        let v = ctx.backbuf.base + i * 4096;
        let _ = host::exo_alloc_and_map_rootless(
            v,
            libos_common::cap::Perm::R | libos_common::cap::Perm::W,
        );
    }
    ctx.backbuf.ptr = ctx.backbuf.base as *mut u32;
    ctx.backbuf.stride = ctx.stride;
    ctx.backbuf.w = ctx.w;
    ctx.backbuf.h = ctx.h;
    ctx.backbuf.needs_seed = true;
    true
}

#[inline]
pub(super) fn front_buffer_ptr(ctx: &SurfV2Ctx) -> *const u32 {
    if ctx.pixels.is_null() {
        return ctx.pixels;
    }
    let stride = ctx.stride;
    let h = ctx.h;
    if stride == 0 || h == 0 {
        return ctx.pixels;
    }
    let depth = ctx.depth.max(1) as usize;
    let idx = (ctx.front_idx as usize).min(depth.saturating_sub(1));
    let offset = stride.saturating_mul(h).saturating_mul(idx);
    unsafe { ctx.pixels.add(offset) }
}

pub(super) fn seed_backbuffer(ctx: &mut SurfV2Ctx) -> bool {
    let src_ptr = front_buffer_ptr(ctx);
    if src_ptr.is_null() || ctx.backbuf.ptr.is_null() {
        return false;
    }
    let src = unsafe { core::slice::from_raw_parts(src_ptr, ctx.h.saturating_mul(ctx.stride)) };
    let dst = unsafe {
        core::slice::from_raw_parts_mut(
            ctx.backbuf.ptr,
            ctx.backbuf.h.saturating_mul(ctx.backbuf.stride),
        )
    };
    let rows = core::cmp::min(ctx.h, ctx.backbuf.h);
    let cols = core::cmp::min(ctx.stride, ctx.backbuf.stride);
    for y in 0..rows {
        let so = y * ctx.stride;
        let doff = y * ctx.backbuf.stride;
        let s = &src[so..so + cols];
        let d = &mut dst[doff..doff + cols];
        d.copy_from_slice(s);
    }
    ctx.backbuf.needs_seed = false;
    true
}
pub fn backbuffer_ref(win_id: u16) -> Option<(*const u32, usize, usize, usize)> {
    let mut ctxs = SURF_V2.lock();
    for ctx in ctxs.iter_mut().flatten() {
        if ctx.win_id != win_id {
            continue;
        }
        if zero_copy_active(ctx) {
            if let Some(front) = front_buffer_ref(ctx) {
                return Some(front);
            }
        }
        if (ctx.backbuf.w == 0 || ctx.backbuf.h == 0) && !ensure_backbuffer(ctx) {
            return None;
        }
        if ctx.backbuf.w == 0 || ctx.backbuf.h == 0 {
            return None;
        }
        if ctx.backbuf.needs_seed {
            let _ = seed_backbuffer(ctx);
        }
        return Some((
            ctx.backbuf.ptr as *const u32,
            ctx.backbuf.stride,
            ctx.backbuf.w,
            ctx.backbuf.h,
        ));
    }
    None
}

#[inline]
pub fn os_demo_active() -> bool {
    OS_DEMO_ACTIVE.load(Ordering::Acquire)
}

#[inline]
pub fn os_demo_needs_initial_draw() -> bool {
    os_demo_active() && !OS_DEMO_DRAWN.load(Ordering::Acquire)
}

pub fn set_zero_copy_target(win_id: Option<u16>) {
    let mut ctxs = SURF_V2.lock();
    for ctx in ctxs.iter_mut().filter_map(|c| c.as_mut()) {
        let want = win_id == Some(ctx.win_id);
        if ctx.zero_copy == want {
            continue;
        }
        ctx.zero_copy = want;
        if !want {
            ctx.backbuf.needs_seed = true;
        }
    }
}

#[inline]
pub(super) fn zero_copy_active(ctx: &mut SurfV2Ctx) -> bool {
    let mut active = ctx.zero_copy;
    if active && (ctx.pixels.is_null() || ctx.w == 0 || ctx.h == 0 || ctx.stride == 0) {
        active = false;
    }
    if active {
        let depth = ctx.depth.max(1) as usize;
        if depth > 1 {
            active = false;
        }
    }
    if ctx.zero_copy_live != active {
        if !active {
            ctx.backbuf.needs_seed = true;
        }
        ctx.zero_copy_live = active;
    }
    active
}

fn front_buffer_ref(ctx: &SurfV2Ctx) -> Option<(*const u32, usize, usize, usize)> {
    if ctx.pixels.is_null() {
        return None;
    }
    let stride = ctx.stride;
    let w = ctx.w;
    let h = ctx.h;
    if stride == 0 || w == 0 || h == 0 {
        return None;
    }
    let depth = ctx.depth.max(1) as usize;
    if depth == 0 {
        return None;
    }
    let idx = (ctx.front_idx as usize).min(depth.saturating_sub(1));
    let offset = stride.saturating_mul(h).saturating_mul(idx);
    fence(Ordering::Acquire);
    let ptr = unsafe { ctx.pixels.add(offset) };
    Some((ptr, stride, w, h))
}

/// OS側だけでバックバッファへ簡易アニメを書き込み、合成要求を出す
pub fn os_demo_tick() {
    if !os_demo_active() {
        return;
    }
    // Animation is intentionally disabled; draw once for initialization only.
    if OS_DEMO_DRAWN.load(Ordering::Acquire) {
        return;
    }
    let Some((ptr, stride, w, h)) = backbuffer_ref(OS_DEMO_WIN_ID) else {
        return;
    };
    let buf = unsafe { core::slice::from_raw_parts_mut(ptr as *mut u32, h.saturating_mul(stride)) };
    // Static fill: dark neutral background.
    for y in 0..h {
        let row_ptr = y * stride;
        for x in 0..w {
            buf[row_ptr + x] = (0xFFu32 << 24) | (0x20 << 16) | (0x22 << 8) | 0x26;
        }
    }
    if let Some(r) = crate::ui::compositor::get_window_rect(OS_DEMO_WIN_ID) {
        let bar_h = TITLE_BAR_H;
        let dest_x = r.x + 1;
        let dest_y = r.y + bar_h + 1;
        let h_clip = core::cmp::min(r.h - bar_h - 2, h as i32);
        if h_clip > 0 {
            crate::ui::compositor::damage_rect(dest_x, dest_y, (w as i32).max(0), h_clip);
        }
    }
    crate::ui::compositor::mark_dirty();
    OS_DEMO_DRAWN.store(true, Ordering::Release);
}
pub fn register(win_id: u16, ctrl_uva: usize) -> bool {
    // Validate control page
    let ctrl = unsafe { &*(ctrl_uva as *const abi::surfv2::CtrlPageV2) };
    if ctrl.magic != abi::surfv2::CTRL_MAGIC || ctrl.version != abi::surfv2::CTRL_VER_V2 {
        crate::serial_println!(
            "[SURF2] register reject magic=0x{:x} ver={}",
            ctrl.magic,
            ctrl.version
        );
        return false;
    }
    let pixels = ctrl.dest_uva as *const u32;
    if pixels.is_null() {
        crate::serial_println!("[SURF2] register dest_uva null");
        return false;
    }
    let dmg_hdr_uva = ctrl.dmg_ring_uva as usize;
    if dmg_hdr_uva == 0 || ctrl.dmg_ring_len == 0 {
        crate::serial_println!(
            "[SURF2] register dmg invalid hdr=0x{:x} len={}",
            dmg_hdr_uva,
            ctrl.dmg_ring_len
        );
        return false;
    }
    crate::serial_println!(
        "[SURF2] register w={} h={} stride={} dest=0x{:x} dmg_len={}",
        ctrl.w,
        ctrl.h,
        ctrl.stride,
        ctrl.dest_uva,
        ctrl.dmg_ring_len
    );
    let stride = ctrl.stride.max(0) as usize;
    let w = ctrl.w.max(0) as usize;
    let h = ctrl.h.max(0) as usize;
    let mut ctxs = SURF_V2.lock();
    let mut slot: Option<usize> = None;
    let mut free: Option<usize> = None;
    for (idx, c) in ctxs.iter().enumerate() {
        if let Some(ctx) = c {
            if ctx.win_id == win_id {
                slot = Some(idx);
                break;
            }
        } else if free.is_none() {
            free = Some(idx);
        }
    }
    let Some(idx) = slot.or(free) else {
        crate::serial_println!("[SURF2] register failed: no ctx slot for win_id={}", win_id);
        return false;
    };
    let base = backbuf_base_for_slot(idx);
    ctxs[idx] = Some(SurfV2Ctx {
        win_id,
        ctrl_uva,
        dmg_hdr_uva,
        dmg_size: ctrl.dmg_ring_len as usize,
        pixels,
        stride,
        w,
        h,
        depth: ctrl.depth,
        front_idx: ctrl.front_idx,
        back_idx: ctrl.back_idx,
        fence_last: 0,
        zero_copy: false,
        zero_copy_live: false,
        backbuf: BackBuf {
            base,
            ptr: base as *mut u32,
            stride,
            w: 0,
            h: 0,
            needs_seed: true,
        },
    });
    true
}
