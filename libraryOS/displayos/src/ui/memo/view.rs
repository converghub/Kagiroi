// The Memo window as pixels: where its parts lie and how they are drawn.
// Everything is set in the shell's own typeface and colors, at its text
// size. Pure: the same scene gives the same pixels, and only the parts that
// differ from the frame before are drawn again.

use super::wrap::{self, Row};
use crate::ui::text::vector::{self, VectorFace, VectorTextStyle};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use libos_common::display_scale::DisplayScale;

type Rgb = [u8; 3];

/// The body's text, in pixels from ascent to descent, at the normal size.
const BODY: i32 = 21;
/// From one row of the body to the next.
const LEADING: i32 = 33;
/// A column wider than this is hard to read; the margins take the rest.
const MEASURE: i32 = 720;
const MARGIN: i32 = 36;
const TOP: i32 = 26;
const BOTTOM: i32 = 14;
const STATUS: i32 = 42;
const FIND: i32 = 50;
const BANNER: i32 = 60;
const SHEET: i32 = 280;
const SHEET_HEAD: i32 = 54;
const SHEET_FOOT: i32 = 50;
const SHEET_ROW: i32 = 52;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
    pub fn holds(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
    fn middle(&self) -> i32 {
        self.y + self.h / 2
    }
    fn inset(&self, dx: i32, dy: i32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.w - 2 * dx, self.h - 2 * dy)
    }
}

/// The colors and the type the window is drawn with: the shell's theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub paper: Rgb,
    pub side: Rgb,
    pub ink: Rgb,
    pub soft: Rgb,
    pub faint: Rgb,
    pub line: Rgb,
    pub line_alpha: u8,
    pub accent: Rgb,
    pub caret: Rgb,
    pub ok: Rgb,
    pub attention: Rgb,
    pub face: VectorFace,
    /// The text size in percent, the display's scale included: the window
    /// is measured and drawn in device pixels.
    pub scale: i32,
}

/// The theme's text size on a display of this scale, in percent.
pub fn text_scale(font_scale: u8, display: DisplayScale) -> i32 {
    display.px(i32::from(font_scale))
}

impl Look {
    fn px(&self, at_normal: i32) -> i32 {
        (at_normal * self.scale + 50) / 100
    }
    fn style(&self, at_normal: i32, color: Rgb) -> VectorTextStyle {
        VectorTextStyle::new(self.px(at_normal).max(1) as u16, color).face(self.face)
    }
    /// Room a character of the body takes, in 1/64 pixels. A tab is four
    /// blanks wide.
    pub fn advance(&self, ch: char) -> i32 {
        let px = self.px(BODY) as u16;
        if ch == '\t' {
            vector::advance_q6(' ', self.face, px) * 4
        } else {
            vector::advance_q6(ch, self.face, px)
        }
    }
}

/// Where the window's parts lie in its client area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub whole: Rect,
    /// The area the text scrolls in, margins and all.
    pub page: Rect,
    /// The column the text is set in.
    pub column: Rect,
    pub leading: i32,
    /// Rows the column shows.
    pub rows: usize,
    pub status: Rect,
    /// Shows and hides the list of documents.
    pub toggle: Rect,
    pub sheet: Option<Rect>,
    pub find: Option<Rect>,
    pub banner: Option<Rect>,
}

pub fn geometry(w: i32, h: i32, look: &Look, sheet: bool, find: bool, banner: bool) -> Geometry {
    let px = |v| look.px(v);
    let status = Rect::new(0, (h - px(STATUS)).max(0), w, px(STATUS).min(h));
    let sheet_w = if sheet {
        px(SHEET).min(w * 45 / 100)
    } else {
        0
    };
    let left = sheet_w;
    let mut top = 0;
    let mut part = |shown: bool, tall: i32| {
        shown.then(|| {
            let r = Rect::new(left, top, w - left, px(tall));
            top += px(tall);
            r
        })
    };
    let find = part(find, FIND);
    let banner = part(banner, BANNER);
    let page = Rect::new(left, top, (w - left).max(0), (status.y - top).max(0));
    let col_w = (page.w - 2 * px(MARGIN)).clamp(1, px(MEASURE));
    let leading = px(LEADING).max(1);
    let col_h = (page.h - px(TOP) - px(BOTTOM)).max(leading);
    Geometry {
        whole: Rect::new(0, 0, w, h),
        page,
        column: Rect::new(
            page.x + (page.w - col_w) / 2,
            page.y + px(TOP),
            col_w,
            col_h,
        ),
        leading,
        rows: (col_h / leading).max(1) as usize,
        status,
        toggle: Rect::new(0, status.y, px(44), status.h),
        sheet: sheet.then(|| Rect::new(0, 0, sheet_w, status.y)),
        find,
        banner,
    }
}

/// Where a document stands, for the status row and the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    /// Nothing was typed into it yet.
    Empty,
    /// What is shown is on the disk as this version.
    Saved(u32),
    Unsaved,
    /// Not saved, but the text typed so far would be offered again.
    DraftKept,
    Saving,
    Opening,
    /// The last save did not work out, for this reason.
    NotSaved(&'static str),
}

/// One line of the list of documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetRow {
    pub title: String,
    pub detail: String,
    /// Text in it is not saved.
    pub unsaved: bool,
    pub trashed: bool,
    /// It is the one shown in the window.
    pub shown: bool,
}

pub struct Sheet<'a> {
    pub rows: &'a [SheetRow],
    pub selected: usize,
    pub first: usize,
    /// The keyboard is on the list.
    pub focused: bool,
    /// A name being typed for the chosen row.
    pub naming: Option<&'a str>,
}

