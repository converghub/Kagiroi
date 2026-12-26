use core::sync::atomic::{AtomicBool, Ordering};

use super::state;
use kagiroi_compat_rt::sys_mmap;
use libos_common::{MmapFlags, MmapProt};
use libos_common::{
    bootinfo::{BootFbInfo, BootInfo},
    cap::{Capability, Rights},
    resid::ResId,
};
use noto_sans_mono_bitmap::{FontWeight, RasterHeight, get_raster_width};

// =====================
// Text occlusion (clip windows): skip text drawing inside registered rects
// =====================
#[derive(Clone, Copy)]
pub struct ClipRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
pub(crate) static TEXT_NO_OCCLUSION: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(super) enum FbCapError {
    BootInfoMissing,
    FbInfoInvalid,
    CapabilityRightsMissing(u32),
    CapabilitySetIncomplete { expected: usize, found: usize },
    CapabilityNotContiguous { prev: u32, current: u32 },
}

pub(super) fn report_fb_cap_error(err: FbCapError) {
    use FbCapError::*;
    match err {
        BootInfoMissing => {
            crate::serial_println!("[GUI] fb_cap_error: bootinfo missing");
        }
        FbInfoInvalid => {
            crate::serial_println!("[GUI] fb_cap_error: framebuffer info invalid");
        }
        CapabilityRightsMissing(res_id) => {
            crate::serial_println!(
                "[GUI] fb_cap_error: rights missing for res_id=0x{:08x}",
                res_id
            );
        }
        CapabilitySetIncomplete { expected, found } => {
            crate::serial_println!(
                "[GUI] fb_cap_error: incomplete set expected={} found={}",
                expected,
                found
            );
        }
        CapabilityNotContiguous { prev, current } => {
            crate::serial_println!(
                "[GUI] fb_cap_error: non contiguous PFN prev=0x{:x} current=0x{:x}",
                prev,
                current
            );
        }
    }
}

#[inline]
pub(super) unsafe fn fb_caps_slice() -> Option<&'static [Capability]> {
    unsafe { (*state::state_ptr()).fb_page_caps }
}

pub(super) fn compute_fb_needed_pages(info: &BootFbInfo) -> usize {
    let pitch = info.pitch as usize;
    let height = info.height as usize;
    if pitch == 0 || height == 0 {
        return 0;
    }
    pitch
        .checked_mul(height)
        .and_then(|bytes| bytes.checked_add(0xFFF))
        .map(|bytes| bytes >> 12)
        .unwrap_or(0)
}

const SHADOW_MAX_BYTES: usize = 64 * 1024 * 1024;
const SHADOW_PAGE_SIZE: usize = 4096;

/// The first boot frame draws directly into scanout. Prepare double buffering
/// afterwards, before the shell can select a renderer or switch scanout modes.
pub(crate) fn prepare_shadow_buffer() {
    let info = unsafe {
        let state = &*state::state_ptr();
        if state.scanout_buffer.is_null() || !state.shadow_buffer.is_null() {
            return;
        }
        let Some(info) = state.fb_info else { return };
        info
    };
    let pitch = info.pitch as usize;
    let height = info.height as usize;
    if pitch == 0 || height == 0 {
        return;
    }
    let bytes = pitch.saturating_mul(height);
    if bytes == 0 || bytes > SHADOW_MAX_BYTES {
        crate::serial_println!(
            "[GUI][FB] shadow skip bytes=0x{:x} max=0x{:x}",
            bytes as u64,
            SHADOW_MAX_BYTES as u64
        );
        return;
    }
    let map_len = bytes.saturating_add(SHADOW_PAGE_SIZE - 1) & !(SHADOW_PAGE_SIZE - 1);
    if map_len == 0 {
        return;
    }
    let prot = (MmapProt::READ | MmapProt::WRITE).to_raw();
    let flags = (MmapFlags::PRIVATE | MmapFlags::ANONYMOUS).to_raw();
    let ptr = match sys_mmap(0, map_len, prot, flags, -1, 0) {
        Ok(addr) => addr as *mut u8,
        Err(_) => {
            crate::serial_println!(
                "[GUI][FB] shadow mmap failed bytes=0x{:x} map=0x{:x}",
                bytes as u64,
                map_len as u64
            );
            return;
        }
    };
    unsafe {
        (*state::state_ptr()).shadow_buffer = ptr;
        (*state::state_ptr()).shadow_len = bytes;
    }
    crate::serial_println!(
        "[GUI][FB] shadow mmap bytes=0x{:x} map=0x{:x}",
        bytes as u64,
        map_len as u64
    );
}

pub(super) fn collect_framebuffer_caps(
    boot_info: &BootInfo,
    fb_info: &BootFbInfo,
) -> Result<&'static [Capability], FbCapError> {
    let caps = unsafe { boot_info.cap_array() };
    let slice = validate_framebuffer_cap_window(caps, fb_info)?;
    crate::serial_println!(
        "[VIRTIO] fb_caps count={} base_pfn=0x{:x}",
        slice.len(),
        ResId(fb_info.fb_range_cap.res_id).payload()
    );
    let leaked: &'static [Capability] = unsafe { core::mem::transmute(slice) };
    unsafe {
        (*state::state_ptr()).fb_page_caps = Some(leaked);
    }
    Ok(leaked)
}

