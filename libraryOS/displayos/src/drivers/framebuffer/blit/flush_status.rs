#[inline(always)]
pub(super) fn fast_fill_32bpp_rows(
    base: *mut u8,
    pitch: usize,
    width: usize,
    height: usize,
    color: u32,
) {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let two_px: u64 = (color as u64) | ((color as u64) << 32);
        let bytes_per_row = width * 4;
        let qwords_per_row = bytes_per_row / 8;
        let tail = (bytes_per_row & 7) != 0;
        for y in 0..height {
            let mut row_ptr = base.add(y * pitch);
            core::arch::asm!(
                "rep stosq",
                in("rax") two_px,
                inout("rdi") row_ptr => _,
                inout("rcx") qwords_per_row => _,
                options(nostack, preserves_flags)
            );
            if tail {
                core::ptr::write_unaligned(row_ptr as *mut u32, color);
            }
        }
    }

    #[cfg(not(target_arch = "x86_64"))]
    unsafe {
        for y in 0..height {
            let row_ptr = base.add(y * pitch) as *mut u32;
            for x in 0..width {
                core::ptr::write_unaligned(row_ptr.add(x), color);
            }
        }
    }
}

#[inline(always)]
fn fast_fill_32bpp_whole(base: *mut u8, total_bytes: usize, color: u32) {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let two_px: u64 = (color as u64) | ((color as u64) << 32);
        let qwords = total_bytes / 8;
        let tail = total_bytes & 7;
        let mut dst = base;
        core::arch::asm!(
            "rep stosq",
            in("rax") two_px,
            inout("rdi") dst => _,
            inout("rcx") qwords => _,
            options(nostack, preserves_flags)
        );
        if tail >= 4 {
            core::ptr::write_unaligned(dst as *mut u32, color);
        }
        flush_fb_writes();
        flush_fb_cache(base, total_bytes);
    }

    #[cfg(not(target_arch = "x86_64"))]
    unsafe {
        let words = total_bytes / 4;
        let mut p = base as *mut u32;
        for _ in 0..words {
            core::ptr::write_unaligned(p, color);
            p = p.add(1);
        }
        flush_fb_writes();
        flush_fb_cache(base, total_bytes);
    }
}

#[inline(always)]
fn flush_fb_writes() {
    fence(Ordering::SeqCst);
    unsafe {
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!("sfence", options(nostack, nomem));
        #[cfg(target_arch = "aarch64")]
        core::arch::asm!("dsb ishst", options(nostack, nomem));
    }
}

#[inline(always)]
fn flush_fb_cache(base: *mut u8, total_bytes: usize) {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let mut ptr = base;
        let end = base.add(total_bytes);
        while ptr < end {
            core::arch::x86_64::_mm_clflush(ptr as *const u8);
            ptr = ptr.add(64);
        }
        core::arch::asm!("mfence", options(nostack, preserves_flags));
    }
}

const FB_FLUSH_STALL_MS: u64 = 4;
static FB_FLUSH_LOGS: AtomicU32 = AtomicU32::new(0);
const FLUSH_RANGE_MAX: usize = 16;

#[derive(Clone, Copy)]
struct PageRange {
    start: usize,
    end: usize,
}

#[inline(always)]
fn tsc_delta_ms(delta: u64, tsc_hz: u64) -> u64 {
    if tsc_hz == 0 {
        0
    } else {
        ((delta as u128)
            .saturating_mul(1000u128)
            .saturating_div(tsc_hz as u128)) as u64
    }
}

fn log_fb_flush(ms: u64, bytes: usize) {
    if ms < FB_FLUSH_STALL_MS {
        return;
    }
    let n = FB_FLUSH_LOGS.fetch_add(1, Ordering::Relaxed);
    if n < 8 || n.is_power_of_two() {
        crate::serial_println!(
            "[GUI][FB] stall stage=flush_scanout ms={} bytes={}",
            ms,
            bytes
        );
    }
}

fn sort_ranges(ranges: &mut [PageRange], n: usize) {
    ranges[..n].sort_unstable_by_key(|r| r.start);
}

fn merge_ranges(ranges: &mut [PageRange], n: usize) -> usize {
    if n == 0 {
        return 0;
    }
    sort_ranges(ranges, n);
    let mut out = 0usize;
    let mut i = 0usize;
    while i < n {
        let mut cur = ranges[i];
        i += 1;
        while i < n {
            let next = ranges[i];
            if next.start <= cur.end.saturating_add(1) {
                cur.end = cur.end.max(next.end);
                i += 1;
                continue;
            }
            break;
        }
        ranges[out] = cur;
        out += 1;
    }
    out
}

