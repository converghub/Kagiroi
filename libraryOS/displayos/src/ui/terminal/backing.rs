//! The PTY owns this pixel grid. Window repaints can reconstruct its viewport
//! even after painting over every destination pixel.
use super::layout::TerminalPaintArea;
use crate::drivers::framebuffer as fb;
use alloc::{collections::VecDeque, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;

/// Set while the surface is held (`layout::surface_hold`): the terminal
/// goes on drawing its grid, so that what is written and typed meanwhile is
/// kept, but nothing is presented on the surface, which something else
/// owns for the moment (a window's arrival, a slide, the boot scene).
static PRESENTS_HELD: AtomicBool = AtomicBool::new(false);
/// A present was left out while held.
static UNPRESENTED: AtomicBool = AtomicBool::new(false);

/// Holds or releases the presents. On release, true when one was left out
/// meanwhile: the whole grid is then to be presented.
pub(super) fn hold_presents(on: bool) -> bool {
    PRESENTS_HELD.store(on, Ordering::Release);
    !on && UNPRESENTED.swap(false, Ordering::AcqRel)
}

/// The pixels of the rows just above the grid. Rows further up are kept as
/// text only (`lines`), which takes a hundredth of the room.
const HISTORY_BYTES: usize = 1024 * 1024;
const HISTORY_ROWS: usize = 128;
pub(super) struct History {
    rows: VecDeque<Vec<u32>>,
    bytes: usize,
    /// How many rows above `rows` are kept as text.
    deep: usize,
    /// The whole view, drawn from the text, while it is back among those
    /// (`layout::draw_deep_view`); empty otherwise.
    view: Vec<u32>,
    pub offset: usize,
}
fn history_row(dest: &mut [u32], src: &[u32]) {
    #[cfg(target_os = "none")]
    super::tuning::copy_history(dest, src);
    #[cfg(not(target_os = "none"))]
    dest.copy_from_slice(src);
}
impl History {
    pub(super) const fn empty() -> Self {
        Self {
            rows: VecDeque::new(),
            bytes: 0,
            deep: 0,
            view: Vec::new(),
            offset: 0,
        }
    }
    fn push(&mut self, row: &[u32]) {
        let bytes = core::mem::size_of_val(row);
        let mut copy = Vec::new();
        if bytes == 0
            || bytes > HISTORY_BYTES
            || copy.try_reserve_exact(row.len()).is_err()
            || self.rows.try_reserve(1).is_err()
        {
            // Its pixels are not kept, so those above it are no longer the
            // rows next to the grid: the text has them all.
            self.deep += self.rows.len() + 1;
            self.rows.clear();
            self.bytes = 0;
        } else {
            copy.extend_from_slice(row);
            while self.rows.len() >= HISTORY_ROWS || self.bytes + bytes > HISTORY_BYTES {
                let Some(old) = self.rows.pop_front() else {
                    break;
                };
                self.bytes -= core::mem::size_of_val(old.as_slice());
                self.deep += 1;
            }
            self.bytes += bytes;
            self.rows.push_back(copy);
        }
        if self.offset > 0 {
            self.offset = (self.offset + 1).min(self.total());
        }
    }
    /// Rows kept above the grid as pixels.
    pub fn kept(&self) -> usize {
        self.rows.len()
    }
    /// Rows above the grid the view can go back to.
    pub fn total(&self) -> usize {
        self.rows.len() + self.deep
    }
    /// The oldest `rows` of the text are gone. True when the view was among
    /// them and moved.
    pub fn forget_oldest(&mut self, rows: usize) -> bool {
        self.deep = self.deep.saturating_sub(rows);
        let before = self.offset;
        self.offset = before.min(self.total());
        self.offset != before
    }
    /// The view is back among the rows kept as text only.
    pub fn is_deep(&self) -> bool {
        self.offset > self.rows.len()
    }
    /// Room to draw the view in, `None` when it is not drawn from text (or
    /// there is no memory for it).
    pub fn take_view(&mut self, pixels: usize) -> Option<Vec<u32>> {
        let mut view = core::mem::take(&mut self.view);
        if !self.is_deep() {
            return None;
        }
        view.clear();
        view.try_reserve_exact(pixels).ok()?;
        Some(view)
    }
    pub fn put_view(&mut self, view: Vec<u32>) {
        self.view = view;
    }
    /// Puts `row` in place of the row `above` rows above the grid (1 is the
    /// row right above it). A row kept at another width stays as it is.
    pub fn replace_row(&mut self, above: usize, row: &[u32]) {
        let len = self.rows.len();
        if above == 0 || above > len {
            return;
        }
        if let Some(saved) = self.rows.get_mut(len - above)
            && saved.len() == row.len()
        {
            saved.copy_from_slice(row);
        }
    }
    pub fn scroll(&mut self, lines: i32) {
        self.offset = self
            .offset
            .saturating_add_signed(lines as isize)
            .min(self.total());
        if !self.is_deep() {
            self.view = Vec::new();
        }
    }
}
pub(super) static HISTORY: Mutex<History> = Mutex::new(History::empty());

pub(super) fn clear_history() {
    *HISTORY.lock() = History::empty();
}

pub(super) fn remember_row(row: &[u32]) {
    HISTORY.lock().push(row);
}

/// How many rows `width_px` wide the history holds at most.
pub(super) fn history_room(width_px: usize) -> usize {
    let bytes = width_px * fb::GLYPH_H * core::mem::size_of::<u32>();
    if bytes == 0 {
        0
    } else {
        HISTORY_ROWS.min(HISTORY_BYTES / bytes)
    }
}

/// Empties the history so it can be filled again, as when the lines are
/// wrapped at a new width. Returns how many lines back the view was.
pub(super) fn restart_history() -> usize {
    let mut history = HISTORY.lock();
    let back = history.offset;
    *history = History::empty();
    back
}

/// Shows the grid `back` lines back, as far as lines are kept.
pub(super) fn set_history_back(back: usize) {
    let mut history = HISTORY.lock();
    history.offset = back.min(history.total());
}

/// `rows` more lie above the rows kept as pixels, kept as text only: they
/// went by too fast to be drawn (`screen_surface`).
pub(super) fn add_history_deep(rows: usize) {
    let mut history = HISTORY.lock();
    history.deep = history.deep.saturating_add(rows);
}

/// After the lines were wrapped anew: `rows` of them lie above the rows
/// drawn again as pixels.
pub(super) fn set_history_deep(rows: usize) {
    HISTORY.lock().deep = rows;
}

/// Dirty physical cell rectangles. Scrolling wraps the address of the text,
/// so a line split across the end of the texture stays two short uploads.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CellBox {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}
#[derive(Clone, Default)]
pub(super) struct CellChanges {
    boxes: heapless::Vec<CellBox, 8>,
    full: bool,
}
impl CellChanges {
    pub fn add(&mut self, rect: CellBox) {
        if self.full || rect.w == 0 || rect.h == 0 {
            return;
        }
        for prev in &mut self.boxes {
            if prev.y == rect.y
                && prev.h == rect.h
                && rect.x <= prev.x + prev.w
                && prev.x <= rect.x + rect.w
            {
                let end = (prev.x + prev.w).max(rect.x + rect.w);
                prev.x = prev.x.min(rect.x);
                prev.w = end - prev.x;
                return;
            }
            if prev.x == rect.x
                && prev.w == rect.w
                && rect.y <= prev.y + prev.h
                && prev.y <= rect.y + rect.h
            {
                let end = (prev.y + prev.h).max(rect.y + rect.h);
                prev.y = prev.y.min(rect.y);
                prev.h = end - prev.y;
                return;
            }
        }
        self.full = self.boxes.push(rect).is_err();
    }
}
pub(super) static GRID: Mutex<Grid> = Mutex::new(Grid::EMPTY);
pub(super) struct Grid {
    pub pixels: Vec<u32>,
    pub width: usize,
    pub first_row: usize,
    pub target: Option<(u16, TerminalPaintArea)>,
    pub dirty: CellChanges,
    pub gpu_active: bool,
    pub surface_stale: bool,
    height: usize,
    background: u32,
}

impl Grid {
    /// A grid with nothing drawn, bound to no window.
    pub(super) const EMPTY: Grid = Grid {
        pixels: Vec::new(),
        width: 0,
        first_row: 0,
        target: None,
        dirty: CellChanges {
            boxes: heapless::Vec::new(),
            full: true,
        },
        gpu_active: false,
        surface_stale: false,
        height: 0,
        background: 0xff000000,
    };

    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    pub fn fit(&mut self, area: TerminalPaintArea, bg: [u8; 3]) -> bool {
        self.fit_keeping(area, bg, 0)
    }

    /// Resizes to `area`. The rows from `skip` on keep their order from the
    /// top (cut to the narrower width); the rows above `skip` scroll into
    /// the history.
    pub fn fit_keeping(&mut self, area: TerminalPaintArea, bg: [u8; 3], skip: usize) -> bool {
        let w = area.cols * fb::GLYPH_W;
        let h = area.rows * fb::GLYPH_H;
        if (self.width, self.height) == (w, h) {
            return true;
        }
        let Some(len) = w.checked_mul(h) else {
            return false;
        };
        let mut pixels = Vec::new();
        if pixels.try_reserve_exact(len).is_err() {
            return false;
        }
        pixels.resize(len, u32::from_be_bytes([255, bg[0], bg[1], bg[2]]));
        let keep = w.min(self.width);
        let old_rows = if self.width == 0 {
            0
        } else {
            self.height / fb::GLYPH_H
        };
        let row_px = self.width * fb::GLYPH_H;
        let skip = skip.min(old_rows);
        for row in 0..old_rows {
            // The rows are a ring starting at `first_row`.
            let physical = (self.first_row + row) % old_rows;
            let src = &self.pixels[physical * row_px..][..row_px];
            if row < skip {
                remember_row(src);
                continue;
            }
            let dest = row - skip;
            if dest >= area.rows {
                break;
            }
            for dy in 0..fb::GLYPH_H {
                let to = (dest * fb::GLYPH_H + dy) * w;
                pixels[to..to + keep].copy_from_slice(&src[dy * self.width..][..keep]);
            }
        }
        *self = Self {
            pixels,
            first_row: 0,
            target: None,
            dirty: CellChanges {
                full: true,
                ..Default::default()
            },
            gpu_active: false,
            surface_stale: false,
            width: w,
            height: h,
            background: u32::from_be_bytes([255, bg[0], bg[1], bg[2]]),
        };
        true
    }

    fn blit(
        &self,
        dest: &mut [u32],
        stride: usize,
        x: usize,
        y: usize,
        width: usize,
        from: usize,
        end: usize,
    ) {
        let w = self.width.min(width).min(stride.saturating_sub(x));
        if w == 0 || stride == 0 {
            return;
        }
        let history = HISTORY.lock();
        let deep = history.is_deep();
        let drawn = history.view.len() == self.width * self.height;

        for row in from..end
            .min(self.height)
            .min((dest.len() / stride).saturating_sub(y))
        {
            let at = (y + row) * stride + x;
            if deep {
                // Drawn whole from the text; without memory for that, the
                // ground.
                let dest = &mut dest[at..at + w];
                match drawn {
                    true => history_row(dest, &history.view[row * self.width..][..w]),
                    false => dest.fill(self.background),
                }
                continue;
            }
            let history_pixels = history.offset * fb::GLYPH_H;
            if row < history_pixels {
                let saved = &history.rows[history.rows.len() - history.offset + row / fb::GLYPH_H];
                let saved_w = saved.len() / fb::GLYPH_H;
                let width = w.min(saved_w);
                let start = (row % fb::GLYPH_H) * saved_w;
                history_row(&mut dest[at..at + width], &saved[start..start + width]);
                dest[at + width..at + w].fill(self.background);
            } else {
                let physical_y =
                    (self.first_row * fb::GLYPH_H + row - history_pixels) % self.height;
                let src = physical_y * self.width;
                dest[at..at + w].copy_from_slice(&self.pixels[src..src + w]);
            }
        }
    }

    pub fn bind_cells(&mut self, id: u16, area: TerminalPaintArea) {
        if !self.target.is_some_and(|(old, p)| {
            old == id
                && p.row_offset_rows == area.row_offset_rows
                && p.x_pad_px == area.x_pad_px
                && p.rows == area.rows
                && p.cols == area.cols
        }) {
            self.dirty.full = true;
            self.gpu_active = false;
        }
        self.target = Some((id, area));
    }
    /// Stops drawing this grid from its cells: its window shows its
    /// surface, which holds the grid whole.
    pub fn release_cells(&mut self) {
        self.target = None;
        self.gpu_active = false;
        self.surface_stale = false;
        self.dirty.full = true;
    }

    pub fn present_input(
        &mut self,
        dest: &mut [u32],
        stride: usize,
        area: TerminalPaintArea,
        first: usize,
        last: usize,
    ) {
        if last >= first && last < area.rows {
            let n = last - first + 1;
            let y = (self.first_row + first) % area.rows;
            let top = n.min(area.rows - y);
            self.dirty.add(CellBox {
                x: 0,
                y,
                w: area.cols,
                h: top,
            });
            self.dirty.add(CellBox {
                x: 0,
                y: 0,
                w: area.cols,
                h: n - top,
            });
        }
        self.present(dest, stride, area, first, last);
    }
    /// Puts rows `first..=last` on the surface `dest`. False, and nothing
    /// put there, while the presents are held.
    pub fn present(
        &self,
        dest: &mut [u32],
        stride: usize,
        area: TerminalPaintArea,
        first: usize,
        last: usize,
    ) -> bool {
        if PRESENTS_HELD.load(Ordering::Acquire) || super::layout::primary_out_of_view() {
            UNPRESENTED.store(true, Ordering::Release);
            return false;
        }
        let (first, last) = if HISTORY.lock().offset > 0 {
            (0, area.rows - 1)
        } else {
            (first, last)
        };
        self.blit(
            dest,
            stride,
            area.x_pad_px,
            area.row_offset_rows * fb::GLYPH_H,
            area.cols * fb::GLYPH_W,
            first * fb::GLYPH_H,
            (last + 1) * fb::GLYPH_H,
        );
        true
    }
}

/// The cells share the exact raster of the CPU terminal, including wide
/// characters, IME and caret styling. The atlas view rotates its row address.
pub(crate) fn retained_cells() -> Option<(u16, CellBox, usize)> {
    let grid = GRID.lock();
    let (id, area) = grid.target?;
    if HISTORY.lock().offset != 0 || grid.width == 0 || grid.height == 0 {
        return None;
    }
    Some((
        id,
        CellBox {
            x: area.x_pad_px,
            y: area.row_offset_rows * fb::GLYPH_H,
            w: grid.width,
            h: grid.height,
        },
        grid.first_row * fb::GLYPH_H,
    ))
}

pub(crate) fn copy_cells(
    dest: &mut [u32],
    stride: usize,
    tile: [u32; 2],
    width: usize,
    height: usize,
    full: bool,
    mut damage: impl FnMut(CellBox),
) -> Option<()> {
    let grid = GRID.lock();
    if grid.width != width || grid.height != height || stride == 0 {
        return None;
    }
    let all = [CellBox {
        x: 0,
        y: 0,
        w: width / fb::GLYPH_W,
        h: height / fb::GLYPH_H,
    }];
    let changes = if full || grid.dirty.full {
        &all[..]
    } else {
        &grid.dirty.boxes[..]
    };
    for rect in changes {
        let (x, y, w, h) = (
            rect.x * fb::GLYPH_W,
            rect.y * fb::GLYPH_H,
            rect.w * fb::GLYPH_W,
            rect.h * fb::GLYPH_H,
        );
        if x + w > width || y + h > height {
            return None;
        }
        let tx = tile[0] as usize + x;
        let ty = tile[1] as usize + y;
        if tx + w > stride || ty + h > dest.len() / stride {
            return None;
        }
        for dy in 0..h {
            let start = (ty + dy) * stride + tx;
            let source = (y + dy) * width + x;
            dest[start..start + w].copy_from_slice(&grid.pixels[source..source + w]);
        }
        damage(CellBox { x: tx, y: ty, w, h });
    }
    Some(())
}
pub(crate) fn cells_submitted(active: bool) {
    let mut grid = GRID.lock();
    grid.gpu_active = active;
    if active {
        grid.dirty = CellChanges::default();
    }
}
pub(crate) fn stale_cells_target() -> Option<u16> {
    let grid = GRID.lock();
    (grid.surface_stale && !grid.gpu_active).then_some(grid.target?.0)
}
pub(crate) fn restore_cells_surface(id: u16, dest: &mut [u32], stride: usize) -> bool {
    let mut grid = GRID.lock();
    let Some((owner, area)) = grid.target else {
        return false;
    };
    if owner != id || grid.gpu_active || !grid.surface_stale {
        return false;
    }
    if !grid.present(dest, stride, area, 0, area.rows - 1) {
        return false;
    }
    grid.surface_stale = false;
    true
}

/// The colors a terminal draws in: ground, ink, prompt and caret.
pub(super) type TerminalColors = [[u8; 3]; 4];

/// Where a pixel drawn in the colors `from` belongs in the colors `to`. The
/// four colors themselves map exactly; a pixel between the ground and the
/// ink (the edge of a glyph) keeps its place between them; anything else
/// was not drawn in these colors and stays as it is.
fn recolored(pixel: u32, from: &TerminalColors, to: &TerminalColors) -> u32 {
    let pack = |c: [u8; 3]| u32::from_be_bytes([255, c[0], c[1], c[2]]);
    for (a, b) in from.iter().zip(to) {
        if pixel == pack(*a) {
            return pack(*b);
        }
    }
    let ([ground, ink, ..], [to_ground, to_ink, ..]) = (from, to);
    let [_, r, g, b] = pixel.to_be_bytes();
    let p = [i32::from(r), i32::from(g), i32::from(b)];
    let span: [i32; 3] = core::array::from_fn(|i| i32::from(ink[i]) - i32::from(ground[i]));
    let Some(lead) = (0..3)
        .max_by_key(|i| span[*i].abs())
        .filter(|i| span[*i] != 0)
    else {
        return pixel;
    };
    // Position between ground (0) and ink (256), read off the widest channel.
    let t = (p[lead] - i32::from(ground[lead])) * 256 / span[lead];
    let on_the_line = (0..=256).contains(&t)
        && (0..3).all(|i| (i32::from(ground[i]) + span[i] * t / 256 - p[i]).abs() <= 2);
    if !on_the_line {
        return pixel;
    }
    let mixed: [u8; 3] = core::array::from_fn(|i| {
        let (lo, hi) = (i32::from(to_ground[i]), i32::from(to_ink[i]));
        (lo + (hi - lo) * t / 256).clamp(0, 255) as u8
    });
    pack(mixed)
}

/// The colors the kept pixels were drawn in.
pub(super) static DRAWN_IN: Mutex<Option<TerminalColors>> = Mutex::new(None);

/// Every kept pixel was just drawn in `colors`.
pub(super) fn colors_drawn_in(colors: TerminalColors) {
    *DRAWN_IN.lock() = Some(colors);
}

/// Brings the kept pixels (the grid and its history) to the colors `now`,
/// so a change of look also reaches text that is already there. Returns
/// true when pixels were recolored.
pub(super) fn follow_colors(now: TerminalColors) -> bool {
    let before = DRAWN_IN.lock().replace(now);
    let Some(before) = before.filter(|before| *before != now) else {
        return false;
    };
    recolor_grid(&mut GRID.lock(), &before, &now);
    recolor_history(&mut HISTORY.lock(), &before, &now);
    true
}

/// `follow_colors` for a terminal's kept pixels held outside the globals:
/// a session that is not active (`session`).
pub(super) fn follow_colors_of(
    drawn_in: &mut Option<TerminalColors>,
    grid: &mut Grid,
    history: &mut History,
    now: TerminalColors,
) -> bool {
    let Some(before) = drawn_in.replace(now).filter(|before| *before != now) else {
        return false;
    };
    recolor_grid(grid, &before, &now);
    recolor_history(history, &before, &now);
    true
}

fn recolor_grid(grid: &mut Grid, before: &TerminalColors, now: &TerminalColors) {
    grid.dirty.full = true;
    for pixel in grid.pixels.iter_mut() {
        *pixel = recolored(*pixel, before, now);
    }
    let [r, g, b] = now[0];
    grid.background = u32::from_be_bytes([255, r, g, b]);
}

fn recolor_history(history: &mut History, before: &TerminalColors, now: &TerminalColors) {
    for row in history.rows.iter_mut() {
        for pixel in row.iter_mut() {
            *pixel = recolored(*pixel, before, now);
        }
    }
    for pixel in history.view.iter_mut() {
        *pixel = recolored(*pixel, before, now);
    }
}

pub(crate) fn restore_shell_grid(
    dest: &mut [u32],
    stride: usize,
    rect: crate::ui::shell::ShellRect,
) {
    blit_shell_rect(&GRID.lock(), dest, stride, rect);
}

/// Puts `grid`'s pixels on the shell's surface at `rect`.
pub(super) fn blit_shell_rect(
    grid: &Grid,
    dest: &mut [u32],
    stride: usize,
    rect: crate::ui::shell::ShellRect,
) {
    if rect.x < 0 || rect.y < 0 || rect.is_empty() {
        return;
    }
    grid.blit(
        dest,
        stride,
        rect.x as usize,
        rect.y as usize,
        rect.w as usize,
        0,
        rect.h as usize,
    );
}

/// Serializes host fixtures that mutate the retained grid or its color mapping.
#[cfg(test)]
pub(crate) static TEST_BACKING: spin::Mutex<()> = spin::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn kept_pixels_follow_a_change_of_terminal_colors() {
        let pack = |c: [u8; 3]| u32::from_be_bytes([255, c[0], c[1], c[2]]);
        let dark: TerminalColors = [
            [0x0C, 0x0C, 0x0F],
            [0xE3, 0xE6, 0xEA],
            [0xA1, 0xA1, 0xAC],
            [0x7A, 0xA8, 0xFF],
        ];
        let light: TerminalColors = [
            [0xFB, 0xFA, 0xF7],
            [0x22, 0x24, 0x2B],
            [0x6A, 0x6A, 0x78],
            [0x2F, 0x5F, 0xD0],
        ];
        for (a, b) in dark.iter().zip(&light) {
            assert_eq!(recolored(pack(*a), &dark, &light), pack(*b));
            // There and back gives the same pixel.
            assert_eq!(recolored(pack(*b), &light, &dark), pack(*a));
        }
        // The edge of a glyph, halfway between ground and ink, stays halfway.
        let half = |c: &TerminalColors| -> [u8; 3] {
            core::array::from_fn(|i| ((u16::from(c[0][i]) + u16::from(c[1][i])) / 2) as u8)
        };
        let [_, r, g, b] = recolored(pack(half(&dark)), &dark, &light).to_be_bytes();
        for (got, want) in [r, g, b].into_iter().zip(half(&light)) {
            assert!(u8::abs_diff(got, want) <= 2, "{got} vs {want}");
        }
        // A color that was not drawn in the terminal's colors is left alone.
        let foreign = pack([0xFF, 0x00, 0x00]);
        assert_eq!(recolored(foreign, &dark, &light), foreign);
    }

    #[test]
    fn a_parked_terminal_s_pixels_follow_a_change_of_colors_too() {
        // A terminal that is not active keeps its grid and history outside
        // the globals; the shell's look still reaches them.
        let pack = |c: [u8; 3]| u32::from_be_bytes([255, c[0], c[1], c[2]]);
        let dark: TerminalColors = [[0x0C, 0x0C, 0x0F], [0xE3, 0xE6, 0xEA], [0; 3], [0; 3]];
        let light: TerminalColors = [[0xFB, 0xFA, 0xF7], [0x22, 0x24, 0x2B], [0; 3], [0; 3]];
        let mut grid = Grid::EMPTY;
        grid.pixels = alloc::vec![pack(dark[0]), pack(dark[1])];
        let mut history = History::empty();
        history.rows.push_back(alloc::vec![pack(dark[1])]);
        let mut drawn_in = None;
        // The first colors only say what the pixels were drawn in.
        assert!(!follow_colors_of(
            &mut drawn_in,
            &mut grid,
            &mut history,
            dark
        ));
        assert!(follow_colors_of(
            &mut drawn_in,
            &mut grid,
            &mut history,
            light
        ));
        assert_eq!(grid.pixels, [pack(light[0]), pack(light[1])]);
        assert_eq!(history.rows[0], [pack(light[1])]);
        assert_eq!(grid.background, pack(light[0]));
        assert!(grid.dirty.full);
        assert!(!follow_colors_of(
            &mut drawn_in,
            &mut grid,
            &mut history,
            light
        ));
    }

    #[test]
    fn kept_pixels_are_recolored_only_when_the_colors_change() {
        let _backing = TEST_BACKING.lock();
        // Colors no other test's pixels lie between, since the grid is shared.
        let first: TerminalColors = [[0xF0, 0x00, 0x10], [0xF0, 0xFF, 0x10], [0; 3], [0; 3]];
        let second: TerminalColors = [[0xF1, 0x00, 0x10], [0xF1, 0xFF, 0x10], [0; 3], [0; 3]];
        // The first colors only say what the pixels were drawn in.
        assert!(!follow_colors(first));
        assert!(!follow_colors(first));
        assert!(follow_colors(second));
        assert!(!follow_colors(second));
        // Pixels drawn again in the colors of now are not recolored.
        colors_drawn_in(first);
        assert!(!follow_colors(first));
    }

    #[test]
    fn scrollback_limits_memory_and_keeps_the_selected_line_on_new_output() {
        let mut history = History::empty();
        for line in 0..140 {
            history.push(&[line]);
        }
        assert_eq!(history.rows.len(), HISTORY_ROWS);
        history.scroll(2);
        let selected = history.rows[history.rows.len() - history.offset][0];
        history.push(&[140]);
        assert_eq!(
            history.rows[history.rows.len() - history.offset][0],
            selected
        );
        history.scroll(i32::MIN);
        assert_eq!(history.offset, 0);
        let wide = alloc::vec![1;HISTORY_BYTES/8];
        for _ in 0..3 {
            history.push(&wide);
        }
        assert_eq!(history.bytes, HISTORY_BYTES);
        assert_eq!(history.rows.len(), 2);
        assert_eq!(history.total(), 144);
    }
}
