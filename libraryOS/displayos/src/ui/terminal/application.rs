//! Cursor-addressed output belongs to the guest process in this terminal.
use super::{
    ansi::{Pen, Sgr},
    lines::{Cell, Lines},
    session,
};
use alloc::{format, vec, vec::Vec};
const BLANK: Cell = Cell::written(' ', false, Pen::PLAIN);
#[derive(Clone, Copy, PartialEq, Eq)]
enum Parse {
    Text,
    Escape,
    Csi,
    Osc,
    OscEscape,
    Charset,
}
pub(crate) struct Application {
    cols: usize,
    rows: usize,
    x: usize,
    y: usize,
    saved: (usize, usize),
    cells: Vec<Cell>,
    parser: Parse,
    params: Vec<u8>,
    utf8: Vec<u8>,
    ink: Sgr,
    previous: Option<Lines>,
    changed: bool,
    presented_text: bool,
    synchronized: bool,
    sync_since: Option<u64>,
}
impl Application {
    pub fn new(cols: usize, rows: usize) -> Self {
        let cols = cols.clamp(1, 320);
        let rows = rows.clamp(1, 150);
        Self {
            cols,
            rows,
            x: 0,
            y: 0,
            saved: (0, 0),
            cells: vec![BLANK; cols * rows],
            parser: Parse::Text,
            params: Vec::new(),
            utf8: Vec::new(),
            ink: Sgr::new(),
            previous: None,
            changed: false,
            presented_text: false,
            synchronized: false,
            sync_since: None,
        }
    }
    pub fn resize(&mut self, cols: usize, rows: usize) -> bool {
        let (cols, rows) = (cols.clamp(1, 320), rows.clamp(1, 150));
        if (cols, rows) == (self.cols, self.rows) {
            return false;
        }
        let mut cells = vec![BLANK; cols * rows];
        let w = cols.min(self.cols);
        for y in 0..rows.min(self.rows) {
            cells[y * cols..y * cols + w]
                .copy_from_slice(&self.cells[y * self.cols..y * self.cols + w]);
        }
        self.cells = cells;
        self.cols = cols;
        self.rows = rows;
        self.x = self.x.min(cols - 1);
        self.y = self.y.min(rows - 1);
        self.saved = (self.saved.0.min(cols - 1), self.saved.1.min(rows - 1));
        self.changed = true;
        true
    }
    fn down(&mut self) {
        if self.y + 1 < self.rows {
            self.y += 1;
        } else {
            self.cells.copy_within(self.cols.., 0);
            let last = self.cells.len() - self.cols;
            self.cells[last..].fill(BLANK);
            self.changed = true;
        }
    }
    fn put(&mut self, ch: char) {
        let width = super::char_display_width(ch, super::nerd_font_mode());
        if width == 0 {
            return;
        }
        if self.x + width > self.cols {
            self.x = 0;
            self.down();
        }
        let pos = self.y * self.cols + self.x;
        self.cells[pos] = Cell::written(ch, width > 1, self.ink.pen);
        if width > 1 && self.x + 1 < self.cols {
            self.cells[pos + 1] = BLANK;
        }
        self.x = (self.x + width).min(self.cols);
        self.changed = true;
    }
    fn printable(&mut self, b: u8) {
        if b.is_ascii() {
            self.utf8.clear();
            self.put(char::from(b));
            return;
        }
        self.utf8.push(b);
        match core::str::from_utf8(&self.utf8) {
            Ok(s) => {
                let ch = s.chars().next().unwrap_or('\u{fffd}');
                self.utf8.clear();
                self.put(ch);
            }
            Err(e) if e.error_len().is_some() || self.utf8.len() >= 4 => {
                self.utf8.clear();
                self.put('\u{fffd}');
            }
            _ => {}
        }
    }
    fn csi(&mut self, end: u8, reply: &mut Vec<u8>) {
        let text = core::str::from_utf8(&self.params).unwrap_or("");
        // Secondary DA has a different answer from primary DA. Other
        // prefixes, e.g. a kitty keyboard push/pop, are not cursor commands.
        if text.starts_with(['>', '<', '=']) {
            if end == b'c' && matches!(text, ">" | ">0") {
                reply.extend_from_slice(b"\x1b[>1;10;0c");
            }
            return;
        }
        let private = text.starts_with('?');
        let mut numbers = text
            .trim_start_matches('?')
            .split(';')
            .map(|v| v.parse::<usize>().unwrap_or(0));
        let first = numbers.next().unwrap_or(0);
        let n = first.max(1);
        let x = self.x.min(self.cols - 1);
        let pos = self.y * self.cols + x;
        match (private, end) {
            (false, b'H' | b'f') => {
                self.y = n.min(self.rows) - 1;
                self.x = numbers.next().unwrap_or(1).clamp(1, self.cols) - 1;
            }
            (false, b'G') => self.x = n.min(self.cols) - 1,
            (false, b'd') => self.y = n.min(self.rows) - 1,
            (false, b'A') => self.y = self.y.saturating_sub(n),
            (false, b'B') => self.y = self.y.saturating_add(n).min(self.rows - 1),
            (false, b'C') => self.x = x.saturating_add(n).min(self.cols - 1),
            (false, b'D') => self.x = x.saturating_sub(n),
            (false, b'E') => {
                self.x = 0;
                self.y = self.y.saturating_add(n).min(self.rows - 1);
            }
            (false, b'F') => {
                self.x = 0;
                self.y = self.y.saturating_sub(n);
            }
            (false, b'J') => {
                match first {
                    0 => self.cells[pos..].fill(BLANK),
                    1 => self.cells[..=pos].fill(BLANK),
                    2 | 3 => self.cells.fill(BLANK),
                    _ => {}
                }
                self.changed = true;
            }
            (false, b'K') => {
                let row = &mut self.cells[self.y * self.cols..(self.y + 1) * self.cols];
                match first {
                    0 => row[x..].fill(BLANK),
                    1 => row[..=x].fill(BLANK),
                    2 => row.fill(BLANK),
                    _ => {}
                }
                self.changed = true;
            }
            (false, b'X') => {
                let stop = pos + n.min(self.cols - x);
                self.cells[pos..stop].fill(BLANK);
                self.changed = true;
            }
            (false, b's') if text.is_empty() => self.saved = (x, self.y),
            (false, b'u') if text.is_empty() => (self.x, self.y) = self.saved,
            (false, b'n') if text == "5" => reply.extend_from_slice(b"\x1b[0n"),
            (_, b'n') if matches!(text, "6" | "?6") => {
                let prefix = if private { "?" } else { "" };
                reply
                    .extend_from_slice(format!("\x1b[{prefix}{};{}R", self.y + 1, x + 1).as_bytes())
            }
            (false, b'c') if matches!(text, "" | "0") => reply.extend_from_slice(b"\x1b[?1;2c"),
            (true, b'h' | b'l') if first == 2026 => {
                self.synchronized = end == b'h';
                if !self.synchronized {
                    self.sync_since = None;
                }
            }
            (true, b'p') if text == "?2026$" => {
                let state = if self.synchronized { 1 } else { 2 };
                reply.extend_from_slice(format!("\x1b[?2026;{state}$y").as_bytes());
            }
            // The input path sends legacy keys. Do not advertise support
            // for an enhanced keyboard mode that cannot be enabled here.
            _ => {}
        }
    }
    pub fn feed(&mut self, bytes: &[u8], reply: &mut Vec<u8>) {
        for &b in bytes {
            self.ink.take(b);
            match self.parser {
                Parse::Text => match b {
                    0x1b => self.parser = Parse::Escape,
                    b'\r' => self.x = 0,
                    b'\n' => self.down(),
                    8 => self.x = self.x.saturating_sub(1),
                    9 => self.x = ((self.x / 8 + 1) * 8).min(self.cols - 1),
                    0..=31 | 127 => {}
                    _ => self.printable(b),
                },
                Parse::Escape => {
                    self.parser = match b {
                        b'[' => {
                            self.params.clear();
                            Parse::Csi
                        }
                        b']' | b'P' | b'_' | b'^' => Parse::Osc,
                        b'(' | b')' => Parse::Charset,
                        b'7' => {
                            self.saved = (self.x.min(self.cols - 1), self.y);
                            Parse::Text
                        }
                        b'8' => {
                            (self.x, self.y) = self.saved;
                            Parse::Text
                        }
                        _ => Parse::Text,
                    };
                }
                Parse::Csi => {
                    if (0x40..=0x7e).contains(&b) {
                        self.csi(b, reply);
                        self.parser = Parse::Text;
                    } else if self.params.len() < 64 {
                        self.params.push(b);
                    }
                }
                Parse::Osc => match b {
                    7 => self.parser = Parse::Text,
                    0x1b => self.parser = Parse::OscEscape,
                    _ => {}
                },
                Parse::OscEscape => self.parser = if b == b'\\' { Parse::Text } else { Parse::Osc },
                Parse::Charset => self.parser = Parse::Text,
            }
        }
    }
    pub fn presented_text(&self) -> bool {
        self.presented_text
    }
    pub fn present(&mut self, slot: usize, now_ms: u64) {
        // Same upper bound as screen_surface. A lost end sequence must
        // never keep the terminal hidden. A repeated begin cannot extend it.
        if self.synchronized {
            let since = *self.sync_since.get_or_insert(now_ms);
            if now_ms.saturating_sub(since) < 150 {
                return;
            }
        }
        if !self.changed {
            return;
        }
        let mut lines = Lines::new();
        let last_text = self.cells.iter().rposition(|c| c.ch != ' ');
        let used = last_text.map_or(1, |i| i / self.cols + 1);
        for y in 0..used {
            if y > 0 {
                lines.newline();
            }
            let row = &self.cells[y * self.cols..(y + 1) * self.cols];
            let last = row.iter().rposition(|c| c.ch != ' ').map_or(0, |i| i + 1);
            let mut x = 0;
            while x < last {
                let cell = row[x];
                lines.put(cell);
                x += cell.width();
            }
        }
        if let Some(old) = session::replace_lines(slot, lines) {
            self.presented_text |= last_text.is_some();
            if self.previous.is_none() {
                self.previous = Some(old);
            }
        }
        self.changed = false;
    }
    pub fn restore(&mut self, slot: usize) {
        if let Some(lines) = self.previous.take() {
            let _ = session::replace_lines(slot, lines);
        }
    }
}
