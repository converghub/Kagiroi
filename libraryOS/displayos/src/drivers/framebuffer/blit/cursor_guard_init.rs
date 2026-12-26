unsafe fn guard_apply_for_rect(x: usize, y: usize, w: usize, h: usize) { unsafe {
    if !GUARD_ENABLED.load(AO::Relaxed) {
        return;
    }
    if (*state::state_ptr()).boot_info_ptr.is_null() || (*state::state_ptr()).fb_buffer.is_null() {
        return;
    }
    let info = match (*state::state_ptr()).fb_info {
        Some(i) => i,
        None => return,
    };
    // 集合を構築（重複なし）
    let mut add_page = |va: usize| {
        let pb = page_base_of(va);
        for j in 0..(*state::state_ptr()).guarded_count {
            if (*state::state_ptr()).guarded_pages[j] == pb {
                return;
            }
        }
        if (*state::state_ptr()).guarded_count < 64 {
            (*state::state_ptr()).guarded_pages[(*state::state_ptr()).guarded_count] = pb;
            (*state::state_ptr()).guarded_count += 1;
        }
    };
    let bpp = (info.bpp / 8) as usize;
    let pitch = info.pitch as usize;
    let base = FB_VADDR_BASE;
    let maxw = info.width as usize;
    let maxh = info.height as usize;
    let x0 = x.min(maxw.saturating_sub(1));
    let y0 = y.min(maxh.saturating_sub(1));
    let x1 = (x0 + w).min(maxw);
    let y1 = (y0 + h).min(maxh);
    // 角+中点で近似的にカバー（十分）
    let sample = [
        (x0, y0),
        (x1.saturating_sub(1), y0),
        (x0, y1.saturating_sub(1)),
        (x1.saturating_sub(1), y1.saturating_sub(1)),
        (x0 + (x1 - x0) / 2, y0),
        (x0, y0 + (y1 - y0) / 2),
        (x1.saturating_sub(1), y0 + (y1 - y0) / 2),
        (x0 + (x1 - x0) / 2, y1.saturating_sub(1)),
    ];
    (*state::state_ptr()).guarded_count = 0;
    for (sx, sy) in sample {
        let off = sy * pitch + sx * bpp;
        let va = base + off;
        add_page(va);
    }
    // 取得したページを Read-Only に
    if let Some(caps) = unsafe { fb_caps_slice() } {
        for i in 0..(*state::state_ptr()).guarded_count {
            let pva = (*state::state_ptr()).guarded_pages[i];
            let idx = (pva - FB_VADDR_BASE) >> 12;
            if let Some(cap) = caps.get(idx) {
                let _ = ioos::cap::page_map(cap, pva as *mut u8, ioos::mem::PagePerm::R);
            }
        }
    }
    (*state::state_ptr()).guard_active = (*state::state_ptr()).guarded_count > 0;
}}

pub fn cursor_guard_handle_fault(fault_addr: u64) -> bool {
    unsafe {
        if !GUARD_ENABLED.load(AO::Relaxed) {
            return false;
        }
        if !(*state::state_ptr()).guard_active {
            return false;
        }
        let (base, size) = match fb_range() {
            Some(t) => t,
            None => return false,
        };
        let va = fault_addr as usize;
        if va < base || va >= base + size {
            return false;
        }
        // faultページがguard対象か
        let pb = page_base_of(va);
        let mut hit = false;
        let mut k = 0usize;
        while k < (*state::state_ptr()).guarded_count {
            if (*state::state_ptr()).guarded_pages[k] == pb {
                hit = true;
                break;
            }
            k += 1;
        }
        if !hit {
            return false;
        }
        // まずカーソルを確実に隠す
        cursor_hide_if_visible();
        // そのページだけRWに戻す
        if let Some(caps) = unsafe { fb_caps_slice() } {
            let idx = (pb - FB_VADDR_BASE) >> 12;
            if let Some(cap) = caps.get(idx) {
                let _ = ioos::cap::page_map(
                    cap,
                    pb as *mut u8,
                    ioos::mem::PagePerm::R | ioos::mem::PagePerm::W,
                );
            }
        }
        // リストから除外
        if k < (*state::state_ptr()).guarded_count {
            for j in k..(*state::state_ptr()).guarded_count - 1 {
                (*state::state_ptr()).guarded_pages[j] = (*state::state_ptr()).guarded_pages[j + 1];
            }
            (*state::state_ptr()).guarded_count -= 1;
        }
        (*state::state_ptr()).guard_active = (*state::state_ptr()).guarded_count > 0;
        true
    }
}