/// Japanese being composed, and what it may become.
pub struct Compose<'a> {
    /// The part of the shown text that is not text yet.
    pub from: usize,
    pub to: usize,
    /// The part of that the keys act on.
    pub phrase: (usize, usize),
    pub candidates: &'a [String],
    pub selected: usize,
    /// Candidates before those in view, and how many there are in all.
    pub before: usize,
    pub total: usize,
}

pub struct Find<'a> {
    pub query: &'a str,
    pub at: Option<usize>,
    pub count: usize,
}

pub struct Banner<'a> {
    pub text: &'a str,
    pub yes: &'a str,
    pub no: &'a str,
}

#[derive(Default, Clone, Copy)]
pub struct TaskActions {
    pub pending: bool,
    pub done: Option<bool>,
}

/// Everything the window shows.
pub struct Scene<'a> {
    pub text: &'a [char],
    pub rows: &'a [Row],
    pub first: usize,
    pub caret: usize,
    /// The caret is drawn: the window has the keyboard and it is not
    /// blinked out.
    pub caret_shown: bool,
    pub selection: Option<(usize, usize)>,
    pub matches: &'a [usize],
    pub match_len: usize,
    pub compose: Option<Compose<'a>>,
    pub title: &'a str,
    pub state: State,
    pub line: usize,
    pub column: usize,
    pub chars: usize,
    /// Japanese input is on.
    pub kana: bool,
    /// A short answer to what was just done.
    pub said: Option<&'a str>,
    pub cpp: bool,
    pub cpp_input: Option<&'a str>,
    pub cpp_detail: Option<&'a str>,
    pub tasks: TaskActions,
    pub sheet: Option<Sheet<'a>>,
    pub find: Option<Find<'a>>,
    pub banner: Option<Banner<'a>>,
}

/// What lies at a place of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Nothing,
    /// The page: the place in it is the caller's to look up (`place_at`).
    Page,
    Toggle,
    Counts,
    RunCpp,
    CppInput,
    NextTask,
    ToggleTask,
    New,
    Row(usize),
    /// The two buttons at the foot of the list.
    First,
    Second,
    Yes,
    No,
    FindNext,
    FindClose,
}

fn input_button(g: &Geometry, look: &Look, scene: &Scene<'_>) -> Option<Rect> {
    let r = g.status;
    (scene.cpp_input.is_some() && r.h >= look.px(34) && r.w >= look.px(200)).then(|| {
        Rect::new(
            g.toggle.x + g.toggle.w + look.px(4),
            r.middle() - look.px(15),
            look.px(if r.w < look.px(475) { 56 } else { 144 }),
            look.px(30),
        )
    })
}

fn cpp_button(g: &Geometry, look: &Look, scene: &Scene<'_>) -> Option<Rect> {
    let r = g.status;
    (scene.cpp
        && scene.banner.is_none()
        && scene.said.is_none()
        && r.w >= look.px(390)
        && r.h >= look.px(34))
    .then(|| {
        Rect::new(
            g.toggle.x + g.toggle.w + look.px(4),
            r.middle() - look.px(15),
            look.px(106),
            look.px(30),
        )
    })
}

/// Both drawing and pointing use the same space. On a narrow window the
/// count keeps the whole row and the keyboard commands remain available.
fn task_buttons(r: Rect, look: &Look, scene: &Scene<'_>) -> [(Rect, Hit, &'static str); 2] {
    let mut buttons = [(Rect::default(), Hit::Nothing, ""); 2];
    if scene.banner.is_some() || scene.said.is_none() || r.h < look.px(34) || r.w < look.px(566) {
        return buttons;
    }
    let mut right = r.x + r.w - look.px(10);
    let mut take = |w| {
        right -= look.px(w);
        let b = Rect::new(right, r.middle() - look.px(15), look.px(w), look.px(30));
        right -= look.px(8);
        b
    };
    if let Some(done) = scene.tasks.done {
        buttons[0] = (
            take(88),
            Hit::ToggleTask,
            if done { "未完了に" } else { "完了に" },
        );
    }
    if scene.tasks.pending {
        buttons[1] = (take(108), Hit::NextTask, "次の未完了");
    }
    buttons
}

pub fn hit(g: &Geometry, look: &Look, scene: &Scene<'_>, x: i32, y: i32) -> Hit {
    if g.toggle.holds(x, y) {
        return Hit::Toggle;
    }
    if input_button(g, look, scene).is_some_and(|rect| rect.holds(x, y)) {
        return Hit::CppInput;
    }
    if g.status.holds(x, y) && scene.banner.is_none() {
        if cpp_button(g, look, scene).is_some_and(|rect| rect.holds(x, y)) {
            return Hit::RunCpp;
        }
        for (rect, action, _) in task_buttons(g.status, look, scene) {
            if rect.holds(x, y) {
                return action;
            }
        }
        return Hit::Counts;
    }
    if let (Some(r), Some(sheet)) = (g.sheet, &scene.sheet)
        && r.holds(x, y)
    {
        if new_button(r, look).holds(x, y) {
            return Hit::New;
        }
        let [first, second] = foot_buttons(r, look);
        if first.holds(x, y) {
            return Hit::First;
        }
        if second.holds(x, y) {
            return Hit::Second;
        }
        let shown = sheet_rows_fitting(r, look);
        for slot in 0..shown.min(sheet.rows.len().saturating_sub(sheet.first)) {
            if sheet_row(r, look, slot).holds(x, y) {
                return Hit::Row(sheet.first + slot);
            }
        }
        return Hit::Nothing;
    }
    if let Some(r) = g.banner
        && r.holds(x, y)
    {
        let [yes, no] = banner_buttons(r, look, scene.banner.as_ref());
        return if yes.holds(x, y) {
            Hit::Yes
        } else if no.holds(x, y) {
            Hit::No
        } else {
            Hit::Nothing
        };
    }
    if let Some(r) = g.find
        && r.holds(x, y)
    {
        let close = Rect::new(r.x + r.w - r.h, r.y, r.h, r.h);
        return if close.holds(x, y) {
            Hit::FindClose
        } else {
            Hit::FindNext
        };
    }
    if g.page.holds(x, y) {
        Hit::Page
    } else {
        Hit::Nothing
    }
}

