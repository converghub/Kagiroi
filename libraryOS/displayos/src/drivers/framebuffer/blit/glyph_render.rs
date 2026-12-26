fn draw_char_fb(ch: char, col: usize, row: usize) {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() {
            return;
        }
        if let Some(info) = (*state::state_ptr()).fb_info {
            let bpp = (info.bpp / 8) as usize;
            if bpp == 0 {
                return;
            }

            let glyph_w = GLYPH_W;
            let glyph_h = GLYPH_H;
            let base_x = col * glyph_w;
            let base_y = row * glyph_h;
            // Skip text drawing inside occlusion rects (whole cell)
            if cell_occluded_px(base_x as i32, base_y as i32, glyph_w as i32, glyph_h as i32) {
                return;
            }

            // Safety check: ensure we don't overflow screen bounds
            if base_x as u32 + glyph_w as u32 > info.width
                || base_y as u32 + glyph_h as u32 > info.height
            {
                return;
            }

            ensure_glyph_cache_current();
            if ch.is_ascii() {
                let glyph_idx = ch as usize;
                if bpp == 4 {
                    for row_idx in 0..glyph_h {
                        let y = base_y + row_idx;
                        if y as u32 >= info.height {
                            break;
                        }
                        let src = &(&*state::state_ptr()).glyph_cache[glyph_idx]
                            [row_idx * glyph_w..(row_idx + 1) * glyph_w];
                        let dst = (*state::state_ptr())
                            .fb_buffer
                            .add(y * (info.pitch as usize) + base_x * 4)
                            as *mut u32;
                        core::ptr::copy_nonoverlapping(src.as_ptr(), dst, glyph_w);
                    }
                } else if bpp == 3 {
                    for row_idx in 0..glyph_h {
                        let y = base_y + row_idx;
                        if y as u32 >= info.height {
                            break;
                        }
                        let src = &(&*state::state_ptr()).glyph_cache_24[glyph_idx]
                            [row_idx * glyph_w * 3..(row_idx + 1) * glyph_w * 3];
                        let dst = (*state::state_ptr())
                            .fb_buffer
                            .add(y * (info.pitch as usize) + base_x * 3);
                        core::ptr::copy_nonoverlapping(src.as_ptr(), dst, glyph_w * 3);
                    }
                } else {
                    for row_idx in 0..glyph_h {
                        let y = base_y + row_idx;
                        if y as u32 >= info.height {
                            break;
                        }
                        let src = &(&*state::state_ptr()).glyph_cache[glyph_idx]
                            [row_idx * glyph_w..(row_idx + 1) * glyph_w];
                        for (dx, &px) in src.iter().enumerate().take(glyph_w) {
                            let x = base_x + dx;
                            if x as u32 >= info.width {
                                continue;
                            }
                            let ptr = (*state::state_ptr())
                                .fb_buffer
                                .add(y * (info.pitch as usize) + x * bpp);
                            write_volatile(ptr, (px & 0xFF) as u8);
                            if bpp > 1 {
                                write_volatile(ptr.add(1), ((px >> 8) & 0xFF) as u8);
                            }
                            if bpp > 2 {
                                write_volatile(ptr.add(2), ((px >> 16) & 0xFF) as u8);
                            }
                            if bpp > 3 {
                                write_volatile(ptr.add(3), 0xFF);
                            }
                        }
                    }
                }
                return;
            }

            let [r_fg, g_fg, b_fg] = (*state::state_ptr()).cur_fg_rgb;
            let [r_bg, g_bg, b_bg] = (*state::state_ptr()).cur_bg_rgb;
            let raster = glyph_raster(ch);
            for row_idx in 0..glyph_h {
                let y = base_y + row_idx;
                if y as u32 >= info.height {
                    break;
                }
                for dx in 0..glyph_w {
                    let x = base_x + dx;
                    if x as u32 >= info.width {
                        continue;
                    }
                    let alpha = raster
                        .as_ref()
                        .map(|r| raster_alpha(r, row_idx, dx))
                        .unwrap_or(0);
                    let out_b = blend_channel(b_bg, b_fg, alpha);
                    let out_g = blend_channel(g_bg, g_fg, alpha);
                    let out_r = blend_channel(r_bg, r_fg, alpha);
                    let ptr = (*state::state_ptr())
                        .fb_buffer
                        .add(y * (info.pitch as usize) + x * bpp);
                    write_volatile(ptr, out_b);
                    if bpp > 1 {
                        write_volatile(ptr.add(1), out_g);
                    }
                    if bpp > 2 {
                        write_volatile(ptr.add(2), out_r);
                    }
                    if bpp > 3 {
                        write_volatile(ptr.add(3), 0xFF);
                    }
                }
            }
        }
    }
}

