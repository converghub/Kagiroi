use crate::drivers::framebuffer;
use crate::drivers::keyboard::KeyEvent;
use crate::shell::pager::Pages;
use crate::util::sync::Mutex;
use heapless::{String as HString, Vec};

/// A text shown page by page in the terminal (`| less`). What was shown
/// stays in the terminal's lines, so going back moves the view through
/// them: b, PgUp and ↑ go back, g to the first line, Space, Enter, ↓ and
/// PgDn forward (showing more at the end), G and End to the end, q, Esc
/// and Ctrl+C quit. `/` types a search in the bar; n and N go to the next
/// and the one before, showing as much of the text as that takes. Its
/// matches are drawn as the output's search draws them (Ctrl+F).
pub(crate) struct PagerState {
    pages: Pages,
    /// The terminal's line the text starts on.
    from_line: u64,
    /// `/` was typed: the search being typed, and its composer.
    typing: Option<(Vec<char, 64>, crate::ui::ime::Composer)>,
    /// The search, the line of each of its matches and the one in view.
    query: Vec<char, 64>,
    matches: alloc::vec::Vec<usize>,
    now: Option<usize>,
    /// The rows of the lines shown, at the width they were counted for.
    rows: core::cell::RefCell<(usize, usize, alloc::vec::Vec<usize>)>,
}

impl PagerState {
    pub(crate) fn new(text: alloc::vec::Vec<char>) -> Self {
        Self {
            pages: Pages::new(text),
            from_line: 0,
            typing: None,
            query: Vec::new(),
            matches: alloc::vec::Vec::new(),
            now: None,
            rows: core::cell::RefCell::new((0, usize::MAX, alloc::vec::Vec::new())),
        }
    }

    /// Shows the first page; true when that was all of it.
    pub(crate) fn start(&mut self) -> bool {
        // The text console starts on an empty screen. A terminal of the
        // desktop goes on below the command line.
        if framebuffer::text_console_enabled() {
            framebuffer::clear_screen();
        }
        self.from_line = crate::ui::terminal::surface_open_line();
        self.show(page_rows())
    }

    /// True once the pager is done.
    pub(crate) fn on_key(&mut self, key: &KeyEvent) -> bool {
        if self.typing.is_some() {
            self.on_typing(key);
            return false;
        }
        let done = match key {
            KeyEvent::Char('q' | 'Q') | KeyEvent::Esc | KeyEvent::CtrlC | KeyEvent::CtrlD => true,
            KeyEvent::Char(' ') | KeyEvent::PageDown => self.forward(page_rows()),
            KeyEvent::Enter | KeyEvent::Down => self.forward(1),
            KeyEvent::Char('b') | KeyEvent::PageUp => self.back(page_rows()),
            KeyEvent::Up => self.back(1),
            KeyEvent::Char('g') | KeyEvent::Home => {
                let top = self.top_back();
                crate::ui::terminal::surface_scroll_history_to(top);
                false
            }
            KeyEvent::Char('G') | KeyEvent::End => {
                crate::ui::terminal::surface_scroll_history(i32::MIN, false);
                self.show(usize::MAX)
            }
            KeyEvent::Char('/') => {
                self.typing = Some((Vec::new(), crate::ui::ime::Composer::new()));
                false
            }
            KeyEvent::Char('n') => {
                self.step(true);
                false
            }
            KeyEvent::Char('N') => {
                self.step(false);
                false
            }
            _ => false,
        };
        if done {
            crate::ui::terminal::surface_find_clear();
        }
        done
    }

    /// A key while the search is typed in the bar: Enter searches, Esc
    /// gives it up.
    fn on_typing(&mut self, key: &KeyEvent) {
        enum Then {
            Type,
            Search,
            Cancel,
        }
        let then = {
            let Some((query, composer)) = self.typing.as_mut() else {
                return;
            };
            let shift = crate::drivers::keyboard::shift_is_held();
            let taken = crate::ui::text_target::feed(composer, key, shift, |text| {
                for ch in text {
                    let _ = query.push(*ch);
                }
            });
            if taken {
                return;
            }
            match key {
                KeyEvent::Enter => Then::Search,
                KeyEvent::Esc | KeyEvent::CtrlC => Then::Cancel,
                KeyEvent::Backspace => {
                    query.pop();
                    Then::Type
                }
                KeyEvent::Char(ch) if !ch.is_control() => {
                    let _ = query.push(*ch);
                    Then::Type
                }
                _ => Then::Type,
            }
        };
        match then {
            Then::Search => {
                let query = self
                    .typing
                    .take()
                    .map(|(query, _)| query)
                    .unwrap_or_default();
                if !query.is_empty() {
                    self.search(query);
                }
            }
            Then::Cancel => self.typing = None,
            Then::Type => {}
        }
    }

    /// Forward by `rows`: through what is shown while the view is back,
    /// then more of the text. True when nothing is left.
    fn forward(&mut self, rows: usize) -> bool {
        let (_, back) = crate::ui::terminal::surface_history_lines();
        if back > 0 {
            crate::ui::terminal::surface_scroll_history_to(back.saturating_sub(rows));
            return false;
        }
        self.show(rows)
    }