/// The place in the text a press at `(x, y)` means. Above and below the
/// column it is the first and last row in view.
pub fn place_at(g: &Geometry, look: &Look, scene: &Scene<'_>, x: i32, y: i32) -> usize {
    let slot = (y - g.column.y).div_euclid(g.leading);
    let row = (scene.first as i32 + slot).clamp(0, scene.rows.len() as i32 - 1) as usize;
    wrap::at_x(
        scene.text,
        scene.rows[row],
        (x - g.column.x).max(0) * 64,
        |ch| look.advance(ch),
    )
}

pub fn sheet_rows_fitting(sheet: Rect, look: &Look) -> usize {
    let room = sheet.h - look.px(SHEET_HEAD) - look.px(SHEET_FOOT);
    (room / look.px(SHEET_ROW).max(1)).max(1) as usize
}

fn sheet_row(sheet: Rect, look: &Look, slot: usize) -> Rect {
    let tall = look.px(SHEET_ROW);
    Rect::new(
        sheet.x + look.px(8),
        sheet.y + look.px(SHEET_HEAD) + slot as i32 * tall,
        sheet.w - look.px(16),
        tall - 2,
    )
}

fn new_button(sheet: Rect, look: &Look) -> Rect {
    let w = look.px(64);
    Rect::new(
        sheet.x + sheet.w - w - look.px(12),
        sheet.y + look.px(12),
        w,
        look.px(30),
    )
}

fn foot_buttons(sheet: Rect, look: &Look) -> [Rect; 2] {
    let w = (sheet.w - look.px(32)) / 2;
    let y = sheet.y + sheet.h - look.px(SHEET_FOOT) + look.px(10);
    [
        Rect::new(sheet.x + look.px(12), y, w, look.px(30)),
        Rect::new(sheet.x + look.px(20) + w, y, w, look.px(30)),
    ]
}

/// What the buttons at the foot of the list say: for a note in the trash,
/// and for one that is not.
const fn foot_labels(trashed: bool) -> (&'static str, &'static str) {
    if trashed {
        ("元に戻す", "完全に消す")
    } else {
        ("名前変更", "削除")
    }
}

const LIST_TITLE: &str = "ノート";
const NEW_LABEL: &str = "新規";
const NAMING_HINT: &str = "Enter 決定    Esc やめる";
const FIND_LABEL: &str = "検索";
const FIND_HINT: &str = "Enter 次へ    Esc 閉じる";

/// The width a banner's text has beside its buttons.
pub fn banner_room(r: Rect, look: &Look, banner: &Banner<'_>) -> i32 {
    banner_buttons(r, look, Some(banner))[0].x - r.x - look.px(36)
}

/// The width a banner's text takes.
pub fn banner_text_width(look: &Look, text: &str) -> i32 {
    vector::measure(text, look.style(BANNER_TEXT, look.ink))
}

const BANNER_TEXT: i32 = 17;

fn banner_buttons(r: Rect, look: &Look, banner: Option<&Banner<'_>>) -> [Rect; 2] {
    let wide = |text: &str| vector::measure(text, look.style(16, look.ink)) + look.px(28);
    let (yes, no) = banner.map_or(("", ""), |banner| (banner.yes, banner.no));
    let (yes_w, no_w) = (wide(yes), wide(no));
    let y = r.y + (r.h - look.px(32)) / 2;
    let no_r = Rect::new(r.x + r.w - look.px(16) - no_w, y, no_w, look.px(32));
    let yes_r = Rect::new(no_r.x - look.px(8) - yes_w, y, yes_w, look.px(32));
    [yes_r, no_r]
}

// ---- drawing ---------------------------------------------------------------

struct Surface<'a> {
    buf: &'a mut [u32],
    w: i32,
    h: i32,
}

const fn pack(c: Rgb) -> u32 {
    0xFF00_0000 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32
}

fn mix(a: Rgb, b: Rgb, share: u32) -> Rgb {
    core::array::from_fn(|i| {
        ((u32::from(a[i]) * (255 - share) + u32::from(b[i]) * share + 127) / 255) as u8
    })
}

// An unchanged pixel needs no compositor work. Keep the current frame
// cadence and render all glyphs. Only narrow each damage rectangle, using
// exact pixel comparison and a bounded optional scratch allocation.
struct Damage {
    rect: Rect,
    before: Vec<u32>,
}

impl Damage {
    fn capture(surface: &Surface<'_>, rect: Rect) -> Self {
        let mut before = Vec::new();
        let pixels = i64::from(rect.w) * i64::from(rect.h);
        if rect.x >= 0
            && rect.y >= 0
            && rect.w > 0
            && rect.h > 0
            && rect.x <= surface.w - rect.w
            && rect.y <= surface.h - rect.h
            && pixels <= 65536
            && before.try_reserve_exact(pixels as usize).is_ok()
        {
            for row in rect.y..rect.y + rect.h {
                let off = (row * surface.w + rect.x) as usize;
                before.extend_from_slice(&surface.buf[off..off + rect.w as usize]);
            }
        }
        Self { rect, before }
    }

