use crate::drivers::arch;
use crate::drivers::log::{Color, LogLevel};
use crate::serial_println;
use crate::sync::Mutex;
use bootloader_api::info::{FrameBuffer, FrameBufferInfo, PixelFormat};
use core::fmt::{self};
use noto_sans_mono_bitmap::FontWeight;

pub struct FrameBufferLogger {
    framebuffer: &'static mut FrameBuffer,
    x_pos: usize, // ピクセル単位のX座標
    y_pos: usize, // ピクセル単位のY座標
    glyph_width: usize,
    glyph_height: usize,
    current_row: usize, // 現在の行番号（0-based）
    current_col: usize, // 現在の列番号（0-based）
    max_rows: usize,    // 画面の最大行数
    max_cols: usize,    // 1行の最大列数
}

impl FrameBufferLogger {
    pub fn new(fb: &'static mut FrameBuffer) -> Self {
        let _info = fb.info();
        serial_println!("[DEBUG] Creating framebuffer logger:");
        serial_println!("[DEBUG] - Resolution: {}x{}", _info.width, _info.height);
        serial_println!(
            "[DEBUG] - Stride: {}, BPP: {}",
            _info.stride,
            _info.bytes_per_pixel
        );

        // テスト用の文字'M'でフォントサイズを取得
        let test_glyph = noto_sans_mono_bitmap::get_raster(
            'M',
            FontWeight::Regular,
            noto_sans_mono_bitmap::RasterHeight::Size16,
        )
        .unwrap();

        let glyph_width = test_glyph.width();
        let glyph_height = test_glyph.height();
        let max_rows = _info.height / glyph_height;
        let max_cols = _info.width / glyph_width;

        Self {
            framebuffer: fb,
            x_pos: 0,
            y_pos: 0,
            glyph_width,
            glyph_height,
            current_row: 0,
            current_col: 0,
            max_rows,
            max_cols,
        }
    }

    // 行・列の位置を更新し、対応するピクセル座標を設定
    fn update_pixel_position(&mut self) {
        self.x_pos = self.current_col * self.glyph_width;
        self.y_pos = self.current_row * self.glyph_height;
    }

    pub fn new_line(&mut self) -> Result<(), &'static str> {
        // (trace disabled) avoid serial logging while holding FB lock to prevent lock inversion

        // 現在の行を保存
        let _old_row = self.current_row;

        // 行頭に移動
        self.current_col = 0;

        // 次の行へ
        self.current_row += 1;

        // 画面下端を超えたら1行だけスクロール
        if self.current_row >= self.max_rows {
            // avoid serial logging here (see above)
            self.scroll_up(1)?; // 1行単位でスクロール
            self.current_row = self.max_rows - 1;

            // avoid serial logging here (see above)
        }