fn validate_framebuffer_cap_window<'a>(
    caps: &'a [Capability],
    fb_info: &BootFbInfo,
) -> Result<&'a [Capability], FbCapError> {
    let needed_pages = compute_fb_needed_pages(fb_info);
    if needed_pages == 0 {
        return Err(FbCapError::FbInfoInvalid);
    }
    let base_res = ResId(fb_info.fb_range_cap.res_id);
    if base_res.ty() != 0 {
        return Err(FbCapError::FbInfoInvalid);
    }
    let base_pfn = base_res.payload();
    if needed_pages > caps.len() {
        return Err(FbCapError::CapabilitySetIncomplete {
            expected: needed_pages,
            found: caps.len(),
        });
    }
    let required = Rights::R | Rights::W | Rights::M;
    let max_start = caps.len() - needed_pages;
    for start in 0..=max_start {
        let mut ok = true;
        for offset in 0..needed_pages {
            let cap = &caps[start + offset];
            let res = ResId(cap.res_id);
            if res.ty() != 0 {
                ok = false;
                break;
            }
            let offset = u32::try_from(offset).map_err(|_| FbCapError::FbInfoInvalid)?;
            let expected_pfn = base_pfn
                .checked_add(offset)
                .ok_or(FbCapError::FbInfoInvalid)?;
            let expected_res = ResId::try_make(0, expected_pfn).ok_or(FbCapError::FbInfoInvalid)?;
            if res != expected_res {
                ok = false;
                break;
            }
            let rights = Rights::from_bits_truncate(cap.rights);
            if !rights.contains(required) {
                return Err(FbCapError::CapabilityRightsMissing(cap.res_id));
            }
        }
        if ok {
            return Ok(&caps[start..start + needed_pages]);
        }
    }

    Err(FbCapError::CapabilitySetIncomplete {
        expected: needed_pages,
        found: 0,
    })
}

pub(super) fn write_uint(buf: &mut [u8], mut value: u64) -> usize {
    let mut tmp = [0u8; 20];
    let mut len = 0usize;
    if value == 0 {
        tmp[len] = b'0';
        len += 1;
    } else {
        while value > 0 {
            tmp[len] = b'0' + (value % 10) as u8;
            len += 1;
            value /= 10;
        }
    }
    let mut written = 0usize;
    for i in (0..len).rev() {
        if written < buf.len() {
            buf[written] = tmp[i];
        }
        written += 1;
    }
    written
}

pub(super) fn write_hex(buf: &mut [u8], value: u64) -> usize {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut written = 0usize;
    for i in (0..16).rev() {
        if written < buf.len() {
            let digit = ((value >> (i * 4)) & 0xF) as usize;
            buf[written] = HEX[digit];
        }
        written += 1;
    }
    written
}

#[inline]
pub fn set_text_occlusion(rects: &[ClipRect]) {
    unsafe {
        let state = &mut *state::state_ptr();
        let n = rects.len().min(state.clip_rects.len());
        state.clip_rects[..n].copy_from_slice(&rects[..n]);
        state.clip_count = n;
    }
}

#[inline]
pub(super) fn cell_occluded_px(x: i32, y: i32, w: i32, h: i32) -> bool {
    if TEXT_NO_OCCLUSION.load(Ordering::Relaxed) {
        return false;
    }
    unsafe {
        let state = &mut *state::state_ptr();
        for i in 0..state.clip_count {
            let r = state.clip_rects[i];
            let nx = core::cmp::max(x, r.x);
            let ny = core::cmp::max(y, r.y);
            let rx = core::cmp::min(x + w, r.x + r.hyp_w());
            let ry = core::cmp::min(y + h, r.y + r.hyp_h());
            if nx < rx && ny < ry {
                return true;
            }
        }
    }
    false
}

// helpers to avoid repeating additions on ClipRect
impl ClipRect {
    #[inline]
    fn hyp_w(&self) -> i32 {
        self.w
    }
    #[inline]
    fn hyp_h(&self) -> i32 {
        self.h
    }
}

pub(super) const WIDTH: usize = 60; // 16x16フォントに合わせて調整
pub(super) const HEIGHT: usize = 25;

// Original scanout framebuffer (UEFI GOP memory). (*state::state_ptr()).fb_buffer may be redirected.
// Optional shadow buffer for double-buffered composition.
pub(crate) static SHADOW_ENABLED: AtomicBool = AtomicBool::new(false);

// ===== Text debug logging (serial) =====
pub(super) const TEXTDBG: bool = false; // 詳細ログ ON/OFF
pub(crate) static TEXT_CONSOLE_ENABLED: AtomicBool = AtomicBool::new(true);
#[inline(always)]
pub(super) fn textdbg_ln(msg: &str) {
    if TEXTDBG {
        crate::serial_println!("[TEXTDBG] {}", msg);
    }
}