    fn finish(self, surface: &Surface<'_>, out: &mut Vec<Rect>) {
        let r = self.rect;
        if self.before.is_empty() {
            out.push(r);
            return;
        }
        let (mut x0, mut y0, mut x1, mut y1) = (r.w, r.h, 0, 0);
        for (y, line) in self.before.chunks_exact(r.w as usize).enumerate() {
            let y = y as i32;
            let off = ((r.y + y) * surface.w + r.x) as usize;
            let row = &surface.buf[off..off + line.len()];
            if crate::scanline::pixels(row, line) {
                continue;
            }
            y0 = y0.min(y);
            y1 = y + 1;
            let pairs = line.iter().zip(row);
            if let Some(x) = pairs.clone().take(x0 as usize).position(|(a, b)| a != b) {
                x0 = x as i32;
            }
            if let Some(x) = pairs
                .rev()
                .take((r.w - x1) as usize)
                .position(|(a, b)| a != b)
            {
                x1 = r.w - x as i32;
            }
        }
        if y1 > y0 {
            out.push(Rect::new(r.x + x0, r.y + y0, x1 - x0, y1 - y0));
        }
    }
}

impl Surface<'_> {
    fn fill(&mut self, r: Rect, color: Rgb) {
        let (x0, x1) = (r.x.clamp(0, self.w), (r.x + r.w).clamp(0, self.w));
        for y in r.y.max(0)..(r.y + r.h).min(self.h) {
            let row = (y * self.w) as usize;
            if x0 < x1
                && let Some(row) = self.buf.get_mut(row + x0 as usize..row + x1 as usize)
            {
                row.fill(pack(color));
            }
        }
    }

    /// A filled rectangle with round corners, smooth at the corners.
    fn round(&mut self, r: Rect, radius: i32, color: Rgb) {
        let radius = radius.min(r.w / 2).min(r.h / 2).max(0) as f32;
        let far = |at: i32, from: i32, size: i32| {
            let at = at as f32 + 0.5;
            let low = from as f32 + radius - at;
            let high = at - ((from + size) as f32 - radius);
            low.max(high).max(0.0)
        };
        for y in r.y.max(0)..(r.y + r.h).min(self.h) {
            let dy = far(y, r.y, r.h);
            for x in r.x.max(0)..(r.x + r.w).min(self.w) {
                let dx = if dy == 0.0 { 0.0 } else { far(x, r.x, r.w) };
                let cover = if dx == 0.0 {
                    255
                } else {
                    let far = libm::sqrtf(dx * dx + dy * dy);
                    ((radius + 0.5 - far).clamp(0.0, 1.0) * 255.0) as u32
                };
                if cover > 0
                    && let Some(px) = self.buf.get_mut((y * self.w + x) as usize)
                {
                    let under = [(*px >> 16) as u8, (*px >> 8) as u8, *px as u8];
                    *px = pack(mix(under, color, cover));
                }
            }
        }
    }

    /// One line of text whose capitals are centered on `middle`.
    fn text(&mut self, x: i32, middle: i32, style: VectorTextStyle, text: &str, w: i32) -> i32 {
        let top = middle - vector::cap_middle(style.face, style.px);
        vector::draw_text(
            self.buf,
            self.w as usize,
            self.h as usize,
            x,
            top,
            style,
            text,
            w,
        )
    }

    /// `text`, or as much of it as fits before an ellipsis.
    fn text_fit(&mut self, x: i32, middle: i32, style: VectorTextStyle, text: &str, w: i32) -> i32 {
        if vector::measure(text, style) <= w {
            return self.text(x, middle, style, text, w);
        }
        let mut cut = String::new();
        for ch in text.chars() {
            cut.push(ch);
            if vector::measure(&format!("{cut}…"), style) > w {
                cut.pop();
                break;
            }
        }
        self.text(x, middle, style, &format!("{cut}…"), w)
    }
}

/// A running sum of what a part of the window shows.
struct Sum(u64);

impl Sum {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
    fn add(&mut self, v: u64) -> &mut Self {
        self.0 = (self.0 ^ v)
            .wrapping_mul(0x0000_0100_0000_01b3)
            .rotate_left(5);
        self
    }
    fn text(&mut self, s: &str) -> &mut Self {
        for byte in s.bytes() {
            self.add(u64::from(byte));
        }
        self.add(0x1ff)
    }
}

/// What was drawn last, part by part.
#[derive(Clone, Default)]
pub struct Drawn {
    size: Option<(i32, i32, Look, Geometry)>,
    rows: Vec<u64>,
    status: u64,
    sheet: u64,
    find: u64,
    banner: u64,
    bar: u64,
    popup: bool,
}

impl Drawn {
    /// Nothing of the surface can be relied on.
    pub fn forget(&mut self) {
        *self = Self::default();
    }
}

/// Draws what differs from `drawn` into `buf` (`w` x `h` pixels) and returns
/// the parts that changed.
pub fn draw(
    buf: &mut [u32],
    w: i32,
    h: i32,
    look: &Look,
    g: &Geometry,
    scene: &Scene<'_>,
    drawn: &mut Drawn,
) -> Vec<Rect> {
    let mut changed = Vec::new();
    if w <= 0 || h <= 0 || buf.len() < (w * h) as usize {
        return changed;
    }
    let mut s = Surface { buf, w, h };
    let popup = scene
        .compose
        .as_ref()
        .is_some_and(|compose| !compose.candidates.is_empty());
    let whole = drawn.size != Some((w, h, *look, *g));
    if whole {
        drawn.forget();
        drawn.size = Some((w, h, *look, *g));
        s.fill(g.whole, look.paper);
        changed.push(g.whole);
    }
    // A list of candidates lies over the rows: without it, or with another
    // one, they are all drawn again.
    if popup || drawn.popup {
        drawn.rows.clear();
    }
    drawn.popup = popup;
    draw_rows(&mut s, look, g, scene, drawn, &mut changed);
    if let Some(compose) = &scene.compose
        && popup
    {
        draw_candidates(&mut s, look, g, scene, compose);
        changed.push(g.page);
    }
    draw_bar(&mut s, look, g, scene, drawn, &mut changed);
    draw_status(&mut s, look, g, scene, drawn, &mut changed);
    if let (Some(r), Some(sheet)) = (g.sheet, &scene.sheet) {
        draw_sheet(&mut s, look, r, sheet, drawn, &mut changed);
    }
    if let (Some(r), Some(find)) = (g.find, &scene.find) {
        draw_find(&mut s, look, r, find, drawn, &mut changed);
    }
    if let (Some(r), Some(banner)) = (g.banner, &scene.banner) {
        draw_banner(&mut s, look, r, banner, drawn, &mut changed);
    }
    changed
}