fn flush_scanout_writes_pages(ranges: &[PageRange], total_bytes: usize) {
    if ranges.is_empty() || total_bytes == 0 {
        return;
    }
    let t0 = crate::ui::runtime::rdtsc();
    flush_fb_writes();
    let mut log_bytes = total_bytes;
    #[cfg(target_arch = "aarch64")]
    {
        static CACHE_MAINT_FAIL_LOGGED: AtomicBool = AtomicBool::new(false);
        let (caps, info, base_uva) = unsafe {
            (
                (*state::state_ptr()).fb_page_caps,
                (*state::state_ptr()).fb_info,
                (*state::state_ptr()).scanout_buffer as usize,
            )
        };
        let Some(caps) = caps else {
            return;
        };
        let Some(info) = info else {
            return;
        };
        if base_uva == 0 {
            return;
        }
        let total_bytes = (info.pitch as usize).saturating_mul(info.height as usize);
        if total_bytes == 0 {
            return;
        }
        const PAGE_SIZE: usize = 4096;
        let mut total_pages = 0usize;
        let max_page = (total_bytes.saturating_sub(1)) / PAGE_SIZE;
        let cap_max = caps.len().saturating_sub(1);
        let max_page = max_page.min(cap_max);
        for r in ranges {
            let mut start_page = r.start.min(max_page);
            let mut end_page = r.end.min(max_page);
            if start_page > end_page {
                continue;
            }
            total_pages = total_pages.saturating_add(end_page - start_page + 1);
            let mut page_uva = base_uva as u64 + (start_page * PAGE_SIZE) as u64;
            for cap in &caps[start_page..=end_page] {
                if let Err(err) = kagiroi_compat_rt::sys_exo_cache_maint(
                    cap as *const _,
                    page_uva,
                    PAGE_SIZE as u64,
                    abi::cache::CACHE_MAINT_FLUSH_INVALIDATE,
                ) {
                    if !CACHE_MAINT_FAIL_LOGGED.swap(true, Ordering::AcqRel) {
                        crate::serial_println!("[GUI][GPU] cache_maint failed: {:?}", err);
                    }
                    break;
                }
                page_uva = page_uva.saturating_add(PAGE_SIZE as u64);
            }
        }
        if total_pages == 0 {
            return;
        }
        log_bytes = total_pages.saturating_mul(PAGE_SIZE);
    }
    let ms = tsc_delta_ms(
        crate::ui::runtime::rdtsc().wrapping_sub(t0),
        crate::drivers::framebuffer::hud_tsc_hz(),
    );
    log_fb_flush(ms, log_bytes);
}

fn flush_scanout_writes_range(offset: usize, len: usize) {
    if len == 0 {
        return;
    }
    let total_bytes = unsafe {
        (*state::state_ptr())
            .fb_info
            .map(|info| (info.pitch as usize).saturating_mul(info.height as usize))
            .unwrap_or(0)
    };
    if total_bytes == 0 {
        return;
    }
    let start = offset.min(total_bytes);
    let end = start.saturating_add(len).min(total_bytes);
    if end <= start {
        return;
    }
    const PAGE_SIZE: usize = 4096;
    let start_page = start / PAGE_SIZE;
    let end_page = (end.saturating_sub(1)) / PAGE_SIZE;
    let ranges = [PageRange {
        start: start_page,
        end: end_page,
    }];
    flush_scanout_writes_pages(&ranges, total_bytes);
}

/// Ensure scanout writes are visible before DMA submit.
pub fn flush_scanout_writes() {
    let total_bytes = unsafe {
        (*state::state_ptr())
            .fb_info
            .map(|info| (info.pitch as usize).saturating_mul(info.height as usize))
            .unwrap_or(0)
    };
    flush_scanout_writes_range(0, total_bytes);
}