// =====================
// Ultra-fast text run renderer (row-major blit with glyph cache)
// =====================

// Glyph cache for ASCII 0..=127, each glyph is GLYPH_H rows x GLYPH_W pixels (32bpp BGRA)
// Layout per glyph: [row0: GLYPH_W u32][row1: GLYPH_W u32] ...

#[inline(always)]
pub(super) unsafe fn ensure_glyph_cache_current() { unsafe {
    if !(*state::state_ptr()).gc_valid
        || (*state::state_ptr()).gc_fg != (*state::state_ptr()).cur_fg_rgb
        || (*state::state_ptr()).gc_bg != (*state::state_ptr()).cur_bg_rgb
    {
        (*state::state_ptr()).gc_fg = (*state::state_ptr()).cur_fg_rgb;
        (*state::state_ptr()).gc_bg = (*state::state_ptr()).cur_bg_rgb;
        let [r_fg, g_fg, b_fg] = (*state::state_ptr()).gc_fg;
        let [r_bg, g_bg, b_bg] = (*state::state_ptr()).gc_bg;
        let px_bg: u32 =
            (b_bg as u32) | ((g_bg as u32) << 8) | ((r_bg as u32) << 16) | (0xFFu32 << 24);
        for c in 0u8..=127u8 {
            let mut out = &mut (&mut (*state::state_ptr()).glyph_cache)[c as usize];
            let mut out24 = &mut (&mut (*state::state_ptr()).glyph_cache_24)[c as usize];
            let raster = glyph_raster(c as char);
            for row in 0..GLYPH_H {
                let base = row * GLYPH_W;
                for col in 0..GLYPH_W {
                    let alpha = raster
                        .as_ref()
                        .map(|r| raster_alpha(r, row, col))
                        .unwrap_or(0);
                    let out_b = blend_channel(b_bg, b_fg, alpha);
                    let out_g = blend_channel(g_bg, g_fg, alpha);
                    let out_r = blend_channel(r_bg, r_fg, alpha);
                    let px = (out_b as u32)
                        | ((out_g as u32) << 8)
                        | ((out_r as u32) << 16)
                        | (0xFFu32 << 24);
                    out[base + col] = if alpha == 0 { px_bg } else { px };
                    let base24 = (base + col) * 3;
                    out24[base24] = (out[base + col] & 0xFF) as u8;
                    out24[base24 + 1] = ((out[base + col] >> 8) & 0xFF) as u8;
                    out24[base24 + 2] = ((out[base + col] >> 16) & 0xFF) as u8;
                }
            }
        }
        (*state::state_ptr()).gc_valid = true;
    }
}}

/// Draw UTF-8 bytes at current cursor, wrapping and scrolling as needed.
/// Incomplete trailing sequences are buffered and resumed on the next call.
pub fn draw_text_run(bytes: &[u8]) {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() || bytes.is_empty() {
            return;
        }
        let mut stream = Vec::with_capacity((*state::state_ptr()).utf8_tail_len + bytes.len());
        if (*state::state_ptr()).utf8_tail_len > 0 {
            let tail_len = (*state::state_ptr()).utf8_tail_len.min(4);
            stream.extend_from_slice(&(&(*state::state_ptr()).utf8_tail)[..tail_len]);
            (*state::state_ptr()).utf8_tail_len = 0;
        }
        stream.extend_from_slice(bytes);

        let mut i = 0usize;
        while i < stream.len() {
            let b0 = stream[i];
            if b0 < 0x80 {
                write_char_nocursor(b0 as char);
                i += 1;
                continue;
            }

            let need = utf8_seq_len(b0);
            if need == 0 {
                write_char_nocursor('\u{FFFD}');
                i += 1;
                continue;
            }
            if i + need > stream.len() {
                let rem = stream.len() - i;
                (&mut (*state::state_ptr()).utf8_tail)[..rem].copy_from_slice(&stream[i..]);
                (*state::state_ptr()).utf8_tail_len = rem;
                break;
            }

            match core::str::from_utf8(&stream[i..i + need]) {
                Ok(s) => {
                    if let Some(ch) = s.chars().next() {
                        write_char_nocursor(ch);
                    } else {
                        write_char_nocursor('\u{FFFD}');
                    }
                    i += need;
                }
                Err(_) => {
                    write_char_nocursor('\u{FFFD}');
                    i += 1;
                }
            }
        }
    }
}