    /// Back by `rows`, no further than the text's first line at the top.
    fn back(&mut self, rows: usize) -> bool {
        let (_, back) = crate::ui::terminal::surface_history_lines();
        let to = back.saturating_add(rows).min(self.top_back().max(back));
        crate::ui::terminal::surface_scroll_history_to(to);
        false
    }

    /// How far back the view goes for the text's first line to be at the
    /// grid's top.
    fn top_back(&self) -> usize {
        crate::ui::terminal::surface_row_of_line(self.from_line)
            .map_or(0, crate::ui::terminal::surface_back_for_top)
    }

    /// Searches the text for `query`: the view goes to the first match from
    /// the line at the view's top on, or else to the first.
    fn search(&mut self, query: Vec<char, 64>) {
        self.matches = self.pages.matches(&query);
        self.query = query;
        self.now = None;
        crate::ui::terminal::surface_find_clear();
        if self.matches.is_empty() {
            return;
        }
        let top = self
            .in_view()
            .map_or(0, |(first, _)| first.saturating_sub(1));
        let at = self
            .matches
            .iter()
            .position(|line| *line >= top)
            .unwrap_or(0);
        self.go(at);
    }

    /// The next match (`forward`) or the one before, round the ends.
    fn step(&mut self, forward: bool) {
        if let Some(at) = crate::ui::terminal::found_step(self.now, self.matches.len(), forward) {
            self.go(at);
        }
    }

    /// Shows the text through match `at`'s line and goes there. The text's
    /// matches are the terminal's from its first line on, in order.
    fn go(&mut self, at: usize) {
        let Some(&line) = self.matches.get(at) else {
            return;
        };
        let shown = self.pages.through(line);
        write_drained(shown.iter().copied());
        let _ = crate::ui::terminal::surface_drain_and_render();
        crate::ui::terminal::surface_find(&self.query, Some(self.from_line));
        if crate::ui::terminal::surface_find_go(at) {
            self.now = Some(at);
        }
    }

    /// Shows `rows` more rows; true when nothing is left.
    fn show(&mut self, rows: usize) -> bool {
        let (cols, _) = screen_cells();
        let nerd = crate::ui::terminal::nerd_font_mode();
        let shown = self.pages.next(rows, cols, |ch| {
            crate::ui::terminal::char_display_width(ch, nerd)
        });
        write_drained(shown.iter().copied());
        let done = self.pages.done();
        if !done && framebuffer::text_console_enabled() {
            framebuffer::draw_status(" --More-- (Space:page, Enter:line, q:quit) ");
        }
        // What is written next is searched too.
        if !self.query.is_empty() && !done {
            let _ = crate::ui::terminal::surface_drain_and_render();
            crate::ui::terminal::surface_find(&self.query, Some(self.from_line));
        }
        done
    }

    /// The first and last line in view (from 1), of the lines shown.
    fn in_view(&self) -> Option<(usize, usize)> {
        let (cols, rows) = screen_cells();
        let mut cache = self.rows.borrow_mut();
        let at = self.pages.lines().0;
        if cache.0 != cols || cache.1 != at {
            let nerd = crate::ui::terminal::nerd_font_mode();
            *cache = (
                cols,
                at,
                self.pages
                    .shown_rows(cols, |ch| crate::ui::terminal::char_display_width(ch, nerd)),
            );
        }
        let start = crate::ui::terminal::surface_row_of_line(self.from_line)?;
        let (_, back) = crate::ui::terminal::surface_history_lines();
        let cursor = crate::ui::terminal::surface_cursor_row();
        let top = (cursor + 1).saturating_sub(rows).saturating_sub(back);
        crate::shell::pager::view_lines(&cache.2, top as isize - start as isize, rows)
    }

    /// What the bottom bar says while the pager waits for a key: where the
    /// view stands and which keys work, or the search being typed.
    pub(crate) fn said(&self) -> crate::ui::shell::ShellInputV1 {
        if let Some((query, composer)) = self.typing.as_ref() {
            return crate::ui::shell_feed::composing(composer)
                .with_line("ページを探す", query, composer.preedit())
                .with_hint("Enter 探す　Esc やめる");
        }
        let (_, all) = self.pages.lines();
        let (first, last) = self.in_view().unwrap_or((1, self.pages.lines().0.max(1)));
        let text: alloc::vec::Vec<char> = crate::shell::pager::position_words(first, last, all)
            .chars()
            .collect();
        let mut said = crate::ui::shell::ShellInputV1::EMPTY
            .with_said("ページ", &text)
            .with_hint("Space 次　b 前　g G 端　/ 探す　n N 次・前　q 閉じる");
        if !self.query.is_empty() {
            said = said.with_tally(&crate::ui::terminal::found_tally(
                self.now,
                self.matches.len(),
            ));
        }
        said
    }
}

