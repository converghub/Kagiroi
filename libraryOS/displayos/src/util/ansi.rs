//! Minimal ANSI escape parser for DisplayOS framebuffer console.
//! Supports a subset: CSI SGR (0,30-37,40-47,90-97,100-107),
//! cursor move (A,B,C,D), cursor position (H/f), clear screen (2J), clear line (K).

use crate::drivers::framebuffer as fb;

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Esc,
    Csi,
}

pub struct Ansi {
    state: State,
    // CSI numeric args (max 8)
    args: [u16; 8],
    argc: usize,
}

impl Ansi {
    pub const fn new() -> Self {
        Self {
            state: State::Ground,
            args: [0; 8],
            argc: 0,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        // すべての描画を1トランザクションで囲み、
        // カーソル残像を防止（描画中はソフトカーソルを非表示）
        fb::repaint_begin();
        // 高速パス: Ground状態でESCや制御文字が来るまでをまとめて描画
        let mut i = 0usize;
        while i < bytes.len() {
            match self.state {
                State::Ground => {
                    // find next ESC or C0 (<0x20) that we handle specially
                    let mut j = i;
                    while j < bytes.len() {
                        let b = bytes[j];
                        if b == 0x1B
                            || (b < 0x20 && b != b'\n' && b != b'\r' && b != 0x08 && b != 0x09)
                        {
                            break;
                        }
                        j += 1;
                    }
                    if j > i {
                        // draw run [i..j) (printables, tab/newline/carriage handled separately)
                        // first, emit tabs/newlines individually to keep cursor logic
                        let mut k = i;
                        while k < j {
                            let b = bytes[k];
                            match b {
                                b'\n' => fb::write_char_nocursor('\n'),
                                b'\r' => fb::write_char_nocursor('\r'),
                                0x09 => fb::write_char_nocursor('\t'),
                                0x08 => fb::write_char_nocursor('\x08'),
                                _ => {
                                    // accumulate plain printable chunk
                                    let start = k;
                                    let mut end = k;
                                    while end < j {
                                        let c = bytes[end];
                                        if c == b'\n' || c == b'\r' || c == 0x09 || c == 0x08 {
                                            break;
                                        }
                                        end += 1;
                                    }
                                    fb::draw_text_run(&bytes[start..end]);
                                    k = end;
                                    continue;
                                }
                            }
                            k += 1;
                        }
                        i = j;
                        continue;
                    }
                    // fallthrough to handle ESC or control
                    self.byte(bytes[i]);
                    i += 1;
                }
                _ => {
                    self.byte(bytes[i]);
                    i += 1;
                }
            }
        }
        fb::repaint_end();
    }

    fn reset_args(&mut self) {
        self.args = [0; 8];
        self.argc = 0;
    }

    fn push_digit(&mut self, d: u8) {
        if self.argc == 0 {
            self.argc = 1;
        }
        let i = self.argc - 1;
        let cur = self.args[i] as u32;
        let nd = d as u32 - 48;
        let v = (cur.saturating_mul(10)).saturating_add(nd);
        self.args[i] = v.min(u16::MAX as u32) as u16;
    }

    fn next_arg(&mut self) {
        if self.argc < self.args.len() {
            self.argc += 1;
        }
    }

    fn arg(&self, idx: usize, default: u16) -> u16 {
        if idx < self.argc && self.argc > 0 {
            self.args[idx]
        } else {
            default
        }
    }

    fn byte(&mut self, b: u8) {
        match self.state {
            State::Ground => match b {
                0x1B => {
                    // ESC
                    self.state = State::Esc;
                }
                b'\n' => fb::write_char_nocursor('\n'),
                b'\r' => fb::write_char_nocursor('\r'),
                0x08 => fb::write_char_nocursor('\x08'),
                0x09 => fb::write_char('\t'),
                0x00..=0x1F => { /* ignore other C0 */ }
                _ => fb::draw_text_run(&[b]),
            },
            State::Esc => match b {
                b'[' => {
                    self.state = State::Csi;
                    self.reset_args();
                }
                _ => {
                    self.state = State::Ground;
                }
            },
            State::Csi => {
                match b {
                    b'0'..=b'9' => self.push_digit(b),
                    b';' => self.next_arg(),
                    // Final byte
                    b'm' => {
                        self.csi_sgr();
                        self.state = State::Ground;
                    }
                    b'H' | b'f' => {
                        self.csi_cup();
                        self.state = State::Ground;
                    }
                    b'A' => {
                        self.csi_rel_move(0, -(self.arg(0, 1) as i32));
                        self.state = State::Ground;
                    }
                    b'B' => {
                        self.csi_rel_move(0, self.arg(0, 1) as i32);
                        self.state = State::Ground;
                    }
                    b'C' => {
                        self.csi_rel_move(self.arg(0, 1) as i32, 0);
                        self.state = State::Ground;
                    }
                    b'D' => {
                        self.csi_rel_move(-(self.arg(0, 1) as i32), 0);
                        self.state = State::Ground;
                    }
                    b'J' => {
                        self.csi_ed();
                        self.state = State::Ground;
                    }
                    b'K' => {
                        fb::clear_to_eol();
                        self.state = State::Ground;
                    }
                    _ => {
                        // unsupported CSI; drop back to ground
                        self.state = State::Ground;
                    }
                }
            }
        }
    }

    fn csi_ed(&mut self) {
        // Only support ESC[2J (clear entire screen) + home
        let mode = self.arg(0, 0);
        if mode == 2 || mode == 0 {
            // accept 0 as full clear for simplicity
            fb::clear_screen();
            fb::cursor_home();
        }
    }

    fn csi_cup(&mut self) {
        // ESC[row;col H (1-based). Row 1 is first text row (below status)
        let row1 = self.arg(0, 1) as i32;
        let col1 = self.arg(1, 1) as i32;
        let (cols, rows, top) = fb::term_geometry();
        let r = (row1.max(1).min(rows as i32) - 1 + top as i32) as usize;
        let c = (col1.max(1).min(cols as i32) - 1) as usize;
        fb::cursor_set(c, r);
    }

    fn csi_rel_move(&mut self, dx: i32, dy: i32) {
        let (cols, _rows, _top) = fb::term_geometry();
        let (mut c, r) = fb::cursor_get();
        let uc = c as i32 + dx;
        let ur = r as i32 + dy;
        c = uc.max(0).min((cols as i32 - 1).max(0)) as usize;
        // clamp r in fb::cursor_set
        fb::cursor_set(c, ur.max(0) as usize);
    }

    fn csi_sgr(&mut self) {
        if self.argc == 0 {
            fb::ansi_reset_colors();
            return;
        }
        for i in 0..self.argc {
            let a = self.args[i];
            match a {
                0 => fb::ansi_reset_colors(),
                30..=37 => fb::ansi_set_fg(basic_color((a - 30) as u8, false)),
                40..=47 => fb::ansi_set_bg(basic_color((a - 40) as u8, false)),
                90..=97 => fb::ansi_set_fg(basic_color((a - 90) as u8, true)),
                100..=107 => fb::ansi_set_bg(basic_color((a - 100) as u8, true)),
                _ => {}
            }
        }
    }
}

fn basic_color(idx: u8, bright: bool) -> [u8; 3] {
    let table = if !bright {
        [
            [0x00, 0x00, 0x00], // black
            [0x80, 0x00, 0x00], // red
            [0x00, 0x80, 0x00], // green
            [0x80, 0x80, 0x00], // yellow
            [0x00, 0x00, 0x80], // blue
            [0x80, 0x00, 0x80], // magenta
            [0x00, 0x80, 0x80], // cyan
            [0xC0, 0xC0, 0xC0], // white (light gray)
        ]
    } else {
        [
            [0x80, 0x80, 0x80], // bright black (gray)
            [0xFF, 0x00, 0x00], // bright red
            [0x00, 0xFF, 0x00], // bright green
            [0xFF, 0xFF, 0x00], // bright yellow
            [0x00, 0x80, 0xFF], // bright blue-ish
            [0xFF, 0x00, 0xFF], // bright magenta
            [0x00, 0xFF, 0xFF], // bright cyan
            [0xFF, 0xFF, 0xFF], // bright white
        ]
    };
    table[(idx as usize).min(7)]
}