#[inline(always)]
pub(super) unsafe fn fast_copy_qwords(mut dst: *mut u8, mut src: *const u8, mut len_bytes: usize) { unsafe {
    #[cfg(target_arch = "x86_64")]
    {
        // Copy using rep movsq for the bulk, then tail (<=7 bytes)
        let mut qwords: usize = len_bytes / 8;
        if qwords > 0 {
            core::arch::asm!(
                "rep movsq",
                inout("rdi") dst => dst,
                inout("rsi") src => src,
                inout("rcx") qwords => qwords,
                options(nostack, preserves_flags)
            );
        }
        let tail = len_bytes & 7;
        if tail >= 4 {
            // copy 4 bytes
            let v = core::ptr::read_unaligned(src as *const u32);
            core::ptr::write_unaligned(dst as *mut u32, v);
            src = src.add(4);
            dst = dst.add(4);
        }
        let rem = tail & 3;
        if rem >= 2 {
            let v = core::ptr::read_unaligned(src as *const u16);
            core::ptr::write_unaligned(dst as *mut u16, v);
            src = src.add(2);
            dst = dst.add(2);
        }
        if (tail & 1) != 0 {
            let v = core::ptr::read_unaligned(src as *const u8);
            core::ptr::write_unaligned(dst as *mut u8, v);
        }
        return;
    }

    #[cfg(not(target_arch = "x86_64"))]
    {
        core::ptr::copy_nonoverlapping(src, dst, len_bytes);
    }
}}

// Clear entire framebuffer to black
pub(super) fn clear_fb() {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() {
            return;
        }
        static mut CLEAR_COUNT: u32 = 0;
        if let Some(info) = (*state::state_ptr()).fb_info {
            let bpp = (info.bpp / 8) as usize;
            CLEAR_COUNT = CLEAR_COUNT.saturating_add(1);
            let log_sample = CLEAR_COUNT <= 4 || CLEAR_COUNT.is_power_of_two();
            // 高速経路: 32bpp の場合は u32 色で一括塗り
            if bpp == 4 {
                let [r, g, b] = (*state::state_ptr()).cur_bg_rgb;
                let color_px: u32 =
                    (b as u32) | ((g as u32) << 8) | ((r as u32) << 16) | (0xFFu32 << 24);
                let total_bytes = (info.pitch as usize) * (info.height as usize);
                fast_fill_32bpp_whole((*state::state_ptr()).fb_buffer, total_bytes, color_px);
                if log_sample {
                    let sample =
                        core::ptr::read_volatile((*state::state_ptr()).fb_buffer as *const u32);
                    let mut buf = [0u8; 64];
                    let msg = b"[FBDBG] clear_fb 32bpp first=0x";
                    let mut n = 0;
                    for &b in msg {
                        buf[n] = b;
                        n += 1;
                    }
                    for i in (0..8).rev() {
                        let d = ((sample >> (i * 4)) & 0xF) as u8;
                        buf[n] = b"0123456789ABCDEF"[d as usize];
                        n += 1;
                    }
                    buf[n] = b'\n';
                    n += 1;
                    let _ = syscall::sys_write(STDOUT_FD, buf.as_ptr(), n);
                }
            }
            if bpp != 4 {
                // フォールバック: bpp!=4 は行×列のループ
                let [r, g, b] = (*state::state_ptr()).cur_bg_rgb;
                let width = info.width as usize;
                let height = info.height as usize;
                let pitch = info.pitch as usize;
                for y in 0..height {
                    let row_ptr = (*state::state_ptr()).fb_buffer.add(y * pitch);
                    for x in 0..width {
                        let p = row_ptr.add(x * bpp);
                        write_volatile(p, b);
                        if bpp > 1 {
                            write_volatile(p.add(1), g);
                        }
                        if bpp > 2 {
                            write_volatile(p.add(2), r);
                        }
                    }
                }
                flush_fb_writes();
                flush_fb_cache((*state::state_ptr()).fb_buffer, pitch * height);
                if log_sample {
                    let sample =
                        core::ptr::read_volatile((*state::state_ptr()).fb_buffer as *const u8);
                    let mut buf = [0u8; 64];
                    let msg = b"[FBDBG] clear_fb fallback first=0x";
                    let mut n = 0;
                    for &b in msg {
                        buf[n] = b;
                        n += 1;
                    }
                    let hi = (sample >> 4) & 0xF;
                    let lo = sample & 0xF;
                    buf[n] = b"0123456789ABCDEF"[hi as usize];
                    n += 1;
                    buf[n] = b"0123456789ABCDEF"[lo as usize];
                    n += 1;
                    buf[n] = b'\n';
                    n += 1;
                    let _ = syscall::sys_write(STDOUT_FD, buf.as_ptr(), n);
                }
            }
            if log_sample {
                crate::serial_println!(
                    "[FBDBG] clear_fb count={} bg=({}, {}, {}) bpp={} size={}x{} pitch={}",
                    CLEAR_COUNT,
                    (*state::state_ptr()).cur_bg_rgb[0],
                    (*state::state_ptr()).cur_bg_rgb[1],
                    (*state::state_ptr()).cur_bg_rgb[2],
                    bpp,
                    info.width,
                    info.height,
                    info.pitch
                );
            }
        }
    }
}

