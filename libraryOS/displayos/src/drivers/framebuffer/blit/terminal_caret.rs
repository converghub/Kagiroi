pub fn write_str(s: &str) {
    if !text_console_enabled() {
        crate::ui::terminal::surface_print_bytes(s.as_bytes());
        return;
    }
    repaint_begin();
    for ch in s.chars() {
        write_char(ch);
    }
    repaint_end();
}

// Modify clear_screen to also clear framebuffer
pub fn clear_screen() {
    // The desktop draws the whole screen: the console's ground would show
    // between and around its windows until the next whole frame.
    if !text_console_enabled() {
        crate::ui::compositor::mark_dirty();
        return;
    }
    // initは既に完了しているはずなので、再初期化は不要
    // unsafe { init(core::ptr::null()); }
    unsafe {
        static mut CLEAR_SCREEN_LOGGED: bool = false;
        if !CLEAR_SCREEN_LOGGED {
            crate::serial_println!("[FBDBG] clear_screen invoked");
            CLEAR_SCREEN_LOGGED = true;
        }
        // カーソルと描画の競合を避ける（下地保存の破綻を防止）
        cursor_hide_if_visible();
        clear_fb();
        // ステータス行用に一行確保
        (*state::state_ptr()).status_row = 0;
        (*state::state_ptr()).scroll_top_row = 1;
        (*state::state_ptr()).cursor_row = (*state::state_ptr()).scroll_top_row;
        (*state::state_ptr()).cursor_col = 0;
        (*state::state_ptr()).utf8_tail_len = 0;
        // クリア後の新しい下地でカーソルを再表示
        cursor_show_if_hidden();
        // フレームバッファ全消去後はコンポジタを次フレームで必ず再描画させる
        crate::ui::compositor::force_full_next_tag("clear_screen");
        crate::ui::compositor::mark_dirty();
    }
}

/// 端末ジオメトリ（列, 行, スクロール開始行）を返す
pub fn term_geometry() -> (usize, usize, usize) {
    unsafe {
        if let Some(info) = (*state::state_ptr()).fb_info {
            let cols = (info.width as usize) / GLYPH_W;
            let rows = (info.height as usize) / GLYPH_H;
            (
                cols.max(1),
                rows.max(1),
                (*state::state_ptr()).scroll_top_row,
            )
        } else {
            (WIDTH, HEIGHT, (*state::state_ptr()).scroll_top_row)
        }
    }
}

/// Debug helper: sample a few pixels (top-left, center, bottom-right) and the buffer dimensions.
pub fn debug_sample_triplet() -> Option<([u32; 3], (u32, u32))> {
    unsafe {
        let info = (*state::state_ptr()).fb_info?;
        if (*state::state_ptr()).fb_buffer.is_null() {
            return None;
        }
        let (w, h) = (info.width as u32, info.height as u32);
        if w == 0 || h == 0 {
            return None;
        }
        let stride = info.pitch as usize;
        let bpp = (info.bpp / 8) as usize;
        if bpp == 0 {
            return None;
        }
        let ptr = (*state::state_ptr()).fb_buffer;
        let idx = |x: u32, y: u32| -> *const u8 { ptr.add(y as usize * stride + x as usize * bpp) };
        let load = |p: *const u8| -> u32 {
            match bpp {
                4 => core::ptr::read_unaligned(p as *const u32),
                3 => {
                    let b0 = core::ptr::read_unaligned(p) as u32;
                    let b1 = core::ptr::read_unaligned(p.add(1)) as u32;
                    let b2 = core::ptr::read_unaligned(p.add(2)) as u32;
                    (b0) | (b1 << 8) | (b2 << 16) | (0xFF << 24)
                }
                _ => core::ptr::read_unaligned(p as *const u32),
            }
        };
        let tl = load(idx(0, 0));
        let cx = w.saturating_sub(1) / 2;
        let cy = h.saturating_sub(1) / 2;
        let center = load(idx(cx, cy));
        let br = load(idx(w.saturating_sub(1), h.saturating_sub(1)));
        Some(([tl, center, br], (w, h)))
    }
}