        // ピクセル座標を更新
        self.update_pixel_position();
        Ok(())
    }

    pub fn draw_char_colored(
        &mut self,
        ch: char,
        fg: Color,
        bg: Option<Color>,
    ) -> Result<(), &'static str> {
        arch::without_interrupts(|| {
            use noto_sans_mono_bitmap::RasterHeight;

            // 改行文字の場合は即座にnew_lineを呼び出す
            if ch == '\n' {
                return self.new_line();
            }

            let glyph = match noto_sans_mono_bitmap::get_raster(
                ch,
                FontWeight::Regular,
                RasterHeight::Size16,
            ) {
                Some(g) => g,
                None => return Ok(()), // 未対応の文字は無視
            };

            // 行末チェック（改行のみ）
            if self.current_col >= self.max_cols {
                self.new_line()?;
            }

            // 描画（文字全体を描画）
            for (dy, row) in glyph.raster().iter().enumerate() {
                for (dx, &intensity) in row.iter().enumerate() {
                    if intensity > 0 {
                        let r = (fg.r as u16 * intensity as u16 / 255) as u8;
                        let g = (fg.g as u16 * intensity as u16 / 255) as u8;
                        let b = (fg.b as u16 * intensity as u16 / 255) as u8;
                        self.plot_pixel_rgb(self.x_pos + dx, self.y_pos + dy, r, g, b)?;
                    } else if let Some(bg_color) = bg {
                        self.plot_pixel_rgb(
                            self.x_pos + dx,
                            self.y_pos + dy,
                            bg_color.r,
                            bg_color.g,
                            bg_color.b,
                        )?;
                    }
                }
            }

            // カーソル移動は一元化
            self.move_cursor_forward();
            Ok(())
        })
    }

    pub fn move_cursor_forward(&mut self) {
        // 現在位置を更新
        self.current_col += 1;

        // 行末に達した場合のみnew_lineを呼ぶ
        if self.current_col >= self.max_cols {
            let _ = self.new_line();
        } else {
            // 通常の移動の場合はピクセル位置だけ更新
            self.update_pixel_position();
        }
    }

    pub fn get_framebuffer_mut(&mut self) -> &mut FrameBuffer {
        self.framebuffer
    }

    pub fn get_info(&self) -> FrameBufferInfo {
        self.framebuffer.info()
    }

    fn plot_pixel_rgb(
        &mut self,
        x: usize,
        y: usize,
        r: u8,
        g: u8,
        b: u8,
    ) -> Result<(), &'static str> {
        let _info = self.get_info();
        if x >= _info.width || y >= _info.height {
            return Ok(()); // 画面外は無視
        }

        let pixel_offset = y * _info.stride + x;
        let byte_offset = pixel_offset * _info.bytes_per_pixel;
        let buffer = self.framebuffer.buffer_mut();

        if byte_offset + 2 >= buffer.len() {
            return Err("Buffer overflow in plot_pixel");
        }

        match _info.pixel_format {
            PixelFormat::Rgb => {
                buffer[byte_offset] = r;
                buffer[byte_offset + 1] = g;
                buffer[byte_offset + 2] = b;
            }
            PixelFormat::Bgr => {
                buffer[byte_offset] = b;
                buffer[byte_offset + 1] = g;
                buffer[byte_offset + 2] = r;
            }
            _ => return Err("Unsupported pixel format"),
        }

        Ok(())
    }

    pub fn scroll_up(&mut self, lines: usize) -> Result<(), &'static str> {
        let _info = self.get_info();
        if lines == 0 {
            return Ok(());
        }

        // lines引数に基づいてスクロール量を計算
        let scroll_pixels = lines * self.glyph_height;

        let buffer = self.framebuffer.buffer_mut();
        let bytes_per_pixel = _info.bytes_per_pixel;
        let row_bytes = _info.stride * bytes_per_pixel;
        let scroll_bytes = scroll_pixels * row_bytes;

        // バッファ範囲チェック
        if scroll_bytes > buffer.len() {
            return Err("Scroll would exceed buffer bounds");
        }

        // lines行分上にコピー
        for y in 0..(_info.height.saturating_sub(scroll_pixels)) {
            let src_start = (y + scroll_pixels) * row_bytes;
            let dst_start = y * row_bytes;

            if src_start + row_bytes > buffer.len() {
                break; // バッファ範囲外になったら中断
            }

            buffer.copy_within(src_start..src_start + row_bytes, dst_start);
        }

        // スクロールした分をクリア
        let start_clear = (_info.height.saturating_sub(scroll_pixels)) * row_bytes;
        if start_clear < buffer.len() {
            buffer[start_clear..].fill(0);
        }

        Ok(())
    }

    pub fn erase_cursor(&mut self) -> Result<(), &'static str> {
        let cursor_width = 2;
        let cursor_height = self.glyph_height;

        // カーソル位置を黒で塗りつぶして消去
        for y in 0..cursor_height {
            for x in 0..cursor_width {
                self.plot_pixel_rgb(self.x_pos + x, self.y_pos + y, 0, 0, 0)?;
            }
        }
        Ok(())
    }

    pub fn log(&mut self, level: LogLevel, args: &fmt::Arguments) {
        // エラーハンドリングを追加
        if let Err(e) = self.try_log(level, args) {
            serial_println!("[ERROR] Framebuffer log failed: {:?}", e);
        }
    }

    fn try_log(&mut self, level: LogLevel, args: &fmt::Arguments) -> Result<(), &'static str> {
        let color = level.color();

        // プレフィックスを色付きで出力
        for c in "[".chars() {
            self.draw_char_colored(c, color, None)?;
        }
        for c in level.as_str().chars() {
            self.draw_char_colored(c, color, None)?;
        }
        for c in "] ".chars() {
            self.draw_char_colored(c, color, None)?;
        }

        // メッセージ本体を白色で出力
        let white = Color {
            r: 255,
            g: 255,
            b: 255,
        };

        // 一時的なWriterを作成してメッセージを処理
        struct LogWriter<'a> {
            logger: &'a mut FrameBufferLogger,
            color: Color,
            error: Option<&'static str>,
        }

        impl<'a> fmt::Write for LogWriter<'a> {
            fn write_str(&mut self, s: &str) -> fmt::Result {
                for c in s.chars() {
                    if let Err(e) = self.logger.draw_char_colored(c, self.color, None) {
                        self.error = Some(e);
                        return Err(fmt::Error);
                    }
                }
                Ok(())
            }
        }

        let mut writer = LogWriter {
            logger: self,
            color: white,
            error: None,
        };

        if let Err(_) = fmt::write(&mut writer, *args) {
            return Err(writer.error.unwrap_or("Failed to format message"));
        }

        self.new_line()?;
        Ok(())
    }
}

// フレームバッファ用のシングルトン
lazy_static::lazy_static! {
    pub static ref FB_LOGGER: Mutex<Option<FrameBufferLogger>> = Mutex::new(None);
}