#[inline(always)]
pub(super) unsafe fn cursor_bbox() -> (usize, usize, usize, usize) { unsafe {
    // The pointer's image on the screen: from the pointer less the pixel
    // that points, cut to the screen.
    match (fb_dims(), cursor_sprite()) {
        (Some((w, h, _)), Some((ox, oy, image))) => {
            let (x0, y0) = (ox.max(0), oy.max(0));
            let x1 = (ox + image.w as i32).min(w as i32).max(x0);
            let y1 = (oy + image.h as i32).min(h as i32).max(y0);
            (x0 as usize, y0 as usize, (x1 - x0) as usize, (y1 - y0) as usize)
        }
        _ => (0, 0, 0, 0),
    }
}}

#[inline(always)]
pub(super) unsafe fn cursor_hide_if_visible() { unsafe {
    if (*state::state_ptr()).cursor_visible {
        guard_release_all();
        cursor_erase();
        (*state::state_ptr()).cursor_visible = false;
    }
}}

#[inline(always)]
pub(super) unsafe fn cursor_show_if_hidden() { unsafe {
    // リペイント中は再表示しない（repaint_end が責任を持って表示）
    if REPAINTING.load(Ordering::Acquire) || dawn_cursor_plane() {
        return;
    }
    if !(*state::state_ptr()).cursor_visible {
        let (x, y, bw, bh) = cursor_bbox();
        cursor_show_at(x, y, bw, bh);
        (*state::state_ptr()).cursor_visible = true;
        guard_apply_for_rect(x, y, bw, bh);
    }
}}

/// Puts back what the pointer's image covered.
unsafe fn cursor_erase() { unsafe {
    if (*state::state_ptr()).cursor_solid_active {
        if let Some(info) = (*state::state_ptr()).fb_info {
            cursor_restore_under(info.pitch as usize, (info.bpp / 8) as usize);
        }
        (*state::state_ptr()).cursor_solid_active = false;
    }
}}

pub fn cursor_init() {
    unsafe {
        // すでに初期化済みなら再初期化せず、位置や可視状態を保持する
        if (*state::state_ptr()).cursor_init_done {
            return;
        }
        if let Some((w, h, _)) = fb_dims() {
            let safe_x = ((w.saturating_mul(7)) / 8)
                .saturating_sub(cursor_size_px() * 2)
                .min(w.saturating_sub(1));
            let safe_y = ((h.saturating_mul(5)) / 6)
                .saturating_sub(cursor_size_px() * 2)
                .min(h.saturating_sub(1));
            (*state::state_ptr()).cursor_x = safe_x as i32;
            (*state::state_ptr()).cursor_y = safe_y as i32;
            let (x, y, bw, bh) = cursor_bbox();
            cursor_show_at(x, y, bw, bh);
            (*state::state_ptr()).cursor_visible = true;
            (*state::state_ptr()).cursor_init_done = true;
        }
    }
}

/// The framebuffer the boot information describes: the memory that is mapped,
/// and so the largest mode the display can be given while it runs.
pub fn fb_reserved_size() -> Option<(usize, usize)> {
    unsafe {
        let st = state::state_ptr();
        if !(*st).boot_info_ptr.is_null()
            && let Some(boot) = BootInfo::from_ptr((*st).boot_info_ptr.cast::<u8>())
        {
            let info = boot.fb_info();
            if info.width != 0 && info.height != 0 {
                return Some((info.width as usize, info.height as usize));
            }
        }
        (*st).fb_info.map(|i| (i.width as usize, i.height as usize))
    }
}