/// Debug helper: sample scanout buffer (top-left, center, bottom-right).
pub fn debug_sample_triplet_scanout() -> Option<([u32; 3], (u32, u32))> {
    unsafe {
        let info = (*state::state_ptr()).fb_info?;
        let scanout = (*state::state_ptr()).scanout_buffer;
        if scanout.is_null() {
            return None;
        }
        let (w, h) = (info.width as u32, info.height as u32);
        if w == 0 || h == 0 {
            return None;
        }
        let stride = info.pitch as usize;
        let bpp = (info.bpp / 8) as usize;
        if bpp == 0 {
            return None;
        }
        let idx =
            |x: u32, y: u32| -> *const u8 { scanout.add(y as usize * stride + x as usize * bpp) };
        let load = |p: *const u8| -> u32 {
            match bpp {
                4 => core::ptr::read_unaligned(p as *const u32),
                3 => {
                    let b0 = core::ptr::read_unaligned(p) as u32;
                    let b1 = core::ptr::read_unaligned(p.add(1)) as u32;
                    let b2 = core::ptr::read_unaligned(p.add(2)) as u32;
                    (b0) | (b1 << 8) | (b2 << 16) | (0xFF << 24)
                }
                _ => core::ptr::read_unaligned(p as *const u32),
            }
        };
        let tl = load(idx(0, 0));
        let cx = w.saturating_sub(1) / 2;
        let cy = h.saturating_sub(1) / 2;
        let center = load(idx(cx, cy));
        let br = load(idx(w.saturating_sub(1), h.saturating_sub(1)));
        Some(([tl, center, br], (w, h)))
    }
}

/// Debug helper: sample a single pixel at (x, y) if within bounds.
pub fn debug_sample_xy(x: u32, y: u32) -> Option<u32> {
    unsafe {
        let info = (*state::state_ptr()).fb_info?;
        if (*state::state_ptr()).fb_buffer.is_null() {
            return None;
        }
        if x >= info.width || y >= info.height {
            return None;
        }
        let bpp = (info.bpp / 8) as usize;
        if bpp == 0 {
            return None;
        }
        let stride = info.pitch as usize;
        let ptr = (*state::state_ptr())
            .fb_buffer
            .add(y as usize * stride + x as usize * bpp);
        let load = |p: *const u8| -> u32 {
            match bpp {
                4 => core::ptr::read_unaligned(p as *const u32),
                3 => {
                    let b0 = core::ptr::read_unaligned(p) as u32;
                    let b1 = core::ptr::read_unaligned(p.add(1)) as u32;
                    let b2 = core::ptr::read_unaligned(p.add(2)) as u32;
                    (b0) | (b1 << 8) | (b2 << 16) | (0xFF << 24)
                }
                _ => core::ptr::read_unaligned(p as *const u32),
            }
        };
        Some(load(ptr))
    }
}

/// Debug helper: dump first `count` pixels (up to 16) as hex ARGB.
pub fn debug_dump_prefix(count: usize) {
    let n = count.clamp(1, 16);
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() {
            crate::serial_println!("[GUI] fb_dump: buffer=null");
            return;
        }
        let Some(info) = (*state::state_ptr()).fb_info else {
            crate::serial_println!("[GUI] fb_dump: info missing");
            return;
        };
        let bpp = (info.bpp / 8) as usize;
        if bpp == 0 {
            crate::serial_println!("[GUI] fb_dump: invalid bpp");
            return;
        }
        let mut line = String::new();
        line.push_str("[GUI] fb_dump:");
        for i in 0..n {
            let p = (*state::state_ptr()).fb_buffer.add(i * bpp);
            let v = core::ptr::read_unaligned(p as *const u32);
            line.push_str(" 0x");
            for shift in (0..32).step_by(4).rev() {
                let d = ((v >> shift) & 0xF) as usize;
                line.push("0123456789ABCDEF".as_bytes()[d] as char);
            }
        }
        crate::serial_println!("{}", line);

        // 追加で先頭行の先頭8ピクセルを改行付きで1行分ダンプ
        if info.height > 0 {
            let stride = info.pitch as usize;
            let mut row_line = String::new();
            row_line.push_str("[GUI] fb_row0:");
            for x in 0..8 {
                let p = (*state::state_ptr()).fb_buffer.add(x * bpp);
                let v = core::ptr::read_unaligned(p as *const u32);
                row_line.push_str(" 0x");
                for shift in (0..32).step_by(4).rev() {
                    let d = ((v >> shift) & 0xF) as usize;
                    row_line.push("0123456789ABCDEF".as_bytes()[d] as char);
                }
            }
            crate::serial_println!("{}", row_line);

            // 中央行 (height/2) の先頭8ピクセル
            let mut mid_line = String::new();
            mid_line.push_str("[GUI] fb_row_mid:");
            let mid_y = (info.height as usize).saturating_sub(1) / 2;
            let base = (*state::state_ptr()).fb_buffer.add(mid_y * stride);
            for x in 0..8 {
                let p = base.add(x * bpp);
                let v = core::ptr::read_unaligned(p as *const u32);
                mid_line.push_str(" 0x");
                for shift in (0..32).step_by(4).rev() {
                    let d = ((v >> shift) & 0xF) as usize;
                    mid_line.push("0123456789ABCDEF".as_bytes()[d] as char);
                }
            }
            crate::serial_println!("{}", mid_line);

            // 最終行の先頭8ピクセル
            let mut last_line = String::new();
            last_line.push_str("[GUI] fb_row_last:");
            let last_y = (info.height as usize).saturating_sub(1);
            let base_last = (*state::state_ptr()).fb_buffer.add(last_y * stride);
            for x in 0..8 {
                let p = base_last.add(x * bpp);
                let v = core::ptr::read_unaligned(p as *const u32);
                last_line.push_str(" 0x");
                for shift in (0..32).step_by(4).rev() {
                    let d = ((v >> shift) & 0xF) as usize;
                    last_line.push("0123456789ABCDEF".as_bytes()[d] as char);
                }
            }
            crate::serial_println!("{}", last_line);
        }
    }
}