fn row_x(look: &Look, g: &Geometry, scene: &Scene<'_>, row: Row, at: usize) -> i32 {
    g.column.x + wrap::x_of(scene.text, row, at, |ch| look.advance(ch)) / 64
}

fn draw_rows(
    s: &mut Surface<'_>,
    look: &Look,
    g: &Geometry,
    scene: &Scene<'_>,
    drawn: &mut Drawn,
    changed: &mut Vec<Rect>,
) {
    let fresh = drawn.rows.len() != g.rows;
    drawn.rows.resize(g.rows, 0);
    let caret_row = wrap::row_of(scene.rows, scene.caret);
    let accent_wash = mix(look.paper, look.accent, 64);
    let match_wash = mix(look.paper, look.attention, 70);
    for slot in 0..g.rows {
        let at = scene.first + slot;
        let row = scene.rows.get(at).copied();
        let has_caret = scene.caret_shown && row.is_some() && at == caret_row;
        let mut sum = Sum::new();
        let spans = row.map(|row| {
            let part = |from: usize, to: usize| (from.max(row.from), to.min(row.to));
            for ch in &scene.text[row.from..row.to] {
                sum.add(u64::from(u32::from(*ch)));
            }
            let sel = scene.selection.and_then(|(from, to)| {
                let span = part(from, to);
                let past = to > row.to && from <= row.to && row.ends;
                (span.0 < span.1 || past).then_some((span.0, span.1.max(span.0), past))
            });
            if let Some((from, to, past)) = sel {
                sum.add(1).add((from - row.from) as u64);
                sum.add((to - row.from) as u64).add(u64::from(past));
            }
            // What is composed is underlined, and the phrase the keys act
            // on more strongly.
            let under = scene.compose.as_ref().map(|compose| {
                [
                    part(compose.from, compose.to),
                    part(compose.phrase.0, compose.phrase.1),
                ]
            });
            for (from, to) in under.iter().flatten().filter(|span| span.0 < span.1) {
                sum.add(2).add((from - row.from) as u64);
                sum.add((to - row.from) as u64);
            }
            let first = scene
                .matches
                .partition_point(|at| at + scene.match_len <= row.from);
            let hits: Vec<(usize, usize)> = scene.matches[first..]
                .iter()
                .take_while(|at| **at < row.to)
                .map(|at| part(*at, at + scene.match_len))
                .collect();
            for (from, to) in &hits {
                sum.add(3).add((from - row.from) as u64);
                sum.add((to - row.from) as u64);
            }
            (row, sel, under, hits)
        });
        if has_caret && let Some(row) = row {
            sum.add(4).add((scene.caret - row.from) as u64);
        }
        sum.add(u64::from(row.is_some()));
        let sum = sum.0;
        if !fresh && drawn.rows[slot] == sum {
            continue;
        }
        drawn.rows[slot] = sum;
        let r = Rect::new(
            g.page.x,
            g.column.y + slot as i32 * g.leading,
            g.page.w,
            g.leading,
        );
        // The bar at the page's edge is drawn on its own.
        let r = Rect::new(r.x, r.y, r.w - look.px(12), r.h);
        let damage = Damage::capture(s, r);
        s.fill(r, look.paper);
        let Some((row, sel, under, hits)) = spans else {
            damage.finish(s, changed);
            continue;
        };
        let x = |at: usize| row_x(look, g, scene, row, at);
        let band = |from: i32, to: i32| Rect::new(from, r.y + 2, to - from, r.h - 4);
        for (from, to) in hits {
            s.round(band(x(from) - 1, x(to) + 1), 3, match_wash);
        }
        if let Some((from, to, past)) = sel {
            let end = x(to) + if past { look.px(6) } else { 0 };
            s.fill(Rect::new(x(from), r.y, end - x(from), r.h), accent_wash);
        }
        let style = look.style(BODY, look.ink);
        // Text between tabs: a tab has room but no glyph.
        let mut from = row.from;
        while from < row.to {
            let to = scene.text[from..row.to]
                .iter()
                .position(|ch| *ch == '\t')
                .map_or(row.to, |n| from + n);
            let run: String = scene.text[from..to].iter().collect();
            s.text(x(from), r.middle(), style, &run, r.x + r.w - x(from));
            from = to + 1;
        }
        for (n, (from, to)) in under.into_iter().flatten().enumerate() {
            if from < to {
                let (color, tall) = [(look.soft, 1), (look.accent, 2)][n];
                s.fill(
                    Rect::new(x(from), r.y + r.h - 4, x(to) - x(from), tall),
                    color,
                );
            }
        }
        if has_caret {
            s.fill(
                Rect::new(x(scene.caret), r.y + look.px(4), 2, r.h - look.px(8)),
                look.caret,
            );
        }
        damage.finish(s, changed);
    }
}