// Modify write_char function logic
pub fn write_char(ch: char) {
    if !text_console_enabled() {
        let mut buf = [0u8; 4];
        crate::ui::terminal::surface_print_bytes(ch.encode_utf8(&mut buf).as_bytes());
        return;
    }
    unsafe {
        // 背景保存型ケアットが出ていれば先に復元して隠す
        caret_hide_if_visible();
        // スクロールバック蓄積（抑止中は無視）
        sb_push_char(ch);
        let sup = SB_SUPPRESS.load(Ordering::Relaxed);
        if sup {
            TEXT_NO_OCCLUSION.store(true, Ordering::SeqCst);
        }
        // スクロールバック閲覧中（(*state::state_ptr()).sb_offset>0）は画面を即時更新しない
        if (*state::state_ptr()).sb_offset > 0 {
            if ch == '\n' {
                (*state::state_ptr()).cursor_col = 0;
                (*state::state_ptr()).cursor_row += 1;
            } else if ch == '\r' {
                (*state::state_ptr()).cursor_col = 0;
            } else if ch == '\x08' {
                if (*state::state_ptr()).cursor_col > 0 {
                    (*state::state_ptr()).cursor_col -= 1;
                }
            } else {
                (*state::state_ptr()).cursor_col += 1;
            }
            if TEXTDBG {
                let cc = (*state::state_ptr()).cursor_col;
                let rr = (*state::state_ptr()).cursor_row;
                crate::serial_println!(
                    "[TEXTDBG] write_char(view_paused) ch=U+{:04X} cur=({},{})",
                    ch as u32,
                    cc,
                    rr
                );
            }
            return;
        }
        if ch == '\n' {
            (*state::state_ptr()).cursor_col = 0;
            if !sup {
                (*state::state_ptr()).cursor_row += 1;
            }
        } else if ch == '\r' {
            // 行頭へ
            (*state::state_ptr()).cursor_col = 0;
        } else if ch == '\x08' {
            // Backspace (非破壊カーソル左移動): 表示内容は消さずにカーソルだけ戻す
            if (*state::state_ptr()).cursor_col > 0 {
                (*state::state_ptr()).cursor_col -= 1;
            }
        } else {
            // テキストセルとカーソルが交差する場合のみ一時的にカーソルを隠す
            let gx = (*state::state_ptr()).cursor_col * GLYPH_W;
            let gy = (*state::state_ptr()).cursor_row * GLYPH_H;
            let (cx, cy, cw, c_h) = cursor_bbox();
            let intersects =
                !(gx + GLYPH_W <= cx || cx + cw <= gx || gy + GLYPH_H <= cy || cy + c_h <= gy);
            if intersects {
                cursor_hide_if_visible();
            }
            // 描画先は BootInfo で明示委譲されたフレームバッファだけに限定する。
            if !(*state::state_ptr()).fb_buffer.is_null() {
                draw_char_fb(
                    ch,
                    (*state::state_ptr()).cursor_col,
                    (*state::state_ptr()).cursor_row,
                );
            }
            if intersects {
                cursor_show_if_hidden();
            }

            (*state::state_ptr()).cursor_col += 1;
            // 1行に収める列数をフォント幅で決定
            let max_cols = unsafe {
                if let Some(info) = (*state::state_ptr()).fb_info {
                    let cols = (info.width as usize) / GLYPH_W;
                    if cols == 0 {
                        WIDTH
                    } else {
                        cols
                    }
                } else {
                    WIDTH
                }
            };
            if (*state::state_ptr()).cursor_col >= max_cols {
                (*state::state_ptr()).cursor_col = 0;
                if !sup {
                    (*state::state_ptr()).cursor_row += 1;
                }
            }
        }
        if let Some(info) = (*state::state_ptr()).fb_info {
            // テキスト行の論理行数をフレームバッファから計算
            let max_rows = (info.height as usize) / GLYPH_H;
            if !sup {
                if (*state::state_ptr()).cursor_row >= max_rows.saturating_sub(1) {
                    // 最下段まで来たらスクロール
                    scroll_up();
                }
            } else {
                // 抑止中は最下段にクランプしてスクロールしない
                let reserved_row = max_rows.saturating_sub(1);
                if (*state::state_ptr()).cursor_row > reserved_row {
                    (*state::state_ptr()).cursor_row = reserved_row;
                }
            }
        } else if (*state::state_ptr()).cursor_row >= HEIGHT {
            scroll_up();
        }
        if TEXTDBG {
            let cc = (*state::state_ptr()).cursor_col;
            let rr = (*state::state_ptr()).cursor_row;
            crate::serial_println!(
                "[TEXTDBG] write_char ch=U+{:04X} cur=({},{})",
                ch as u32,
                cc,
                rr
            );
        }
        if sup {
            TEXT_NO_OCCLUSION.store(false, Ordering::SeqCst);
        }
    }
}