/// カーソル位置（col,row）を取得
pub fn cursor_get() -> (usize, usize) {
    unsafe {
        (
            (*state::state_ptr()).cursor_col,
            (*state::state_ptr()).cursor_row,
        )
    }
}

/// カーソル位置を設定（row は画面内にクランプ）
pub fn cursor_set(col: usize, row: usize) {
    unsafe {
        (*state::state_ptr()).cursor_col = col;
        if let Some(info) = (*state::state_ptr()).fb_info {
            let rows = (info.height as usize) / GLYPH_H;
            (*state::state_ptr()).cursor_row = row.min(rows.saturating_sub(1));
        } else {
            (*state::state_ptr()).cursor_row = row.min(HEIGHT - 1);
        }
    }
}

/// カーソルをホーム（最上部テキスト行の先頭）へ
pub fn cursor_home() {
    unsafe {
        (*state::state_ptr()).cursor_row = (*state::state_ptr()).scroll_top_row;
        (*state::state_ptr()).cursor_col = 0;
    }
}

pub fn caret_hide_if_visible() {
    unsafe {
        if (*state::state_ptr()).caret_shown {
            if let Some((c, r)) = (*state::state_ptr()).last_caret {
                caret_xor_vbar(c, r);
            }
            (*state::state_ptr()).caret_shown = false;
        }
    }
}

const CARET_BAR_W: usize = 2; // 縦バーの太さ（px）

#[inline]
unsafe fn caret_xor_vbar(col: usize, row: usize) { unsafe {
    if let Some(info) = (*state::state_ptr()).fb_info {
        let bpp = (info.bpp / 8) as usize;
        if bpp == 0 {
            return;
        }
        let pitch = info.pitch as usize;
        let x0 = col.saturating_mul(GLYPH_W);
        let y0 = row.saturating_mul(GLYPH_H);
        // セルの左端（挿入位置）に縦バー（CARET_BAR_W px 幅、全高）
        let bar_w = CARET_BAR_W.clamp(1, GLYPH_W);
        let mut x = x0; // 挿入位置＝次に描く文字セルの左端
        let y = y0;
        if x as u32 >= info.width {
            x = (info.width.saturating_sub(1)) as usize;
        }
        let xmax = ((x + bar_w).min(info.width as usize)).saturating_sub(1);
        let ymax = ((y + GLYPH_H).min(info.height as usize)).saturating_sub(1);
        for yy in y..=ymax {
            let rowp = (*state::state_ptr()).fb_buffer.add(yy * pitch);
            for xx in x..=xmax {
                let p = rowp.add(xx * bpp);
                if bpp == 4 {
                    let v = core::ptr::read_volatile(p as *const u32);
                    core::ptr::write_volatile(p as *mut u32, (v ^ 0x00FF_FFFF) | (v & 0xFF00_0000));
                } else {
                    let b = core::ptr::read_volatile(p.add(0));
                    let g = core::ptr::read_volatile(p.add(1));
                    let r = core::ptr::read_volatile(p.add(2));
                    core::ptr::write_volatile(p.add(0), b ^ 0xFF);
                    core::ptr::write_volatile(p.add(1), g ^ 0xFF);
                    core::ptr::write_volatile(p.add(2), r ^ 0xFF);
                }
            }
        }
    }
}}