/// How wide and how high the list of candidates is.
fn candidates_size(look: &Look, compose: &Compose<'_>) -> (i32, i32) {
    let style = look.style(20, look.ink);
    let widest = compose
        .candidates
        .iter()
        .map(|item| vector::measure(item, style))
        .max()
        .unwrap_or(0);
    (
        widest + look.px(64),
        look.px(32) * compose.candidates.len() as i32 + look.px(34),
    )
}

/// The same list as an image of its own, for a text that is not the Memo's:
/// its size and its premultiplied pixels, clear beside the round corners.
pub fn candidates_image(look: &Look, compose: &Compose<'_>) -> (i32, i32, Vec<u32>) {
    let (wide, h) = candidates_size(look, compose);
    let (w, h) = (wide + 2, h + 2);
    let ground = || alloc::vec![pack([0; 3]); (w * h) as usize];
    let (mut buf, mut cover) = (ground(), ground());
    draw_list(
        &mut Surface {
            buf: &mut buf,
            w,
            h,
        },
        look,
        Rect::new(1, 1, w - 2, h - 2),
        compose,
    );
    let mut whole = Surface {
        buf: &mut cover,
        w,
        h,
    };
    whole.round(Rect::new(0, 0, w, h), 7, [255; 3]);
    for (px, cover) in buf.iter_mut().zip(cover) {
        *px = *px & 0x00FF_FFFF | cover << 24;
    }
    (w, h, buf)
}

fn draw_candidates(
    s: &mut Surface<'_>,
    look: &Look,
    g: &Geometry,
    scene: &Scene<'_>,
    compose: &Compose<'_>,
) {
    let (wide, h) = candidates_size(look, compose);
    let at = wrap::row_of(scene.rows, compose.from);
    let slot = at.saturating_sub(scene.first) as i32;
    let row = scene.rows[at.min(scene.rows.len() - 1)];
    let below = g.column.y + (slot + 1) * g.leading + 2;
    let y = if below + h > g.page.y + g.page.h {
        (below - g.leading - 4 - h).max(g.page.y)
    } else {
        below
    };
    let x = row_x(look, g, scene, row, compose.from)
        .min(g.page.x + g.page.w - wide - look.px(16))
        .max(g.page.x);
    draw_list(s, look, Rect::new(x - look.px(8), y, wide, h), compose);
}

fn draw_list(s: &mut Surface<'_>, look: &Look, r: Rect, compose: &Compose<'_>) {
    let style = look.style(20, look.ink);
    let tall = look.px(32);
    s.round(
        Rect::new(r.x - 1, r.y - 1, r.w + 2, r.h + 2),
        7,
        mix(look.side, look.line, 70),
    );
    s.round(r, 6, look.side);
    for (n, item) in compose.candidates.iter().enumerate() {
        let line = Rect::new(r.x + 4, r.y + 4 + n as i32 * tall, r.w - 8, tall);
        if n == compose.selected {
            s.round(line, 5, mix(look.side, look.accent, 80));
        }
        s.text(
            line.x + look.px(10),
            line.middle(),
            look.style(15, look.faint),
            &format!("{}", n + 1),
            look.px(20),
        );
        s.text(line.x + look.px(32), line.middle(), style, item, line.w);
    }
    s.text(
        r.x + look.px(14),
        r.y + r.h - look.px(16),
        look.style(15, look.faint),
        &format!(
            "{} / {}",
            compose.before + compose.selected + 1,
            compose.total
        ),
        r.w,
    );
}

/// How much of the text is in view, at the page's edge.
fn draw_bar(
    s: &mut Surface<'_>,
    look: &Look,
    g: &Geometry,
    scene: &Scene<'_>,
    drawn: &mut Drawn,
    changed: &mut Vec<Rect>,
) {
    let track = Rect::new(
        g.page.x + g.page.w - look.px(12),
        g.page.y,
        look.px(12),
        g.page.h,
    );
    let total = (scene.rows.len().max(g.rows)) as i32;
    let shown = track.h - 8;
    let tall = (shown * g.rows as i32 / total.max(1))
        .max(look.px(24))
        .min(shown);
    let reach = (scene.rows.len() as i32 - g.rows as i32).max(1);
    let y = track.y + 4 + (shown - tall) * (scene.first as i32).min(reach) / reach;
    let scrolls = scene.rows.len() > g.rows;
    let sum = Sum::new()
        .add(u64::from(scrolls))
        .add(y as u64)
        .add(tall as u64)
        .0;
    if drawn.bar == sum {
        return;
    }
    drawn.bar = sum;
    s.fill(track, look.paper);
    if scrolls {
        s.round(
            Rect::new(track.x + track.w - 8, y, 4, tall),
            2,
            mix(look.paper, look.line, 60),
        );
    }
    changed.push(track);
}

fn hairline(s: &mut Surface<'_>, look: &Look, r: Rect, ground: Rgb) {
    s.fill(
        r,
        mix(ground, look.line, u32::from(look.line_alpha.max(24))),
    );
}

/// Where a document stands, in the words of the status row.
pub fn state_words(state: State) -> String {
    match state {
        State::Empty => String::from("新規"),
        State::Saved(version) => format!("保存済み v{version}"),
        State::Unsaved => String::from("未保存"),
        State::DraftKept => String::from("未保存（下書きあり）"),
        State::Saving => String::from("保存中"),
        State::Opening => String::from("読み込み中"),
        State::NotSaved(why) => format!("保存できません: {why}"),
    }
}