/// Columns and rows of the screen commands print on.
fn screen_cells() -> (usize, usize) {
    if framebuffer::text_console_enabled() {
        let (cols, rows, _) = framebuffer::term_geometry();
        return (cols, rows);
    }
    crate::ui::terminal::surface_cells()
}

/// Rows of one page: one fewer than the screen has, so that the last line of
/// the page before stays in view.
fn page_rows() -> usize {
    screen_cells().1.saturating_sub(1).max(1)
}

/// Writes text to the terminal, drawing it as it goes: more than the
/// terminal's ring holds would be lost before the next draw.
pub(crate) fn write_drained(text: impl Iterator<Item = char>) {
    for (at, ch) in text.enumerate() {
        framebuffer::write_char(ch);
        if at % 1024 == 1023 {
            let _ = crate::ui::terminal::surface_drain_and_render();
        }
    }
}

static PAGER_PENDING: Mutex<Option<PagerState>> = Mutex::new(None);

/// route 値のパース（"0" または "1" のみ受理）
pub fn parse_route_value(tok: &[char]) -> Option<u8> {
    if tok.len() != 1 {
        return None;
    }
    match tok[0] {
        '0' => Some(0),
        '1' => Some(1),
        _ => None,
    }
}

/// 部分列一致（簡易）
pub fn contains_chars<const N: usize, const M: usize>(
    hay: &Vec<char, N>,
    needle: &Vec<char, M>,
) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > hay.len() {
        return false;
    }
    for i in 0..=hay.len() - needle.len() {
        let mut ok = true;
        for j in 0..needle.len() {
            if hay[i + j] != needle[j] {
                ok = false;
                break;
            }
        }
        if ok {
            return true;
        }
    }
    false
}

/// 簡易 pager: 非ブロッキングで実行するため、要求のみをキューする。
pub fn pager_view(text: &Vec<char, 1024>) {
    pager_view_text(text.iter().copied().collect());
}

/// `pager_view` for a text of any length.
pub(crate) fn pager_view_text(text: alloc::vec::Vec<char>) {
    let mut guard = PAGER_PENDING.lock();
    if guard.is_some() {
        return;
    }
    let line_count = text.iter().filter(|&&ch| ch == '\n').count()
        + usize::from(text.last().copied().is_some_and(|ch| ch != '\n'));
    crate::serial_println!(
        "[SHELL] pager queue chars={} lines={}",
        text.len(),
        line_count
    );
    *guard = Some(PagerState::new(text));
}

/// A text waits to be paged: the prompt comes once it was.
pub(crate) fn pager_pending() -> bool {
    PAGER_PENDING.lock().is_some()
}

pub(crate) fn take_pager_state() -> Option<PagerState> {
    PAGER_PENDING.lock().take()
}

/// reverse-i-search のステータス描画
pub fn draw_reverse_isearch_status(query: &Vec<char, 64>) {
    if framebuffer::text_console_enabled() {
        let mut status = alloc::string::String::from("(reverse-i-search)`");
        status.extend(query.iter());
        status.push_str("':");
        framebuffer::draw_status(&status);
    }
    crate::serial_println!("[SHELL] reverse_isearch query_len={}", query.len());
}

pub fn token_to_string<const N: usize>(tok: &[char]) -> Option<HString<N>> {
    let mut s = HString::new();
    for &ch in tok {
        if s.push(ch).is_err() {
            return None;
        }
    }
    Some(s)
}

pub fn token_parse_usize(tok: &[char]) -> Option<usize> {
    token_to_string::<64>(tok).and_then(|hs| hs.as_str().trim().parse::<usize>().ok())
}

pub fn join_tokens<const N: usize>(tokens: &[&[char]]) -> Option<HString<N>> {
    let mut out = HString::new();
    for (idx, tok) in tokens.iter().enumerate() {
        if idx > 0 && out.push(' ').is_err() {
            return None;
        }
        for &ch in *tok {
            if out.push(ch).is_err() {
                return None;
            }
        }
    }
    Some(out)
}

pub fn token_to_u32(tok: &[char]) -> Option<u32> {
    if tok.is_empty() {
        return None;
    }
    let mut value: u32 = 0;
    for &ch in tok {
        if !ch.is_ascii_digit() {
            return None;
        }
        value = value
            .checked_mul(10)?
            .checked_add((ch as u8 - b'0') as u32)?;
    }
    Some(value)
}

pub fn token_parse_u32(tok: &[char]) -> Option<u32> {
    if tok.len() > 2 && tok[0] == '0' && (tok[1] == 'x' || tok[1] == 'X') {
        let mut value: u32 = 0;
        for &ch in &tok[2..] {
            let digit = match ch {
                '0'..='9' => (ch as u32) - ('0' as u32),
                'a'..='f' => (ch as u32) - ('a' as u32) + 10,
                'A'..='F' => (ch as u32) - ('A' as u32) + 10,
                _ => return None,
            };
            value = value.checked_mul(16)?;
            value = value.checked_add(digit)?;
        }
        return Some(value);
    }
    token_to_u32(tok)
}