/// 現在位置から行末まで背景で塗り潰し（カーソル位置は維持）
pub fn clear_to_eol() {
    unsafe {
        if let Some(info) = (*state::state_ptr()).fb_info {
            cursor_hide_if_visible();
            caret_hide_if_visible();
            let saved_col = (*state::state_ptr()).cursor_col;
            let cols = (info.width as usize) / GLYPH_W;
            let base_x = (*state::state_ptr()).cursor_col * GLYPH_W;
            let base_y = (*state::state_ptr()).cursor_row * GLYPH_H;
            let bpp = (info.bpp / 8) as usize;
            if bpp == 4 {
                let [r, g, b] = (*state::state_ptr()).cur_bg_rgb;
                let color_px: u32 =
                    (b as u32) | ((g as u32) << 8) | ((r as u32) << 16) | (0xFFu32 << 24);
                let width_px = cols.saturating_mul(GLYPH_W).saturating_sub(base_x);
                let base_ptr = (*state::state_ptr())
                    .fb_buffer
                    .add(base_y * (info.pitch as usize) + base_x * 4);
                // 高速に該当行の残り領域を塗る
                fast_fill_32bpp_rows(base_ptr, info.pitch as usize, width_px, GLYPH_H, color_px);
            } else {
                let [r, g, b] = (*state::state_ptr()).cur_bg_rgb;
                for dx in base_x..(cols * GLYPH_W) {
                    for dy in 0..GLYPH_H {
                        let x = dx;
                        let y = base_y + dy;
                        if x as u32 >= info.width || y as u32 >= info.height {
                            continue;
                        }
                        let offset = y * (info.pitch as usize) + x * bpp;
                        let p = (*state::state_ptr()).fb_buffer.add(offset);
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
                    }
                }
            }
            (*state::state_ptr()).cursor_col = saved_col;
            cursor_show_if_hidden();
        }
    }
}

// ===== ANSI helpers =====
pub fn ansi_reset_colors() {
    unsafe {
        (*state::state_ptr()).cur_fg_rgb = (*state::state_ptr()).def_fg_rgb;
        (*state::state_ptr()).cur_bg_rgb = (*state::state_ptr()).def_bg_rgb;
    }
}
pub fn ansi_set_fg(rgb: [u8; 3]) {
    unsafe {
        (*state::state_ptr()).cur_fg_rgb = rgb;
    }
}
pub fn ansi_set_bg(rgb: [u8; 3]) {
    unsafe {
        (*state::state_ptr()).cur_bg_rgb = rgb;
    }
}

pub fn draw_pixel(x: usize, y: usize, rgb: [u8; 3]) {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() {
            return;
        }
        if let Some(info) = (*state::state_ptr()).fb_info {
            // Bounds check
            if x as u32 >= info.width || y as u32 >= info.height {
                return;
            }

            let bpp = (info.bpp / 8) as usize;
            if bpp == 0 {
                return;
            }

            let offset = y * (info.pitch as usize) + x * bpp;

            // Safety check: ensure offset is within framebuffer bounds
            let max_offset = (info.pitch as usize) * (info.height as usize);
            if offset + bpp > max_offset {
                return;
            }

            let ptr = (*state::state_ptr()).fb_buffer.add(offset);
            // BGR順序でピクセルを書き込み（多くのフレームバッファではBGR順序）
            write_volatile(ptr, rgb[2]); // B = rgb[2] (blue)
            if bpp > 1 {
                write_volatile(ptr.add(1), rgb[1]);
            } // G = rgb[1] (green)
            if bpp > 2 {
                write_volatile(ptr.add(2), rgb[0]);
            } // R = rgb[0] (red)
            if bpp > 3 {
                write_volatile(ptr.add(3), 0xFF);
            } // A = 255 (alpha)
        }
    }
}