fn draw_status(
    s: &mut Surface<'_>,
    look: &Look,
    g: &Geometry,
    scene: &Scene<'_>,
    drawn: &mut Drawn,
    changed: &mut Vec<Rect>,
) {
    let words = state_words(scene.state);
    let place = format!(
        "{}{} 行  {} 列    {} 文字  集計",
        if scene.kana { "あ    " } else { "" },
        scene.line,
        scene.column,
        scene.chars
    );
    let sum = Sum::new()
        .text(scene.title)
        .text(&words)
        .text(&place)
        .text(scene.said.unwrap_or(""))
        .add(u64::from(scene.cpp))
        .text(scene.cpp_input.unwrap_or(""))
        .text(scene.cpp_detail.unwrap_or(""))
        .add(u64::from(scene.tasks.pending))
        .add(scene.tasks.done.map_or(0, |done| 1 + u64::from(done)))
        .add(u64::from(scene.sheet.is_some()))
        .0;
    if drawn.status == sum {
        return;
    }
    drawn.status = sum;
    let r = g.status;
    let damage = Damage::capture(s, r);
    s.fill(r, look.side);
    hairline(s, look, Rect::new(r.x, r.y, r.w, 1), look.side);
    // Three lines: the list.
    let ink = if scene.sheet.is_some() {
        look.accent
    } else {
        look.soft
    };
    for n in -1..=1 {
        s.fill(
            Rect::new(
                g.toggle.x + look.px(15),
                r.middle() + n * look.px(5),
                look.px(15),
                2,
            ),
            ink,
        );
    }
    let mut left = g.toggle.x + g.toggle.w + look.px(4);
    if let Some(text) = scene.cpp_input {
        if let Some(rect) = input_button(g, look, scene) {
            button(
                s,
                look,
                rect,
                if rect.w < look.px(144) {
                    "Tab"
                } else {
                    "入力切替 (Tab)"
                },
                false,
                look.side,
            );
            left = rect.x + rect.w + look.px(12);
        }
        let mut right = r.x + r.w - look.px(12);
        if let Some(detail) = scene.cpp_detail {
            let style = look.style(15, look.soft);
            let available = right - left;
            let short = detail.split(' ').next().unwrap_or("");
            let detail = if available < look.px(376) {
                short
            } else {
                detail
            };
            let w = vector::measure(detail, style);
            if w < available {
                s.text_fit(right - w, r.middle(), style, detail, w);
                right -= w + look.px(10);
            }
        }
        s.text_fit(
            left,
            r.middle(),
            look.style(16, look.ink),
            text,
            (right - left).max(0),
        );
        damage.finish(s, changed);
        return;
    }
    if let Some(rect) = cpp_button(g, look, scene) {
        button(s, look, rect, "C++ 実行", false, look.side);
        left = rect.x + rect.w + look.px(12);
    }
    if let Some(text) = scene.said {
        let mut right = r.x + r.w;
        for (rect, action, label) in task_buttons(r, look, scene) {
            if action != Hit::Nothing {
                button(s, look, rect, label, action == Hit::ToggleTask, look.side);
                right = right.min(rect.x);
            }
        }
        s.text_fit(
            left,
            r.middle(),
            look.style(16, look.ink),
            text,
            (right - left - look.px(12)).max(0),
        );
        damage.finish(s, changed);
        return;
    }
    let place_style = look.style(16, look.soft);
    let place_w = vector::measure(&place, place_style);
    let right = (r.x + r.w - look.px(18) - place_w).max(left);
    let width = (r.x + r.w - right - look.px(10)).max(0);
    s.text_fit(right, r.middle(), place_style, &place, width);
    let room = (right - left - look.px(24)).max(0);
    let title_w = s.text_fit(
        left,
        r.middle(),
        look.style(17, look.ink).semibold(),
        scene.title,
        room * 45 / 100,
    );
    let color = match scene.state {
        State::Saved(_) => look.ok,
        State::Unsaved | State::DraftKept | State::NotSaved(_) => look.attention,
        _ => look.soft,
    };
    let at = left + title_w + look.px(16);
    s.round(
        Rect::new(at, r.middle() - look.px(4), look.px(8), look.px(8)),
        look.px(4),
        color,
    );
    let at = at + look.px(15);
    s.text_fit(
        at,
        r.middle(),
        look.style(16, look.soft),
        &words,
        (left + room - at).max(0),
    );
    damage.finish(s, changed);
}

fn button(s: &mut Surface<'_>, look: &Look, r: Rect, label: &str, strong: bool, ground: Rgb) {
    let (fill, ink) = if strong {
        (mix(ground, look.accent, 76), look.ink)
    } else {
        (mix(ground, look.line, 22), look.soft)
    };
    s.round(r, look.px(6), fill);
    let style = look.style(16, ink);
    let w = vector::measure(label, style);
    s.text(r.x + (r.w - w) / 2, r.middle(), style, label, r.w);
}