// ユーザ空間のフレームバッファ仮想基底アドレス（EXO-ABI: 低位カノニカル）
// ルートレス許可帯（rootless window）内の未使用領域を選ぶ
#[cfg(target_arch = "aarch64")]
pub(super) const FB_VADDR_BASE: usize = 0x0000_0003_2000_0000;
#[cfg(not(target_arch = "aarch64"))]
pub(super) const FB_VADDR_BASE: usize = 0x7000_0000;

pub(crate) const FONT_WEIGHT: FontWeight = FontWeight::Regular;
pub(crate) const FONT_HEIGHT: RasterHeight = RasterHeight::Size16;
/// The display's scale, fixed when the image is built (`run --scale`).
pub(crate) const UI_SCALE: libos_common::display_scale::DisplayScale =
    libos_common::build_display_scale!();
/// The terminal's text cell in device pixels: the bitmap face's 9 x 16 at
/// scale one, and that many units at any other scale.
pub(crate) const GLYPH_W: usize = UI_SCALE.cell().0;
pub(crate) const GLYPH_H: usize = UI_SCALE.cell().1;
const _: () = assert!(
    get_raster_width(FONT_WEIGHT, FONT_HEIGHT) == libos_common::display_scale::BASE_CELL.0 as usize
        && FONT_HEIGHT.val() == libos_common::display_scale::BASE_CELL.1 as usize
);
// Sealed work is compared with a 1x reference. Interactive GPU frames
// can also record a layout directly at 2x, including the glyph atlas.
const _: () = assert!(
    UI_SCALE.is_one() || !cfg!(feature = "mac-graphics-workload"),
    "the sealed graphics workload requires scale 1"
);
const _: () = assert!(
    matches!(UI_SCALE.quarters(), 4 | 8) || !cfg!(feature = "dawn-virgl"),
    "a fractional KAGIROI_UI_SCALE_QUARTERS needs the CPU renderer"
);

// 現在の描画色（RGB）。既定は白/黒
pub(crate) static REPAINTING: AtomicBool = AtomicBool::new(false);
// スクロールバックへの蓄積を一時停止（HUD/ステータス描画中など）
pub(crate) static SB_SUPPRESS: AtomicBool = AtomicBool::new(false);
// 直前に描いたカーソル下線の位置（消去用）
// テキストケアット（挿入位置）の直前位置（消去用）
// ケアット背景保存用（最大32bpp想定）。8x16 glyph → 128px → 512B。

// --- HUD counters (minimal) ---
// --- Ordinance HUD (P1.5-9) ---
const HUD_RUNQUEUE_HEAD: usize = 3;
pub(crate) const HUD_MAX_RQ_CORES: usize = ioos::sched::MAX_CORES_SUPPORTED;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct HudRunqueueCore {
    pub(super) active: bool,
    pub(super) core: u8,
    pub(super) policy: u8,
    pub(super) len: u8,
    pub(super) next_hint: u32,
    pub(super) head: [u32; HUD_RUNQUEUE_HEAD],
}

impl HudRunqueueCore {
    pub(crate) const fn empty() -> Self {
        Self {
            active: false,
            core: 0,
            policy: 0,
            len: 0,
            next_hint: 0,
            head: [0; HUD_RUNQUEUE_HEAD],
        }
    }

    pub(crate) fn from_snapshot(snapshot: &ioos::sched::RunqueueCoreSnapshot) -> Self {
        let mut out = Self::empty();
        out.core = snapshot.core as u8;
        out.policy = hud_policy_code(snapshot.policy);
        out.len = snapshot.active_len.min(u8::MAX as usize) as u8;
        out.next_hint = snapshot.next_hint.unwrap_or(0);
        out.active = snapshot.active_len > 0 || snapshot.next_hint.is_some();
        for (idx, head_slot) in out.head.iter_mut().enumerate() {
            if idx < snapshot.active_len {
                let task = snapshot.tasks[idx];
                if task.alive {
                    *head_slot = task.pid;
                }
            }
        }
        out
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active
    }
}

fn hud_policy_code(policy: ioos::sched::Policy) -> u8 {
    match policy {
        ioos::sched::Policy::RoundRobin => 0,
        ioos::sched::Policy::Weighted => 1,
    }
}

pub(super) fn hud_policy_label(code: u8) -> &'static str {
    match code {
        0 => "RR",
        1 => "WT",
        _ => "?",
    }
}

pub(super) fn hud_orch_label(state: u8) -> &'static str {
    use orchestratoros::client::OrchestratorState;
    match state {
        x if x == OrchestratorState::ColdBoot as u8 => "cold",
        x if x == OrchestratorState::Identify as u8 => "id",
        x if x == OrchestratorState::Mount as u8 => "mnt",
        x if x == OrchestratorState::Runtime as u8 => "run",
        x if x == OrchestratorState::Degraded as u8 => "deg",
        x if x == OrchestratorState::Recovery as u8 => "rcv",
        _ => "?",
    }
}
// GUI/compositor metrics (last reported window)

// --- ABI version (from BootInfo) ---