/// Whether `width`x`height` lies inside a reservation of `reserved` pixels
/// whose rows are `pitch` bytes of 32-bit pixels.
pub fn display_mode_fits(width: u32, height: u32, reserved: (u32, u32), pitch: u32) -> bool {
    width != 0
        && height != 0
        && width <= reserved.0
        && height <= reserved.1
        && width.checked_mul(4).is_some_and(|row| row <= pitch)
}

/// Show `width`x`height` pixels of the reserved framebuffer from now on. The
/// mapping and the row length stay as they were at boot; only the visible
/// extent changes, so every reader of `fb_size()` follows. The caller redraws.
/// Returns whether the mode changed.
pub fn set_display_mode(width: u32, height: u32) -> bool {
    unsafe {
        let st = state::state_ptr();
        let Some(info) = (*st).fb_info else {
            return false;
        };
        let Some((reserved_w, reserved_h)) = fb_reserved_size() else {
            return false;
        };
        if !display_mode_fits(
            width,
            height,
            (reserved_w as u32, reserved_h as u32),
            info.pitch,
        ) || (info.width, info.height) == (width, height)
        {
            return false;
        }
        // The pointer's saved pixels belong to the old extent: put them back
        // before it moves, then let the pointer come to rest inside the new one.
        if (*st).cursor_init_done {
            guard_release_all();
            cursor_erase();
        }
        let mut next = info;
        next.width = width;
        next.height = height;
        (*st).fb_info = Some(next);
        (*st).clip_count = 0;
    }
    cursor_move_by(0, 0);
    if text_console_enabled() {
        clear_screen();
    }
    true
}

pub fn cursor_move_by(dx: i16, dy: i16) {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() || !(*state::state_ptr()).cursor_init_done {
            return;
        }
        if let Some((w, h, _)) = fb_dims() {
            // 描画クリティカル区間中は位置だけ更新し、描画はrepaint_endに委ねる
            if REPAINTING.load(Ordering::Acquire) || dawn_cursor_plane() {
                let mut nx = (*state::state_ptr()).cursor_x + dx as i32;
                let mut ny = (*state::state_ptr()).cursor_y + dy as i32;
                if nx < 0 {
                    nx = 0;
                }
                if ny < 0 {
                    ny = 0;
                }
                if nx >= w as i32 {
                    nx = (w - 1) as i32;
                }
                if ny >= h as i32 {
                    ny = (h - 1) as i32;
                }
                (*state::state_ptr()).cursor_x = nx;
                (*state::state_ptr()).cursor_y = ny;
                // カーソルはrepaint中は非表示のまま
                return;
            }
            // guard解除→旧位置の画素を戻す
            guard_release_all();
            cursor_erase();
            let mut nx = (*state::state_ptr()).cursor_x + dx as i32;
            let mut ny = (*state::state_ptr()).cursor_y + dy as i32;
            if nx < 0 {
                nx = 0;
            }
            if ny < 0 {
                ny = 0;
            }
            if nx >= w as i32 {
                nx = (w - 1) as i32;
            }
            if ny >= h as i32 {
                ny = (h - 1) as i32;
            }
            (*state::state_ptr()).cursor_x = nx;
            (*state::state_ptr()).cursor_y = ny;
            // 新位置を表示
            let (x, y, bw, bh) = cursor_bbox();
            cursor_show_at(x, y, bw, bh);
            (*state::state_ptr()).cursor_visible = true;
            guard_apply_for_rect(x, y, bw, bh);
        }
    }
}

/// 近未来モダン（淡いライトグラデ＋アクセントライン）
pub fn apply_theme_modern() {
    repaint_begin();
    // 背景色を先に適用してから、高速クリアで一気に反映
    let c_bg = [0xEC, 0xEF, 0xF4]; // #ECEFF4
    set_colors([0x12, 0x18, 0x20], c_bg);
    clear_fb(); // fast fill (32bpp uses rep stosq)
                // カーソル/行位置を他テーマと揃える（クリアは行わない）
    unsafe {
        (*state::state_ptr()).status_row = 0;
        (*state::state_ptr()).scroll_top_row = 1;
        (*state::state_ptr()).cursor_row = (*state::state_ptr()).scroll_top_row;
        (*state::state_ptr()).cursor_col = 0;
    }
    // アクセント: トップに細いシアン系ライン（わずかな描画だけ）
    draw_accent_top_line([0x59, 0xCA, 0xE8]); // #59CAE8
    draw_status(" Kagiroi DisplayOS | modern theme ");
    repaint_end();
}