fn draw_sheet(
    s: &mut Surface<'_>,
    look: &Look,
    r: Rect,
    sheet: &Sheet<'_>,
    drawn: &mut Drawn,
    changed: &mut Vec<Rect>,
) {
    let mut sum = Sum::new();
    sum.add(sheet.selected as u64)
        .add(sheet.first as u64)
        .add(u64::from(sheet.focused))
        .text(sheet.naming.unwrap_or("\0"));
    for row in sheet.rows {
        sum.text(&row.title)
            .text(&row.detail)
            .add(u64::from(row.unsaved) | u64::from(row.trashed) << 1 | u64::from(row.shown) << 2);
    }
    if drawn.sheet == sum.0 {
        return;
    }
    drawn.sheet = sum.0;
    s.fill(r, look.side);
    hairline(s, look, Rect::new(r.x + r.w - 1, r.y, 1, r.h), look.side);
    s.text(
        r.x + look.px(18),
        r.y + look.px(27),
        look.style(20, look.ink).semibold(),
        LIST_TITLE,
        r.w,
    );
    button(s, look, new_button(r, look), NEW_LABEL, false, look.side);
    let fitting = sheet_rows_fitting(r, look);
    for (slot, (n, row)) in sheet
        .rows
        .iter()
        .enumerate()
        .skip(sheet.first)
        .take(fitting)
        .enumerate()
    {
        let line = sheet_row(r, look, slot);
        let selected = n == sheet.selected;
        if selected {
            let share = if sheet.focused { 70 } else { 26 };
            let wash = if sheet.focused {
                look.accent
            } else {
                look.line
            };
            s.round(line, look.px(6), mix(look.side, wash, share));
        }
        let ink = if row.trashed { look.faint } else { look.ink };
        let room = line.w - look.px(24);
        let title_y = line.y + line.h / 2 - look.px(9);
        match sheet.naming.filter(|_| selected) {
            Some(name) => {
                let x = line.x + look.px(12);
                let w = s.text(x, title_y, look.style(18, look.ink), name, room);
                s.fill(
                    Rect::new(x + w + 1, title_y - look.px(9), 2, look.px(18)),
                    look.caret,
                );
            }
            None => {
                let style = look.style(18, ink);
                let style = if row.shown { style.semibold() } else { style };
                s.text_fit(line.x + look.px(12), title_y, style, &row.title, room);
            }
        }
        let detail = match sheet.naming.filter(|_| selected) {
            Some(_) => NAMING_HINT,
            None => row.detail.as_str(),
        };
        let mut x = line.x + look.px(12);
        if row.unsaved {
            s.round(
                Rect::new(x, line.y + line.h / 2 + look.px(8), look.px(7), look.px(7)),
                look.px(4),
                look.attention,
            );
            x += look.px(12);
        }
        s.text_fit(
            x,
            line.y + line.h / 2 + look.px(12),
            look.style(15, look.faint),
            detail,
            line.x + line.w - x - look.px(8),
        );
    }
    let trashed = sheet.rows.get(sheet.selected).map(|row| row.trashed);
    let [first, second] = foot_buttons(r, look);
    if let Some(trashed) = trashed {
        let (one, two) = foot_labels(trashed);
        button(s, look, first, one, false, look.side);
        button(s, look, second, two, false, look.side);
    }
    changed.push(r);
}

fn draw_find(
    s: &mut Surface<'_>,
    look: &Look,
    r: Rect,
    find: &Find<'_>,
    drawn: &mut Drawn,
    changed: &mut Vec<Rect>,
) {
    let sum = Sum::new()
        .text(find.query)
        .add(find.at.map_or(u64::MAX, |at| at as u64))
        .add(find.count as u64)
        .0;
    if drawn.find == sum {
        return;
    }
    drawn.find = sum;
    s.fill(r, look.side);
    hairline(s, look, Rect::new(r.x, r.y + r.h - 1, r.w, 1), look.side);
    let label = s.text(
        r.x + look.px(20),
        r.middle(),
        look.style(16, look.faint),
        FIND_LABEL,
        r.w,
    );
    let count = match (find.query.is_empty(), find.at, find.count) {
        (true, ..) => String::from(FIND_HINT),
        (_, _, 0) => String::from("見つかりません"),
        (_, Some(at), n) => format!("{} / {n}", at + 1),
        (_, None, n) => format!("{n} 件"),
    };
    let style = look.style(16, look.faint);
    let count_w = vector::measure(&count, style);
    let close = r.x + r.w - r.h;
    s.text(
        close - count_w - look.px(4),
        r.middle(),
        style,
        &count,
        count_w + 2,
    );
    s.text(
        close + r.h / 2 - look.px(5),
        r.middle(),
        look.style(18, look.soft),
        "×",
        r.h,
    );
    let x = r.x + look.px(36) + label;
    let field = Rect::new(
        x - look.px(8),
        r.y + look.px(7),
        (close - count_w - look.px(20) - x).max(0),
        r.h - look.px(15),
    );
    s.round(field, look.px(6), look.paper);
    let inner = field.inset(look.px(8), 0);
    let ink = look.style(18, look.ink);
    // What was typed last stays in view.
    let mut query = find.query;
    while vector::measure(query, ink) > inner.w - 4 && !query.is_empty() {
        let first = query.chars().next().map_or(1, char::len_utf8);
        query = &query[first..];
    }
    let w = s.text(inner.x, field.middle(), ink, query, inner.w);
    s.fill(
        Rect::new(inner.x + w + 1, field.middle() - look.px(9), 2, look.px(18)),
        look.caret,
    );
    changed.push(r);
}

fn draw_banner(
    s: &mut Surface<'_>,
    look: &Look,
    r: Rect,
    banner: &Banner<'_>,
    drawn: &mut Drawn,
    changed: &mut Vec<Rect>,
) {
    let sum = Sum::new()
        .text(banner.text)
        .text(banner.yes)
        .text(banner.no)
        .0;
    if drawn.banner == sum {
        return;
    }
    drawn.banner = sum;
    let ground = mix(look.side, look.attention, 30);
    s.fill(r, ground);
    hairline(s, look, Rect::new(r.x, r.y + r.h - 1, r.w, 1), ground);
    let [yes, no] = banner_buttons(r, look, Some(banner));
    s.text_fit(
        r.x + look.px(20),
        r.middle(),
        look.style(BANNER_TEXT, look.ink),
        banner.text,
        banner_room(r, look, banner),
    );
    button(s, look, yes, banner.yes, true, ground);
    button(s, look, no, banner.no, false, ground);
    changed.push(r);
}