// カーソル下線のクリアを省いた高速版（ログ描画などUI非同期用途）
pub fn write_char_nocursor(ch: char) {
    if !text_console_enabled() {
        let mut buf = [0u8; 4];
        crate::ui::terminal::surface_print_bytes(ch.encode_utf8(&mut buf).as_bytes());
        return;
    }
    unsafe {
        // 背景保存型ケアットが出ていれば先に復元して隠す
        caret_hide_if_visible();
        // スクロールバック蓄積（抑止中は無視）
        sb_push_char(ch);
        let sup = SB_SUPPRESS.load(Ordering::Relaxed);
        if sup {
            TEXT_NO_OCCLUSION.store(true, Ordering::SeqCst);
        }
        // スクロールバック閲覧中は画面を書き換えず、論理位置のみ更新
        if (*state::state_ptr()).sb_offset > 0 {
            if ch == '\n' {
                (*state::state_ptr()).cursor_col = 0;
                (*state::state_ptr()).cursor_row =
                    (*state::state_ptr()).cursor_row.saturating_add(1);
            } else if ch == '\r' {
                (*state::state_ptr()).cursor_col = 0;
            } else if ch == '\x08' {
                if (*state::state_ptr()).cursor_col > 0 {
                    (*state::state_ptr()).cursor_col -= 1;
                }
            } else {
                (*state::state_ptr()).cursor_col =
                    (*state::state_ptr()).cursor_col.saturating_add(1);
                let max_cols = if let Some(info) = (*state::state_ptr()).fb_info {
                    ((info.width as usize) / GLYPH_W).max(1)
                } else {
                    WIDTH
                };
                if (*state::state_ptr()).cursor_col >= max_cols {
                    (*state::state_ptr()).cursor_col = 0;
                    (*state::state_ptr()).cursor_row =
                        (*state::state_ptr()).cursor_row.saturating_add(1);
                }
            }
            return;
        }
        if ch == '\n' {
            (*state::state_ptr()).cursor_col = 0;
            if !sup {
                (*state::state_ptr()).cursor_row += 1;
            }
        } else if ch == '\r' {
            (*state::state_ptr()).cursor_col = 0;
        } else if ch == '\x08' {
            if (*state::state_ptr()).cursor_col > 0 {
                (*state::state_ptr()).cursor_col -= 1;
            }
        } else {
            if !(*state::state_ptr()).fb_buffer.is_null() {
                draw_char_fb(
                    ch,
                    (*state::state_ptr()).cursor_col,
                    (*state::state_ptr()).cursor_row,
                );
            }
            (*state::state_ptr()).cursor_col += 1;
            let max_cols = if let Some(info) = (*state::state_ptr()).fb_info {
                ((info.width as usize) / GLYPH_W).max(1)
            } else {
                WIDTH
            };
            if (*state::state_ptr()).cursor_col >= max_cols {
                (*state::state_ptr()).cursor_col = 0;
                if !sup {
                    (*state::state_ptr()).cursor_row += 1;
                }
            }
        }
        if let Some(info) = (*state::state_ptr()).fb_info {
            let max_rows = (info.height as usize) / GLYPH_H;
            if !sup {
                if (*state::state_ptr()).cursor_row >= max_rows.saturating_sub(1) {
                    scroll_up();
                }
            } else {
                let reserved_row = max_rows.saturating_sub(1);
                if (*state::state_ptr()).cursor_row > reserved_row {
                    (*state::state_ptr()).cursor_row = reserved_row;
                }
            }
        } else if (*state::state_ptr()).cursor_row >= HEIGHT {
            if !sup {
                scroll_up();
            } else {
                (*state::state_ptr()).cursor_row = HEIGHT - 1;
            }
        }
        if sup {
            TEXT_NO_OCCLUSION.store(false, Ordering::SeqCst);
        }
    }
}