pub unsafe fn init(boot_info: *const BootInfo) { unsafe {
    if (*state::state_ptr()).init_done {
        // 既に初期化済み
        return;
    }

    let boot_info = BootInfo::from_ptr(boot_info.cast::<u8>())
        .map(|boot_info| boot_info as *const BootInfo)
        .unwrap_or(core::ptr::null());
    if !boot_info.is_null() {
        (*state::state_ptr()).boot_info_ptr = boot_info;
    }

    // 入口マーカー（必ずシリアルに出す）
    {
        let s = b"[DISPLAYOS][FB] init enter\n";
        let _ = syscall::sys_write(STDOUT_FD, s.as_ptr(), s.len());
        // boot_info 引数と (*state::state_ptr()).boot_info_ptr のダンプ
        {
            let mut buf = [0u8; 96];
            let mut n = 0;
            let p = b"[DISPLAYOS][FB] boot_info=0x";
            for &b in p {
                buf[n] = b;
                n += 1;
            }
            let mut v = boot_info as u64;
            for i in (0..16).rev() {
                let d = ((v >> (i * 4)) & 0xF) as u8;
                buf[n] = b"0123456789ABCDEF"[d as usize];
                n += 1;
            }
            buf[n] = b'\n';
            n += 1;
            let _ = syscall::sys_write(STDOUT_FD, buf.as_ptr(), n);
        }
        {
            let mut buf = [0u8; 96];
            let mut n = 0;
            let p = b"[DISPLAYOS][FB] (*state::state_ptr()).boot_info_ptr=0x";
            for &b in p {
                buf[n] = b;
                n += 1;
            }
            let mut v = (*state::state_ptr()).boot_info_ptr as u64;
            for i in (0..16).rev() {
                let d = ((v >> (i * 4)) & 0xF) as u8;
                buf[n] = b"0123456789ABCDEF"[d as usize];
                n += 1;
            }
            buf[n] = b'\n';
            n += 1;
            let _ = syscall::sys_write(STDOUT_FD, buf.as_ptr(), n);
        }
        if !boot_info.is_null() {
            // cap_count を (*state::state_ptr()).boot_info_ptr からも読み、表示
            let bi = BootInfo::from_ptr(boot_info.cast::<u8>())
                .expect("BootInfo was validated before framebuffer state publication");
            // Capture ABI version for HUD/serial
            (*state::state_ptr()).abi_major = bi.abi_major();
            (*state::state_ptr()).abi_minor = bi.abi_minor();
            {
                // Serial: show ABI (hex + decimal)
                let mut buf = [0u8; 128];
                let mut n = 0usize;
                let p = b"[HUD][BOOT] abi major=0x";
                for &b in p {
                    buf[n] = b;
                    n += 1;
                }
                let mut v = (*state::state_ptr()).abi_major as u64;
                for i in (0..4).rev() {
                    let d = ((v >> (i * 4)) & 0xF) as u8;
                    buf[n] = b"0123456789ABCDEF"[d as usize];
                    n += 1;
                }
                let p = b" minor=0x";
                for &b in p {
                    buf[n] = b;
                    n += 1;
                }
                let mut w = (*state::state_ptr()).abi_minor as u64;
                for i in (0..4).rev() {
                    let d = ((w >> (i * 4)) & 0xF) as u8;
                    buf[n] = b"0123456789ABCDEF"[d as usize];
                    n += 1;
                }
                let p = b" dec=";
                for &b in p {
                    buf[n] = b;
                    n += 1;
                }
                // decimal short
                hud_write_dec(&mut buf, &mut n, (*state::state_ptr()).abi_major as u64);
                buf[n] = b'.';
                n += 1;
                hud_write_dec(&mut buf, &mut n, (*state::state_ptr()).abi_minor as u64);
                buf[n] = b'\n';
                n += 1;
                let _ = syscall::sys_write(STDOUT_FD, buf.as_ptr(), n);
            }
            let mut buf = [0u8; 96];
            let mut n = 0;
            let p = b"[DISPLAYOS][FB] cap_count=";
            for &b in p {
                buf[n] = b;
                n += 1;
            }
            let mut v = bi.cap_count() as u64;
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
                buf[n] = tmp[m];
                n += 1;
            }
            buf[n] = b'\n';
            n += 1;
            let _ = syscall::sys_write(STDOUT_FD, buf.as_ptr(), n);
        }
    }

    // BootInfo由来のフレームバッファ情報を使用して個別ページcapabilityでマッピング
    if (*state::state_ptr()).fb_buffer.is_null() && !(*state::state_ptr()).boot_info_ptr.is_null() {
        let boot = BootInfo::from_ptr((*state::state_ptr()).boot_info_ptr.cast::<u8>())
            .expect("framebuffer state retains only validated BootInfo pointers");
        let info = boot.fb_info();
        (*state::state_ptr()).fb_info = Some(*info);

        // 個別ページcapabilityを使用してフレームバッファを一括マッピング（高速）
        let caps = boot.cap_array();
        // デバッグ用にcap配列の概要を出力（成功可否に関わらず）
        {
            let mut buf = [0u8; 64];
            let mut n = 0usize;
            let s = b"[DISPLAYOS][FB] caps_len=";
            for &b in s {
                buf[n] = b;
                n += 1;
            }
            let mut v = caps.len() as u64;
            let mut tmp = [0u8; 20];
            let mut m = 0usize;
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
                buf[n] = tmp[m];
                n += 1;
            }
            buf[n] = b'\n';
            n += 1;
            let _ = syscall::sys_write(STDOUT_FD, buf.as_ptr(), n);
        }
        let mut fb_pages_mapped = 0;
        let mut first_fb_vaddr = 0usize;

        // 必要ページ数を算定（pitch * height をページ境界繰り上げ）
        let needed_pages = compute_fb_needed_pages(info);

        // 進捗ログ: 必要ページ数
        {
            let mut buf = [0u8; 96];
            let mut n = 0;
            let s = b"[DISPLAYOS][FB] needed_pages=";
            for &b in s {
                buf[n] = b;
                n += 1;
            }
            let mut v = needed_pages as u64;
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
                buf[n] = tmp[m];
                n += 1;
            }
            buf[n] = b'\n';
            n += 1;
            let _ = syscall::sys_write(STDOUT_FD, buf.as_ptr(), n);
        }

        {
            let mut buf = [0u8; 128];
            let mut idx = 0usize;
            let prefix = b"[DISPLAYOS][FB] fb_info width=";
            for &b in prefix {
                buf[idx] = b;
                idx += 1;
            }
            idx += write_uint(&mut buf[idx..], info.width as u64);
            let mid = b" height=";
            for &b in mid {
                buf[idx] = b;
                idx += 1;
            }
            idx += write_uint(&mut buf[idx..], info.height as u64);
            let mid = b" pitch=";
            for &b in mid {
                buf[idx] = b;
                idx += 1;
            }
            idx += write_uint(&mut buf[idx..], info.pitch as u64);
            let mid = b" bpp=";
            for &b in mid {
                buf[idx] = b;
                idx += 1;
            }
            idx += write_uint(&mut buf[idx..], info.bpp as u64);
            let mid = b" needed=";
            for &b in mid {
                buf[idx] = b;
                idx += 1;
            }
            idx += write_uint(&mut buf[idx..], needed_pages as u64);
            let mid = b" base_pfn=0x";
            for &b in mid {
                buf[idx] = b;
                idx += 1;
            }
            let base_pfn = ResId(info.fb_range_cap.res_id).payload() as u64;
            idx += write_hex(&mut buf[idx..], base_pfn);
            buf[idx] = b'\n';
            idx += 1;
            let _ = syscall::sys_write(STDOUT_FD, buf.as_ptr(), idx);
        }

        let fb_caps_slice = match collect_framebuffer_caps(boot, info) {
                Ok(slice) => slice,
                Err(err) => {
                    report_fb_cap_error(err);
                    let msg = b"[DISPLAYOS][FB] framebuffer capability collection failed\n";
                    let _ = syscall::sys_write(STDOUT_FD, msg.as_ptr(), msg.len());
                    unsafe {
                        (*state::state_ptr()).fb_page_caps = None;
                    }
                    return;
                }
            };

        // 一括マップ: 選別済みcapabilityのみを使用
        let mut perm = libos_common::cap::Perm::R | libos_common::cap::Perm::W;
        // aarch64 は WB マップ + 明示 cache maintenance で DMA 可視性を保証する。
        // 低位の identity map と異なる属性 (UC) を避ける。
        let rc = crate::syscall::sys_exo_map_caps(
            fb_caps_slice.as_ptr() as usize,
            fb_caps_slice.len(),
            FB_VADDR_BASE,
            perm,
        );
        if rc != 0 {
            crate::serial_println!("[GUI] fb_cap_error: sys_exo_map_caps rc={}", rc);
            let msg = b"[DISPLAYOS][FB] sys_exo_map_caps failed; framebuffer unavailable\n";
            let _ = syscall::sys_write(STDOUT_FD, msg.as_ptr(), msg.len());
            unsafe {
                (*state::state_ptr()).fb_page_caps = None;
            }
            return;
        }
        fb_pages_mapped = fb_caps_slice.len();
        first_fb_vaddr = FB_VADDR_BASE;

        // 進捗ログ: 実際に張れた枚数と先頭VADDR
        {
            let mut buf = [0u8; 120];
            let mut n = 0;
            let s = b"[DISPLAYOS][FB] mapped_pages=";
            for &b in s {
                buf[n] = b;
                n += 1;
            }
            // pages (dec)
            let mut v = fb_pages_mapped as u64;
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
                buf[n] = tmp[m];
                n += 1;
            }
            let s = b" first=0x";
            for &b in s {
                buf[n] = b;
                n += 1;
            }
            // first_fb_vaddr (hex16)
            let mut x = first_fb_vaddr as u64;
            for i in (0..16).rev() {
                let d = ((x >> (i * 4)) & 0xF) as u8;
                buf[n] = b"0123456789ABCDEF"[d as usize];
                n += 1;
            }
            buf[n] = b'\n';
            n += 1;
            let _ = syscall::sys_write(STDOUT_FD, buf.as_ptr(), n);
        }

        // フレームバッファが有効なグラフィックスモードかチェック
        if info.bpp >= 24
            && info.width > 0
            && info.height > 0
            && info.pitch > 0
            && fb_pages_mapped > 0
            && first_fb_vaddr != 0
        {
            (*state::state_ptr()).fb_buffer = first_fb_vaddr as *mut u8;
            (*state::state_ptr()).scanout_buffer = (*state::state_ptr()).fb_buffer;
            SHADOW_ENABLED.store(false, Ordering::Release);
            // 最初のバイトをテストして実際にマッピングされているか確認
            let test_result = core::ptr::read_volatile((*state::state_ptr()).fb_buffer);
            let _ = test_result; // 未使用変数警告を抑制

            // 成功を明示
            let msg = b"[DISPLAYOS] Graphics framebuffer is ready for drawing\n";
            let _ = syscall::sys_write(STDOUT_FD, msg.as_ptr(), msg.len());
        } else {
            (*state::state_ptr()).fb_buffer = core::ptr::null_mut();
            (*state::state_ptr()).scanout_buffer = core::ptr::null_mut();
            SHADOW_ENABLED.store(false, Ordering::Release);
        }
    }

    (*state::state_ptr()).init_done = true;

    // 初期化完了の詳細メッセージ
    let final_msg = b"[DISPLAYOS] Framebuffer initialization completed successfully!\n";
    let _ = syscall::sys_write(libos_common::STDOUT_FD, final_msg.as_ptr(), final_msg.len());

    if !(*state::state_ptr()).fb_buffer.is_null() {
        let fb_msg = b"[DISPLAYOS] Graphics framebuffer is ready for drawing\n";
        let _ = syscall::sys_write(libos_common::STDOUT_FD, fb_msg.as_ptr(), fb_msg.len());
    }

}}

// 16x16 bitmap font patterns (larger for better visibility)