/// Flush scanout writes for damaged rectangles (unioned).
pub fn flush_scanout_writes_rects(rects: &[ClipRect]) {
    if rects.is_empty() {
        return;
    }
    let Some(info) = (unsafe { (*state::state_ptr()).fb_info }) else {
        return;
    };
    let bpp = (info.bpp / 8) as usize;
    if bpp == 0 {
        return;
    }
    let pitch = info.pitch as usize;
    let total_bytes = (info.pitch as usize).saturating_mul(info.height as usize);
    if total_bytes == 0 {
        return;
    }
    const PAGE_SIZE: usize = 4096;
    let mut ranges: [PageRange; FLUSH_RANGE_MAX] =
        [PageRange { start: 0, end: 0 }; FLUSH_RANGE_MAX];
    let mut range_len = 0usize;
    let mut min_page = usize::MAX;
    let mut max_page = 0usize;
    for r in rects {
        if r.w <= 0 || r.h <= 0 {
            continue;
        }
        let x0 = r.x.max(0) as u32;
        let y0 = r.y.max(0) as u32;
        let mut x1 = (r.x + r.w).max(0) as u32;
        let mut y1 = (r.y + r.h).max(0) as u32;
        if x0 >= info.width || y0 >= info.height {
            continue;
        }
        x1 = x1.min(info.width);
        y1 = y1.min(info.height);
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        if range_len < ranges.len() {
            let offset = (y0 as usize)
                .saturating_mul(pitch)
                .saturating_add((x0 as usize).saturating_mul(bpp));
            let end = (y1 as usize)
                .saturating_mul(pitch)
                .saturating_add((x1 as usize).saturating_mul(bpp))
                .saturating_sub(1);
            if end < offset {
                continue;
            }
            let start_page = offset / PAGE_SIZE;
            let end_page = end / PAGE_SIZE;
            ranges[range_len] = PageRange {
                start: start_page,
                end: end_page,
            };
            range_len += 1;
            min_page = min_page.min(start_page);
            max_page = max_page.max(end_page);
        }
    }
    if range_len == 0 || min_page == usize::MAX {
        return;
    }
    let merged = merge_ranges(&mut ranges, range_len);
    let mut sum_pages = 0usize;
    for r in ranges.iter().take(merged) {
        sum_pages = sum_pages.saturating_add(r.end.saturating_sub(r.start).saturating_add(1));
    }
    let union_pages = max_page.saturating_sub(min_page).saturating_add(1);
    if sum_pages <= union_pages {
        flush_scanout_writes_pages(&ranges[..merged], total_bytes);
    } else {
        let union = [PageRange {
            start: min_page,
            end: max_page,
        }];
        flush_scanout_writes_pages(&union, total_bytes);
    }
}

unsafe fn scroll_up() { unsafe {
    // When windows are present (occlusion active), avoid memmove that would drag window pixels.
    // Defer text redraw to main loop by marking TEXT_DIRTY.
    unsafe {
        if (*state::state_ptr()).clip_count > 0 {
            if TEXTDBG {
                let cur_col = (*state::state_ptr()).cursor_col;
                let cur_row = (*state::state_ptr()).cursor_row;
                let top = (*state::state_ptr()).scroll_top_row;
                crate::serial_println!(
                    "[TEXTDBG] scroll_up defer (occluded) cur=({},{}), top={}",
                    cur_col,
                    cur_row,
                    top
                );
            }
            mark_text_dirty();
            if (*state::state_ptr()).cursor_row > (*state::state_ptr()).scroll_top_row {
                (*state::state_ptr()).cursor_row -= 1;
            }
            return;
        }
    }
    // フレームバッファ側のスクロール（ステータス行は固定）
    // カーソル残像防止のため、単体での呼び出し時はカーソルを一時的に隠す
    if (*state::state_ptr()).fb_buffer.is_null() {
        return;
    }
    let nested = REPAINTING.load(Ordering::Acquire);
    if !nested {
        repaint_begin();
    }
    if let Some(info) = (*state::state_ptr()).fb_info {
        let bpp = (info.bpp / 8) as usize;
        let pitch = info.pitch as usize;
        let top_px = (*state::state_ptr()).scroll_top_row * GLYPH_H;
        let bottom_px = info.height as usize; // 全画面下端
        let reserved_top_px = bottom_px.saturating_sub(GLYPH_H); // 最下段1行（入力行）を除外
        if TEXTDBG {
            crate::serial_println!(
                "[TEXTDBG] scroll_up fb top_px={} reserved_top_px={} bottom_px={}",
                top_px,
                reserved_top_px,
                bottom_px
            );
        }

        // テキスト領域（ステータス行の下〜最下段の1行手前）を一括memmove
        if reserved_top_px > top_px + GLYPH_H {
            let src = (*state::state_ptr())
                .fb_buffer
                .add((top_px + GLYPH_H) * pitch);
            let dst = (*state::state_ptr()).fb_buffer.add(top_px * pitch);
            let bytes = (reserved_top_px.saturating_sub(top_px + GLYPH_H)) * pitch;
            core::ptr::copy(src, dst, bytes); // memmove相当（重なり許可）
        }

        // テキスト領域の最下段（= 画面の最下段の1行手前）を背景色でクリア
        let clear_row_top = reserved_top_px.saturating_sub(GLYPH_H);
        if clear_row_top >= top_px {
            if bpp == 4 {
                let [r, g, b] = (*state::state_ptr()).cur_bg_rgb;
                let color_px: u32 =
                    (b as u32) | ((g as u32) << 8) | ((r as u32) << 16) | (0xFFu32 << 24);
                let base_ptr = (*state::state_ptr())
                    .fb_buffer
                    .add(clear_row_top * (info.pitch as usize));
                fast_fill_32bpp_rows(
                    base_ptr,
                    info.pitch as usize,
                    info.width as usize,
                    GLYPH_H,
                    color_px,
                );
            } else {
                let [r, g, b] = (*state::state_ptr()).cur_bg_rgb;
                for yy in clear_row_top..(clear_row_top + GLYPH_H) {
                    let row_ptr = (*state::state_ptr())
                        .fb_buffer
                        .add(yy * (info.pitch as usize));
                    let mut x = 0usize;
                    while x < (info.width as usize) {
                        let p = row_ptr.add(x * bpp);
                        write_volatile(p, b);
                        if bpp > 1 {
                            write_volatile(p.add(1), g);
                        }
                        if bpp > 2 {
                            write_volatile(p.add(2), r);
                        }
                        if bpp > 3 {
                            write_volatile(p.add(3), 0xFF);
                        }
                        x += 1;
                    }
                }
            }
        }
        if (*state::state_ptr()).cursor_row > (*state::state_ptr()).scroll_top_row {
            (*state::state_ptr()).cursor_row -= 1;
        }
        if TEXTDBG {
            let cur = (*state::state_ptr()).cursor_row;
            crate::serial_println!("[TEXTDBG] scroll_up done cur_row={}", cur);
        }
    }
    if !nested {
        repaint_end();
    }
}}

