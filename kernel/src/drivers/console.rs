use crate::drivers::framebuffer_logger::FB_LOGGER;
use crate::drivers::log::Color;
use crate::serial_println;

/// 診断用の出力だけを残す。対話編集はDisplayOS/libOSが担当する。
pub trait Console {
    /// 文字列を色付きで出力
    fn write_str_colored(&mut self, s: &str, fg: Color, bg: Option<Color>);

    /// カーソルを非表示
    fn hide_cursor(&mut self);

    /// 改行
    fn new_line(&mut self) -> Result<(), &'static str>;
}

/// フレームバッファ用コンソール実装
pub struct FrameBufferConsole;

impl FrameBufferConsole {
    pub fn new() -> Self {
        Self
    }

    pub fn write_str_colored(
        &mut self,
        s: &str,
        color: Color,
        bg: Option<Color>,
    ) -> Result<(), &'static str> {
        let mut logger = FB_LOGGER.lock();
        let logger = logger
            .as_mut()
            .ok_or("Framebuffer logger not initialized")?;

        for c in s.chars() {
            if c == '\n' {
                logger.new_line()?;
                continue;
            }

            // 現在位置に文字を描画（行末チェックはdraw_char_colored側に任せる）
            logger.draw_char_colored(c, color, bg)?;
        }
        Ok(())
    }
}

impl Console for FrameBufferConsole {
    fn write_str_colored(&mut self, s: &str, fg: Color, bg: Option<Color>) {
        let _ = self.write_str_colored(s, fg, bg);
    }

    fn hide_cursor(&mut self) {
        if let Some(logger) = FB_LOGGER.lock().as_mut() {
            logger.erase_cursor().unwrap_or_else(|_| {
                serial_println!("Failed to erase cursor");
            });
        }
    }

    fn new_line(&mut self) -> Result<(), &'static str> {
        let mut logger = FB_LOGGER.lock();
        let logger = logger
            .as_mut()
            .ok_or("Framebuffer logger not initialized")?;
        logger.new_line()
    }
}

/// シリアルポート用コンソール実装
pub struct SerialConsole;

impl SerialConsole {
    pub fn new() -> Self {
        Self
    }
}

impl Console for SerialConsole {
    fn write_str_colored(&mut self, s: &str, fg: Color, bg: Option<Color>) {
        // ANSIエスケープシーケンスを使用して色を設定
        if let Some(bg) = bg {
            crate::serial_print!(
                "\x1b[38;2;{};{};{}m\x1b[48;2;{};{};{}m{}\x1b[0m",
                fg.r,
                fg.g,
                fg.b,
                bg.r,
                bg.g,
                bg.b,
                s
            );
        } else {
            crate::serial_print!("\x1b[38;2;{};{};{}m{}\x1b[0m", fg.r, fg.g, fg.b, s);
        }
    }

    fn hide_cursor(&mut self) {
        crate::serial_print!("\x1b[?25l");
    }

    fn new_line(&mut self) -> Result<(), &'static str> {
        crate::serial_print!("\n");
        Ok(())
    }
}

/// フレームバッファとシリアル出力を統合したコンソール
pub struct CombinedConsole {
    fb: FrameBufferConsole,
    serial: SerialConsole,
}

impl CombinedConsole {
    pub fn new() -> Self {
        Self {
            fb: FrameBufferConsole::new(),
            serial: SerialConsole::new(),
        }
    }
}

impl Console for CombinedConsole {
    fn write_str_colored(&mut self, s: &str, fg: Color, bg: Option<Color>) {
        // シリアル→FB の順序を維持
        self.serial.write_str_colored(s, fg, bg);
        let _ = self.fb.write_str_colored(s, fg, bg);
    }

    fn hide_cursor(&mut self) {
        // シリアル→FB の順序を維持
        self.serial.hide_cursor();
        self.fb.hide_cursor();
    }

    fn new_line(&mut self) -> Result<(), &'static str> {
        // シリアル→FB の順序を維持
        self.serial.new_line()?;
        self.fb.new_line()?;
        Ok(())
    }
}