/// ステータス行にテキストを反転表示（背景と前景を交換）
pub fn draw_status(text: &str) {
    if !text_console_enabled() {
        return;
    }
    // Avoid redundant redraws: cache last status
    unsafe {
        let bytes = text.as_bytes();
        if bytes.len() == (*state::state_ptr()).last_status_len && bytes.len() <= 256 {
            let mut same = true;
            for (i, &byte) in bytes.iter().enumerate() {
                if (*state::state_ptr()).last_status[i] != byte {
                    same = false;
                    break;
                }
            }
            if same {
                return;
            }
        }
        let copy_len = core::cmp::min(bytes.len(), 256);
        (&mut (*state::state_ptr()).last_status)[..copy_len].copy_from_slice(&bytes[..copy_len]);
        (*state::state_ptr()).last_status_len = copy_len;
    }
    // 一旦色を入れ替え
    unsafe {
        // ステータス描画中のカーソル競合を避ける
        cursor_hide_if_visible();
        // ステータス描画ではスクロールバックに蓄積しない
        SB_SUPPRESS.store(true, Ordering::SeqCst);
        let old_fg = (*state::state_ptr()).cur_fg_rgb;
        let old_bg = (*state::state_ptr()).cur_bg_rgb;
        (*state::state_ptr()).cur_fg_rgb = old_bg;
        (*state::state_ptr()).cur_bg_rgb = old_fg;

        let saved_row = (*state::state_ptr()).cursor_row;
        let saved_col = (*state::state_ptr()).cursor_col;
        (*state::state_ptr()).cursor_row = (*state::state_ptr()).status_row;
        (*state::state_ptr()).cursor_col = 0;
        let cols = (*state::state_ptr())
            .fb_info
            .map(|info| (info.width as usize) / GLYPH_W)
            .unwrap_or(0);
        let max_chars = cols.saturating_sub(1);
        let mut written = 0usize;
        // 画面幅分クリアしつつ描画。長いステータスは折り返さず末尾を切る。
        for ch in text.chars().take(max_chars) {
            // Draw status using framebuffer-only path to avoid mirroring into Terminal
            write_char_nocursor(ch);
            written = written.saturating_add(1);
        }
        // 行末まで背景色で埋める（1行分のみ）
        let remaining = cols.saturating_sub(written);
        for _ in 0..remaining {
            write_char_nocursor(' ');
        }
        // 状態復元
        (*state::state_ptr()).cursor_row = saved_row;
        (*state::state_ptr()).cursor_col = saved_col;
        (*state::state_ptr()).cur_fg_rgb = old_fg;
        (*state::state_ptr()).cur_bg_rgb = old_bg;
        cursor_show_if_hidden();
        SB_SUPPRESS.store(false, Ordering::SeqCst);
    }
}
