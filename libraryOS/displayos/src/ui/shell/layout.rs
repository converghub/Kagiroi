//! Where everything goes. The layout is a pure function of the surface size,
//! the composition (`ShellConfigV1`) and the terminal's cell size.

use super::apps::SHELL_APP_SLOTS;
use super::config::{
    SHELL_PANEL_KIND_COUNT, SHELL_TOOL_SLOTS, ShellConfigV1, ShellLightV1, ShellPanelKindV1,
    ShellSideV1,
};
use super::custom::{SHELL_CUSTOM_PANELS, ShellCustomPanelV1, ShellNameV1};
use super::dots::ShellMarkV1;
use super::panes::{SHELL_MAX_PANES, ShellDividerV1, ShellPanePlaceV1, ShellPaneV1, ShellPanesV1};
use super::pointer::{ShellToolV1, ShellViewV1};
use super::scale::{Pixels, shell_scale};
use super::theme::{ShellRgbV1, ShellThemeV1};

/// Below this size the shell does not fit and the caller keeps the compact
/// surface.
pub const SHELL_MIN_W: usize = 900;
pub const SHELL_MIN_H: usize = 380;

pub(super) const TOP_H: i32 = 40;
/// The top bar's height, for what stands beside it above the windows.
pub const SHELL_TOP_BAR_H: i32 = TOP_H;
pub(super) const STATUS_H: i32 = 28;
pub(super) const CARD_HEAD_H: i32 = 36;
/// Width of the rail at the left edge.
pub(super) const RAIL_W: i32 = 48;
/// Room a compact display's status bar leaves free at its right end for a
/// control of the display's host; see `shell_status_host_slot`.
const HOST_SLOT_W: i32 = 96;

/// Space above the text of a terminal framed like a window, under its
/// title band.
const TERM_INSET_TOP: i32 = 12;
/// Space above the text of the terminal's card: its header, where the
/// card's title stands as on every panel. The text starts on the first
/// cell row of the surface below it.
const TERM_HEAD_H: i32 = 28;
const TERM_INSET_BOTTOM: i32 = 10;
const TERM_MIN_COLS: i32 = 40;
const TERM_MIN_ROWS: i32 = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShellRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl ShellRect {
    pub const EMPTY: Self = Self {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    };

    pub const fn right(self) -> i32 {
        self.x + self.w
    }

    pub const fn bottom(self) -> i32 {
        self.y + self.h
    }

    pub const fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub const fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    pub const fn intersects(self, other: Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellPanelPlacementV1 {
    pub kind: ShellPanelKindV1,
    pub rect: ShellRect,
}

/// How many client panels the side column docks at once.
pub const SHELL_DOCK_SLOTS: usize = 2;

/// A panel another process draws (a Wayland client marked as a panel, see
/// `ui::window::panel_dock`): the shell draws its card and title, and the
/// client's picture lies in the card's body (`ShellLayoutV1::dock_body`).
/// `held` says that the client is gone and the body shows its last picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellDockV1 {
    pub rect: ShellRect,
    pub title: ShellNameV1,
    pub held: bool,
}

/// What the dock asks the layout for: a card of this title whose body is
/// `body_h` high, in the order the panels were opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellDockRequestV1 {
    pub title: ShellNameV1,
    pub body_h: i32,
    pub held: bool,
}

/// How the window manager frames a window: the height of its title band
/// and the colors of the band, its text and its border, each as
/// `[without the keyboard, with it]`. While the work area is split the
/// terminal's pane is framed the same way, so that it stands among the
/// windows as one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellChromeV1 {
    pub title_h: u8,
    pub title_bg: [ShellRgbV1; 2],
    pub title_ink: [ShellRgbV1; 2],
    /// The line between the band and what is below it.
    pub hairline: ShellRgbV1,
    pub border: [ShellRgbV1; 2],
}

impl ShellChromeV1 {
    /// Height of the title band of a window.
    pub const TITLE_H: u8 = 22;
    /// How strongly the marks of the title band's buttons stand out: in a
    /// window without the keyboard, and in one with it.
    pub const MARK_STRENGTH: [u8; 2] = [158, 230];

    /// The frame a window has in the look `th`: the band in the look's bar
    /// and card, its text in the look's inks, and around the window that
    /// has the keyboard a line in the accent. A look with strong lines
    /// (`line_alpha`) has strong frames.
    pub fn of(th: &ShellThemeV1, accent: ShellRgbV1) -> Self {
        let mix = super::paint::mix;
        let strength = f32::from(th.line_alpha) / 255.0;
        let line = mix(th.card, th.line, strength.max(0.14));
        Self {
            title_h: Self::TITLE_H,
            title_bg: [
                mix(th.bar, th.card, 0.5),
                mix(th.card, th.line, 0.06 + 0.12 * strength),
            ],
            title_ink: [th.ink_faint, th.ink],
            hairline: mix(th.card, th.line, (strength * 0.6).max(0.06)),
            border: [line, mix(line, accent, 0.5 + 0.4 * strength)],
        }
    }

    /// No frame: the terminal's pane is a plain tile.
    pub const NONE: Self = Self {
        title_h: 0,
        title_bg: [[0; 3]; 2],
        title_ink: [[0; 3]; 2],
        hairline: [0; 3],
        border: [[0; 3]; 2],
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellLayoutV1 {
    pub w: i32,
    pub h: i32,
    pub top: ShellRect,
    pub status: ShellRect,
    /// The work area tile. The terminal lives inside it.
    pub main: ShellRect,
    /// Text grid of the terminal: a whole number of cells, with its top on a
    /// cell row of the surface. `None` when the console is not shown here.
    pub term: Option<ShellRect>,
    /// The side column the panels stack in; empty when it is hidden.
    pub side: ShellRect,
    /// The rail at the left edge; empty when the composition has none.
    pub rail: ShellRect,
    /// What the work area shows. The terminal has its grid only in the
    /// terminal view.
    pub view: ShellViewV1,
    /// The city occupies the complete client. No saved panel or pane is changed.
    pub(crate) cinema: bool,
    /// The shell is a desk (`with_desk`): a home under a dock, without the
    /// rail, the column and the bottom bar.
    pub desk: Option<super::home::ShellDeskV1>,
    /// The whole work area. Without panes `main` is all of it; with panes
    /// that show the terminal, `main` is the terminal's pane.
    pub area: ShellRect,
    /// The panes the work area is split into, in the order they are laid
    /// out; all `None` while it is one.
    pub panes: [Option<ShellPanePlaceV1>; SHELL_MAX_PANES],
    /// The gaps between the panes, where a boundary is moved.
    pub dividers: [Option<ShellDividerV1>; SHELL_MAX_PANES - 1],
    /// The terminal's text cell this layout was made for.
    pub cell: (i32, i32),
    /// The frame the terminal's pane gets while the work area is split.
    pub chrome: ShellChromeV1,
    /// The light the shell stands in. Part of the layout because the static
    /// layer is drawn from the layout alone.
    pub light: ShellLightV1,
    /// That light's glows (`None` without a light) and the color of what is
    /// live, as the composition resolves them.
    pub glows: Option<[ShellRgbV1; 3]>,
    pub accent: ShellRgbV1,
    /// The look every part is drawn in; part of the layout like the light.
    pub theme: ShellThemeV1,
    /// The buttons of the top bar, left to right.
    pub tools: [Option<ShellToolV1>; SHELL_TOOL_SLOTS],
    /// Whether changed values move; the motion tool shows it.
    pub motion: bool,
    /// The sign in the top bar.
    pub mark: ShellMarkV1,
    /// The top bar keeps a place for what the Mac recorded.
    pub mac: bool,
    /// Placed side panels in composition order.
    pub panels: [Option<ShellPanelPlacementV1>; SHELL_PANEL_KIND_COUNT],
    /// What the custom panels show. Part of the layout for the same reason
    /// as the light: their titles and labels belong to the static layer.
    pub custom: [ShellCustomPanelV1; SHELL_CUSTOM_PANELS],
    /// The slot of the custom panel that is only being tried out.
    pub trial: Option<usize>,
    /// The program that asked for that trial; empty for the person's own.
    pub trial_by: ShellNameV1,
    /// What the launch entries are called, by slot: the Start panel lists
    /// them.
    pub apps: [ShellNameV1; SHELL_APP_SLOTS],
    /// How far the clock stands from UTC, in minutes.
    pub utc_offset_min: i16,
    /// The panels the composition hides, in composition order from the
    /// front. The status bar offers them while the panels are being edited.
    pub tray: [Option<ShellPanelKindV1>; SHELL_PANEL_KIND_COUNT],
    /// Client panels docked under the composition's panels (`with_dock`).
    pub dock: [Option<ShellDockV1>; SHELL_DOCK_SLOTS],
    /// The same places in the shell's own units, on a display whose scale
    /// is not one: every place above is then in device pixels, which is what
    /// the shell's callers count in, and the shell draws from these. `None`
    /// while a unit is a pixel and the places above are both.
    pub units: Option<ShellPlacesV1>,
}

/// The places of a layout: everything in it that is measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellPlacesV1 {
    w: i32,
    h: i32,
    top: ShellRect,
    status: ShellRect,
    main: ShellRect,
    term: Option<ShellRect>,
    side: ShellRect,
    rail: ShellRect,
    area: ShellRect,
    panes: [Option<ShellPanePlaceV1>; SHELL_MAX_PANES],
    dividers: [Option<ShellDividerV1>; SHELL_MAX_PANES - 1],
    cell: (i32, i32),
    title_h: u8,
    panels: [Option<ShellPanelPlacementV1>; SHELL_PANEL_KIND_COUNT],
    dock: [Option<ShellDockV1>; SHELL_DOCK_SLOTS],
}

/// The terminal's grid in device pixels for a grid `term` in units: from the
/// same top left, the whole cells of `cell` pixels that fit it. A grid whose
/// top is on a cell row in units is on one in pixels (16 units are a whole
/// number of pixels at every scale).
fn term_pixels(map: Pixels, term: ShellRect, cell: (i32, i32)) -> ShellRect {
    let (x, y) = (map.x(term.x), map.y(term.y));
    let (cell_w, cell_h) = (cell.0.max(1), cell.1.max(1));
    ShellRect {
        x,
        y,
        w: (map.x(term.right()) - x) / cell_w * cell_w,
        h: (map.y(term.bottom()) - y) / cell_h * cell_h,
    }
}

impl ShellLayoutV1 {
    fn places(&self) -> ShellPlacesV1 {
        ShellPlacesV1 {
            w: self.w,
            h: self.h,
            top: self.top,
            status: self.status,
            main: self.main,
            term: self.term,
            side: self.side,
            rail: self.rail,
            area: self.area,
            panes: self.panes,
            dividers: self.dividers,
            cell: self.cell,
            title_h: self.chrome.title_h,
            panels: self.panels,
            dock: self.dock,
        }
    }

    fn with_places(mut self, places: ShellPlacesV1) -> Self {
        self.w = places.w;
        self.h = places.h;
        self.top = places.top;
        self.status = places.status;
        self.main = places.main;
        self.term = places.term;
        self.side = places.side;
        self.rail = places.rail;
        self.area = places.area;
        self.panes = places.panes;
        self.dividers = places.dividers;
        self.cell = places.cell;
        self.chrome.title_h = places.title_h;
        self.panels = places.panels;
        self.dock = places.dock;
        self
    }

    /// This layout in the shell's own units: what the shell lays out, hits
    /// and draws from. At scale one it is this layout.
    pub(super) fn in_units(&self) -> Self {
        match self.units {
            Some(places) => {
                let mut own = self.with_places(places);
                own.units = None;
                own
            }
            None => *self,
        }
    }

    /// How this layout's units lie on the pixels of its surface. For a
    /// layout of scale one, the identity.
    pub(super) fn pixels(&self) -> Pixels {
        match self.units {
            Some(places) => Pixels {
                scale: shell_scale(),
                units: (places.w, places.h),
                px: (self.w, self.h),
            },
            None => Pixels {
                scale: super::scale::DisplayScale::ONE,
                units: (self.w, self.h),
                px: (self.w, self.h),
            },
        }
    }

    /// A layout in units as the shell's callers see it on the surface `map`
    /// describes: every place in device pixels, the terminal's grid in whole
    /// cells of `cell` pixels, a window's title band `title_h` pixels high.
    fn in_pixels(self, map: Pixels, cell: (i32, i32), title_h: u8) -> Self {
        if map.is_one() {
            return self;
        }
        let own = self.places();
        let mut out = self;
        out.w = map.px.0;
        out.h = map.px.1;
        out.top = map.place(own.top);
        out.status = map.place(own.status);
        out.main = map.place(own.main);
        out.term = own.term.map(|term| term_pixels(map, term, cell));
        out.side = map.place(own.side);
        out.rail = map.place(own.rail);
        out.area = map.place(own.area);
        out.panes = own.panes.map(|pane| {
            pane.map(|pane| ShellPanePlaceV1 {
                rect: map.place(pane.rect),
                ..pane
            })
        });
        out.dividers = own.dividers.map(|divider| {
            divider.map(|divider| ShellDividerV1 {
                rect: map.place(divider.rect),
                room: map.place(divider.room),
                ..divider
            })
        });
        out.panels = own.panels.map(|panel| {
            panel.map(|panel| ShellPanelPlacementV1 {
                rect: map.place(panel.rect),
                ..panel
            })
        });
        out.dock = own.dock.map(|dock| {
            dock.map(|dock| ShellDockV1 {
                rect: map.place(dock.rect),
                ..dock
            })
        });
        out.cell = cell;
        out.chrome.title_h = title_h;
        out.units = Some(own);
        out
    }

    /// Changes this layout in the shell's own units and gives it back as its
    /// callers see it.
    fn through_units(self, change: impl FnOnce(Self) -> Self) -> Self {
        if self.units.is_none() {
            return change(self);
        }
        let (map, cell, title_h) = (self.pixels(), self.cell, self.chrome.title_h);
        change(self.in_units()).in_pixels(map, cell, title_h)
    }

    /// A rectangle the shell worked out in its own units, as callers see it.
    fn placed(&self, own: ShellRect) -> ShellRect {
        match self.units {
            Some(_) => self.pixels().place(own),
            None => own,
        }
    }

    /// Where a window stands as a tile of the work area: exactly on it. The
    /// window takes the area's place, edge on edge, so there is one frame to
    /// see and not a window inside a frame.
    pub fn tile_rect(&self) -> ShellRect {
        self.area
    }

    /// True while the work area is split into panes.
    pub fn paned(&self) -> bool {
        self.panes[0].is_some()
    }

    /// Whether nothing but windows lies over the sea of a desk: at home, and
    /// where one window takes the whole work area. That window covers the
    /// sea once it is there; while it is on its way, or has not drawn itself
    /// as large yet, an empty page would flash in its place.
    pub(super) fn sea_lies_open(&self) -> bool {
        self.desk.is_some()
            && match self.view {
                ShellViewV1::Home => true,
                ShellViewV1::Tile => !self.paned(),
                _ => false,
            }
    }

    /// Where the window with this id stands as a tile: the pane that shows
    /// it, or the whole work area while that is not split. `None` when the
    /// work area is split and no pane shows the window.
    pub fn tile_rect_of(&self, window: u16) -> Option<ShellRect> {
        if !self.paned() {
            return Some(self.area);
        }
        self.panes
            .iter()
            .flatten()
            .find(|place| place.shows == ShellPaneV1::Window(window))
            .map(|place| place.rect)
    }

    /// The whole work area.
    pub fn work_area(&self) -> ShellRect {
        self.area
    }

    /// The pane at a point of the work area, by its place among the panes,
    /// and its rectangle. Pane 0 is the whole area while that is not split.
    pub fn pane_at(&self, x: i32, y: i32) -> Option<(u8, ShellRect)> {
        if !self.paned() {
            return self.area.contains(x, y).then_some((0, self.area));
        }
        self.panes.iter().enumerate().find_map(|(at, place)| {
            let rect = place.as_ref()?.rect;
            rect.contains(x, y).then_some((at as u8, rect))
        })
    }

    /// Where `panes` would lie in this layout's work area, with the
    /// terminal's pane and grid: `None` when the terminal has a pane but is
    /// not shown here, or when a pane would be too small to use.
    #[allow(clippy::type_complexity)]
    fn pane_places(
        &self,
        panes: ShellPanesV1,
    ) -> Option<(
        [Option<ShellPanePlaceV1>; SHELL_MAX_PANES],
        [Option<ShellDividerV1>; SHELL_MAX_PANES - 1],
        ShellRect,
        Option<ShellRect>,
    )> {
        let (places, dividers) = panes.places(self.area, self.theme.gap());
        let mut main = self.area;
        let mut term = self.term;
        for place in places.iter().flatten() {
            match place.shows {
                ShellPaneV1::Terminal => {
                    self.term?;
                    // Framed like a window, the grid starts under the
                    // title band; otherwise the pane is the terminal's card
                    // and the grid starts under its header.
                    let band = i32::from(self.chrome.title_h);
                    let (inside, top) = if band > 0 {
                        let inside = ShellRect {
                            y: place.rect.y + band + 1,
                            h: place.rect.h - band - 1,
                            ..place.rect
                        };
                        (inside, TERM_INSET_TOP)
                    } else {
                        (place.rect, TERM_HEAD_H)
                    };
                    main = place.rect;
                    let inset = self.theme.card_pad();
                    term = Some(term_grid(
                        inside,
                        top,
                        inset,
                        TERM_INSET_BOTTOM,
                        self.cell.0,
                        self.cell.1,
                        TERM_MIN_COLS,
                    )?);
                }
                ShellPaneV1::Window(_) => {
                    if place.rect.w < PANE_MIN_W || place.rect.h < PANE_MIN_H {
                        return None;
                    }
                }
            }
        }
        Some((places, dividers, main, term))
    }

    /// This layout with the frame the window manager gives a window. Takes
    /// effect with the panes laid out after it.
    pub fn with_chrome(mut self, chrome: ShellChromeV1) -> Self {
        if self.units.is_some() {
            // The band's height comes in device pixels; in units it is the
            // shell's own.
            let (map, cell) = (self.pixels(), self.cell);
            let mut own = self.in_units();
            own.chrome = ShellChromeV1 {
                title_h: map
                    .scale
                    .units_nearest(i32::from(chrome.title_h))
                    .clamp(0, 255) as u8,
                ..chrome
            };
            return own.in_pixels(map, cell, chrome.title_h);
        }
        self.chrome = chrome;
        self
    }

    /// The terminal's pane while it is framed like a window: border, title
    /// band and rounded corners. Empty unless the work area is split, the
    /// terminal has a pane and windows have a title band.
    pub fn terminal_frame(&self) -> ShellRect {
        if self.units.is_some() {
            return self.placed(self.in_units().terminal_frame());
        }
        let framed = self.chrome.title_h > 0
            && self
                .panes
                .iter()
                .flatten()
                .any(|place| place.shows == ShellPaneV1::Terminal);
        if framed { self.main } else { ShellRect::EMPTY }
    }

    /// The title band of the terminal's pane: the strip along the top of
    /// its frame, border included. Empty when the pane is not framed.
    pub fn terminal_band(&self) -> ShellRect {
        if self.units.is_some() {
            return self.placed(self.in_units().terminal_band());
        }
        let frame = self.terminal_frame();
        if frame.is_empty() {
            return frame;
        }
        ShellRect {
            h: i32::from(self.chrome.title_h) + 1,
            ..frame
        }
    }

    /// The terminal's scrollbar: the margin right of its text, as tall as
    /// the text and short of the pane's border. Empty without a grid or
    /// without room for a column of dots.
    pub fn term_scroll(&self) -> ShellRect {
        if self.units.is_some() {
            return self.placed(self.in_units().term_scroll());
        }
        let Some(grid) = self.term else {
            return ShellRect::EMPTY;
        };
        let w = self.main.right() - 1 - grid.right();
        if self.view != ShellViewV1::Terminal || w < 6 {
            return ShellRect::EMPTY;
        }
        ShellRect {
            x: grid.right(),
            w,
            ..grid
        }
    }

    /// How many lines the terminal's grid holds.
    pub fn term_rows(&self) -> i32 {
        self.term.map_or(0, |grid| grid.h / self.cell.1.max(1))
    }

    /// Physical pointer coordinates in the shell's installed surface.
    /// A paint fallback for a console with no layout is not a hit target.
    pub fn terminal_cell_at(&self, x: i32, y: i32) -> Option<(usize, usize, usize)> {
        let grid = self.term?;
        let (cw, ch) = self.cell;
        if self.view != ShellViewV1::Terminal || cw <= 0 || ch <= 0 || !grid.contains(x, y) {
            return None;
        }
        let (row, col, cols) = ((y - grid.y) / ch, (x - grid.x) / cw, grid.w / cw);
        (col < cols && row < grid.h / ch).then_some((row as usize, col as usize, cols as usize))
    }

    /// The text grid of a window that stands at `rect` in this layout's
    /// frame: under its title band, a whole number of cells. `None` when
    /// the window is too small for text.
    pub fn window_grid(&self, rect: ShellRect) -> Option<ShellRect> {
        let band = i32::from(self.chrome.title_h);
        // On a display with a scale `rect`, the band and the cell come in
        // device pixels, and the line under the band is one of them: the
        // room around the text is the same units there.
        let len = |units: i32| self.pixels().len(units);
        term_grid(
            ShellRect {
                y: rect.y + band + 1,
                h: rect.h - band - 1,
                ..rect
            },
            len(TERM_INSET_TOP),
            len(self.theme.card_pad()),
            len(TERM_INSET_BOTTOM),
            self.cell.0,
            self.cell.1,
            8,
        )
    }

    /// True when `panes` have room in this layout's work area.
    pub fn panes_fit(&self, panes: ShellPanesV1) -> bool {
        self.in_units().pane_places(panes).is_some()
    }

    /// This layout with its work area split into `panes`. The terminal's
    /// pane becomes `main`, and its grid is fitted to it. Unchanged when the
    /// panes have no room (`panes_fit`).
    pub fn with_panes(mut self, panes: Option<ShellPanesV1>) -> Self {
        if self.units.is_some() {
            return self.through_units(|own| own.with_panes(panes));
        }
        let Some(panes) = panes else {
            return self;
        };
        if self.paned() {
            return self;
        }
        let Some((places, dividers, main, term)) = self.pane_places(panes) else {
            return self;
        };
        self.main = main;
        self.term = term;
        self.panes = places;
        self.dividers = dividers;
        self
    }

    /// This layout with the work area showing `view`. Another view than the
    /// terminal takes the terminal's grid away.
    pub fn with_view(mut self, view: ShellViewV1) -> Self {
        if self.units.is_some() {
            return self.through_units(|own| own.with_view(view));
        }
        self.view = view;
        self.cinema &= view == ShellViewV1::City;
        if view != ShellViewV1::Terminal {
            self.term = None;
        }
        // The windows and the system view take the whole work area.
        if !matches!(view, ShellViewV1::Terminal | ShellViewV1::Tile) {
            self.main = self.area;
            self.panes = [None; SHELL_MAX_PANES];
            self.dividers = [None; SHELL_MAX_PANES - 1];
            // On a desk the settings and the system take no more than they
            // fill: the sea shows around them.
            let sheet = match view {
                ShellViewV1::Settings => Some(super::settings::SHEET),
                ShellViewV1::System | ShellViewV1::Processes => Some(super::system::SHEET),
                _ => None,
            };
            if let Some((w, h)) = sheet.filter(|_| self.desk.is_some()) {
                let (w, h) = (w.min(self.area.w), h.min(self.area.h));
                self.main = ShellRect {
                    x: self.area.x + (self.area.w - w) / 2,
                    y: self.area.y + (self.area.h - h) / 2,
                    w,
                    h,
                };
            }
        }
        self
    }

    /// The same surface as a desk: the top bar over the sky, and what a view
    /// shows on a sheet between it and the dock. The composition's panels,
    /// rail and tools are the bench's and stay as they are there. Before
    /// `with_panes` and `with_view`, which lay out what the sheet holds.
    pub fn with_desk(mut self, desk: Option<super::home::ShellDeskV1>) -> Self {
        use super::home::ShellDockPlaceV1 as Place;
        let Some(desk) = desk else {
            return self;
        };
        if self.units.is_some() {
            return self.through_units(|own| own.with_desk(Some(desk)));
        }
        let room = i32::from(desk.room);
        let side = DESK_MARGIN;
        let (left, right, bottom) = match desk.place {
            Place::Bottom => (side, side, room.max(side)),
            Place::Left => (room.max(side), side, side),
            Place::Right => (side, room.max(side), side),
        };
        self.desk = Some(desk);
        self.theme = self.theme.at_desk();
        self.rail = ShellRect::EMPTY;
        self.side = ShellRect::EMPTY;
        self.panels = [None; SHELL_PANEL_KIND_COUNT];
        self.tray = [None; SHELL_PANEL_KIND_COUNT];
        self.trial = None;
        // Its bar has signs of its own (`bar.rs`).
        self.tools = [None; SHELL_TOOL_SLOTS];
        // Without a bottom bar: cards rise from where the dock begins.
        self.status = ShellRect {
            x: 0,
            y: self.h - bottom,
            w: self.w,
            h: 0,
        };
        self.area = ShellRect {
            x: left,
            y: TOP_H,
            w: self.w - left - right,
            h: self.h - TOP_H - bottom,
        };
        self.main = self.area;
        self.term = self.term.and_then(|_| {
            term_grid(
                self.area,
                TERM_HEAD_H,
                self.theme.card_pad(),
                TERM_INSET_BOTTOM,
                self.cell.0,
                self.cell.1,
                16,
            )
        });
        self
    }

    pub(crate) fn with_cinema(mut self, enabled: bool) -> Self {
        self.cinema = enabled && self.view == ShellViewV1::City;
        self
    }

    /// True on a display too narrow for the panel column
    /// (`shell_viewport_layout`): it shows the rail, the work area and the
    /// bars, and nothing that edits the column.
    pub fn is_compact(&self) -> bool {
        self.units.map_or(self.w, |own| own.w) < SHELL_MIN_W as i32
    }

    /// True when a backdrop rendered for the light of dawn on the midnight
    /// ground is this layout's backdrop. Another light or another ground
    /// draws its own.
    pub fn takes_dawn_backdrop(&self) -> bool {
        !self.cinema
            && self.light == ShellLightV1::Dawn
            && self.theme.ground == ShellThemeV1::MIDNIGHT.ground
    }

    /// The client panels in the side column, under the composition's
    /// panels and in the order asked; one that does not fit is left out.
    /// Pure, so the window manager can place the client's window in the
    /// same body the shell draws the card around. A client's picture is
    /// `body_h` device pixels high; on a display whose scale is not one the
    /// shell lays the cards out in its own units (`through_units`).
    pub fn with_dock(self, requests: &[ShellDockRequestV1]) -> Self {
        if self.units.is_none() {
            return self.dock_on(requests.iter().copied());
        }
        self.through_units(|own| {
            own.dock_on(requests.iter().map(|request| ShellDockRequestV1 {
                body_h: super::scale::to_units(request.body_h),
                ..*request
            }))
        })
    }

    /// `with_dock` in this layout's own measure.
    fn dock_on(mut self, requests: impl IntoIterator<Item = ShellDockRequestV1>) -> Self {
        self.dock = [None; SHELL_DOCK_SLOTS];
        if self.side.is_empty() {
            return self;
        }
        let gap = self.theme.gap();
        let mut y = self
            .panels
            .iter()
            .flatten()
            .map(|p| p.rect.bottom() + gap)
            .max()
            .unwrap_or(self.side.y);
        for (slot, request) in self.dock.iter_mut().zip(requests) {
            let h = CARD_HEAD_H + request.body_h.max(0) + self.theme.card_pad();
            if request.body_h <= 0 || y + h > self.side.bottom() {
                continue;
            }
            *slot = Some(ShellDockV1 {
                rect: ShellRect {
                    x: self.side.x,
                    y,
                    w: self.side.w,
                    h,
                },
                title: request.title,
                held: request.held,
            });
            y += h + gap;
        }
        self
    }

    /// Where a docked client's picture lies inside its card, in this
    /// layout's measure (device pixels on a display whose scale is not one).
    pub fn dock_body(&self, card: ShellRect) -> ShellRect {
        let (pad, head) = match self.units {
            Some(_) => {
                let scale = self.pixels().scale;
                (scale.px(self.theme.card_pad()), scale.px(CARD_HEAD_H))
            }
            None => (self.theme.card_pad(), CARD_HEAD_H),
        };
        ShellRect {
            x: card.x + pad,
            y: card.y + head,
            w: (card.w - pad * 2).max(0),
            h: (card.h - head - pad).max(0),
        }
    }

    /// What a panel is called on its card and in the tray.
    pub fn panel_title(&self, kind: ShellPanelKindV1) -> &str {
        super::config::panel_title(&self.custom, kind)
    }

    pub fn panel_rect(&self, kind: ShellPanelKindV1) -> Option<ShellRect> {
        self.panels
            .iter()
            .flatten()
            .find(|p| p.kind == kind)
            .map(|p| p.rect)
    }

    /// The definition of a custom panel kind, when its slot is taken.
    pub(super) fn custom_panel(&self, kind: ShellPanelKindV1) -> Option<&ShellCustomPanelV1> {
        kind.custom_slot()
            .map(|at| &self.custom[at])
            .filter(|panel| panel.is_defined())
    }
}

/// Height of one row of captioned values in a card.
pub(super) const VALUE_ROW_H: i32 = 50;
/// Height a chart takes at the foot of a custom panel.
pub(super) const CUSTOM_CHART_H: i32 = 58;

/// Height the foot of a panel on trial takes: the buttons that end the
/// trial.
const TRIAL_FOOT_H: i32 = 38;
/// What those buttons say: the one that keeps the panel, the one that drops
/// it, and the one that has the program that asked make it better.
pub(super) const TRIAL_WORDS: [&str; 3] = ["残す", "捨てる", "直して"];

/// Height a custom panel needs, without the foot it has on trial.
fn custom_height(panel: &ShellCustomPanelV1) -> i32 {
    let chart = panel.chart.map_or(0, |_| CUSTOM_CHART_H);
    CARD_HEAD_H + panel.rows() as i32 * VALUE_ROW_H + chart
}

/// Where the buttons of the panel on trial stand, the one that keeps it
/// first. The last one is empty when no program asked for it. `None` without
/// a trial, or without room for them in the column.
pub(super) fn trial_buttons(layout: &ShellLayoutV1) -> Option<[ShellRect; 3]> {
    let kind = ShellPanelKindV1::Custom(layout.trial? as u8);
    let card = layout.panel_rect(kind)?;
    let y = card.y + custom_height(layout.custom_panel(kind)?);
    if y + TRIAL_FOOT_H > card.bottom() {
        return None;
    }
    let (th, h) = (&layout.theme, 26);
    let mut right = card.right() - th.card_pad();
    let mut seat = |label| {
        let w = super::widgets::button_width(th, label);
        right -= w + 8;
        ShellRect {
            x: right + 8,
            y: y + 2,
            w,
            h,
        }
    };
    let mut seats = TRIAL_WORDS.map(&mut seat);
    if layout.trial_by.is_empty() {
        seats[2] = ShellRect::default();
    }
    Some(seats)
}

/// Height each panel needs. Fixed by the composition so that live values
/// never move a panel. `None` for a custom panel whose slot is free.
pub(super) fn panel_height(kind: ShellPanelKindV1, cfg: &ShellConfigV1) -> Option<i32> {
    Some(match kind {
        ShellPanelKindV1::Frame => 176,
        ShellPanelKindV1::Services => {
            CARD_HEAD_H + super::panels::SERVICE_COUNT as i32 * super::panels::SERVICE_ROW_H + 8
        }
        ShellPanelKindV1::Start => {
            CARD_HEAD_H + super::start::START_ROWS as i32 * super::start::START_ROW_H + 8
        }
        ShellPanelKindV1::Keys => {
            CARD_HEAD_H + super::keys::PANEL_ROWS as i32 * super::keys::PANEL_ROW_H + 8
        }
        // Captioned values with a strip of dots under them.
        ShellPanelKindV1::Leases | ShellPanelKindV1::Counters => {
            84 + super::panels::METER_ROWS * super::dots::PITCH + 8
        }
        ShellPanelKindV1::Windows => {
            CARD_HEAD_H + super::panels::WINDOW_ROWS as i32 * super::panels::ROW_H + 8
        }
        ShellPanelKindV1::Startup => {
            CARD_HEAD_H
                + super::panels::STARTUP_ROWS as i32 * super::panels::STARTUP_ROW_H
                + super::panels::STARTUP_EVENTS_H
                + 10
        }
        ShellPanelKindV1::Custom(_) => custom_height(cfg.custom_panel(kind)?),
    })
}

/// The smallest pane a tile is given.
const PANE_MIN_W: i32 = 200;
const PANE_MIN_H: i32 = 140;
/// Between a sheet on a desk and the edges of the surface.
const DESK_MARGIN: i32 = 18;

/// The terminal's text grid inside a work area, `top` below its upper edge
/// and `inset` in from its sides: a whole number of cells, its top on a
/// cell row of the surface. `None` when the area is too small for a
/// terminal.
fn term_grid(
    area: ShellRect,
    top: i32,
    inset: i32,
    bottom: i32,
    cell_w: i32,
    cell_h: i32,
    min_cols: i32,
) -> Option<ShellRect> {
    let x = area.x + inset;
    let y = (area.y + top + cell_h - 1) / cell_h * cell_h;
    let cols = (area.w - inset * 2) / cell_w;
    let rows = (area.bottom() - bottom - y) / cell_h;
    if cols < min_cols || rows < TERM_MIN_ROWS {
        return None;
    }
    Some(ShellRect {
        x,
        y,
        w: cols * cell_w,
        h: rows * cell_h,
    })
}

fn side_width(w: i32, percent: u8) -> i32 {
    (w * percent as i32 / 100).clamp(300, 380)
}

/// Lays the shell out on a `w` x `h` surface. `console` says whether the
/// terminal is shown inside the work area; `cell_w` x `cell_h` is its text
/// cell. Returns `None` when the surface is too small.
pub fn shell_layout(
    w: usize,
    h: usize,
    cfg: &ShellConfigV1,
    console: bool,
    cell_w: usize,
    cell_h: usize,
) -> Option<ShellLayoutV1> {
    // The room the shell needs is counted in its own units.
    if (shell_scale().units_in(w.min(u32::MAX as usize) as u32) as usize) < SHELL_MIN_W {
        return None;
    }
    shell_viewport_layout(w, h, cfg, console, cell_w, cell_h)
}

/// A resizable display keeps its terminal and rail when the side column cannot
/// fit. The saved composition returns as soon as the display has room again.
pub fn shell_viewport_layout(
    w: usize,
    h: usize,
    cfg: &ShellConfigV1,
    console: bool,
    cell_w: usize,
    cell_h: usize,
) -> Option<ShellLayoutV1> {
    let scale = shell_scale();
    if scale.is_one() {
        return units_layout(w, h, cfg, console, cell_w, cell_h);
    }
    // The surface and the cell come in device pixels. The shell is laid out
    // on the units the surface holds, with the cell those pixels stand for,
    // and handed back in pixels.
    let map = Pixels::of(scale, w, h);
    let clamp = |v: usize| v.min(i32::MAX as usize) as i32;
    let cell_units = |px: usize| scale.units_nearest(clamp(px)).max(0) as usize;
    let own = units_layout(
        map.units.0 as usize,
        map.units.1 as usize,
        cfg,
        console,
        cell_units(cell_w),
        cell_units(cell_h),
    )?;
    Some(own.in_pixels(map, (clamp(cell_w), clamp(cell_h)), 0))
}

/// `shell_viewport_layout` on a surface measured in the shell's own units.
fn units_layout(
    w: usize,
    h: usize,
    cfg: &ShellConfigV1,
    console: bool,
    cell_w: usize,
    cell_h: usize,
) -> Option<ShellLayoutV1> {
    let compact;
    let cfg = if w < SHELL_MIN_W {
        // Without the column there is nothing its tools could act on: the
        // bar keeps the others.
        compact = [ShellToolV1::Side, ShellToolV1::Edit]
            .into_iter()
            .fold(cfg.with_side(ShellSideV1::Hidden), |cfg, tool| {
                cfg.with_tool(tool, false).unwrap_or(cfg)
            });
        &compact
    } else {
        cfg
    };
    if h < SHELL_MIN_H || cell_w == 0 || cell_h == 0 {
        return None;
    }
    let (w, h) = (
        w.min(i32::MAX as usize) as i32,
        h.min(i32::MAX as usize) as i32,
    );
    let (cell_w, cell_h) = (
        cell_w.min(i32::MAX as usize) as i32,
        cell_h.min(i32::MAX as usize) as i32,
    );
    let (pad, gap) = (cfg.theme.pad(), cfg.theme.gap());
    // The bars have no ground of their own: what stands in them keeps its
    // distance to the cards already.
    let (body_y, body_bottom) = (TOP_H, h - STATUS_H);
    let side_w = side_width(w, cfg.theme.side_percent);
    // The rail takes its width from the left; everything else moves over.
    let left = if cfg.rail { RAIL_W } else { pad };
    let (main_x, main_w, side_x) = match cfg.side {
        ShellSideV1::Right => (left, w - left - pad - side_w - gap, w - pad - side_w),
        ShellSideV1::Left => (left + side_w + gap, w - left - pad - side_w - gap, left),
        ShellSideV1::Hidden => (left, w - left - pad, 0),
    };
    let main = ShellRect {
        x: main_x,
        y: body_y,
        w: main_w,
        h: body_bottom - body_y,
    };
    let term = if console {
        Some(term_grid(
            main,
            TERM_HEAD_H,
            cfg.theme.card_pad(),
            TERM_INSET_BOTTOM,
            cell_w,
            cell_h,
            if w < SHELL_MIN_W as i32 {
                16
            } else {
                TERM_MIN_COLS
            },
        )?)
    } else {
        None
    };
    let trial = cfg.trial.map(|trial| trial.slot());
    let place = |foot: i32| {
        let mut panels = [None; SHELL_PANEL_KIND_COUNT];
        let mut y = body_y;
        for (i, slot) in cfg.panels.iter().enumerate() {
            let Some(mut height) = panel_height(slot.kind, cfg) else {
                continue;
            };
            if trial.is_some() && trial == slot.kind.custom_slot() {
                height += foot;
            }
            if !slot.enabled || y + height > body_bottom {
                continue;
            }
            panels[i] = Some(ShellPanelPlacementV1 {
                kind: slot.kind,
                rect: ShellRect {
                    x: side_x,
                    y,
                    w: side_w,
                    h: height,
                },
            });
            y += height + gap;
        }
        panels
    };
    let mut panels = [None; SHELL_PANEL_KIND_COUNT];
    if cfg.side != ShellSideV1::Hidden {
        // The buttons of a trial take no other panel's place.
        panels = place(0);
        let with_foot = place(TRIAL_FOOT_H);
        let placed = |panels: &[Option<_>; SHELL_PANEL_KIND_COUNT]| {
            core::array::from_fn::<_, SHELL_PANEL_KIND_COUNT, _>(|at| panels[at].is_some())
        };
        if placed(&with_foot) == placed(&panels) {
            panels = with_foot;
        }
    }
    let mut tray = [None; SHELL_PANEL_KIND_COUNT];
    let hidden = cfg
        .panels
        .iter()
        .filter(|slot| !slot.enabled && panel_height(slot.kind, cfg).is_some());
    for (entry, slot) in tray.iter_mut().zip(hidden) {
        *entry = Some(slot.kind);
    }
    Some(ShellLayoutV1 {
        w,
        h,
        cinema: false,
        desk: None,
        top: ShellRect {
            x: 0,
            y: 0,
            w,
            h: TOP_H,
        },
        status: ShellRect {
            x: 0,
            y: h - STATUS_H,
            w,
            h: STATUS_H,
        },
        main,
        term,
        area: main,
        panes: [None; SHELL_MAX_PANES],
        dividers: [None; SHELL_MAX_PANES - 1],
        cell: (cell_w, cell_h),
        chrome: ShellChromeV1::NONE,
        mac: super::mac::SHELL_MAC_LANE && cfg.ai.badges,
        side: if cfg.side == ShellSideV1::Hidden {
            ShellRect::EMPTY
        } else {
            ShellRect {
                x: side_x,
                y: body_y,
                w: side_w,
                h: body_bottom - body_y,
            }
        },
        rail: ShellRect {
            x: 0,
            y: TOP_H,
            w: if cfg.rail { RAIL_W } else { 0 },
            h: h - TOP_H - STATUS_H,
        },
        view: ShellViewV1::Terminal,
        light: cfg.light,
        glows: cfg.glows(),
        accent: cfg.accent(),
        theme: cfg.theme,
        tools: cfg.tools,
        motion: cfg.motion,
        mark: cfg.mark,
        panels,
        custom: cfg.custom,
        trial,
        trial_by: cfg
            .trial
            .and_then(|trial| trial.by())
            .map_or(ShellNameV1::EMPTY, |by| by.name),
        apps: cfg.apps.map(|app| app.title),
        utc_offset_min: cfg.utc_offset_min,
        tray,
        units: None,
        dock: [None; SHELL_DOCK_SLOTS],
    })
}

/// Where the status bar leaves room for a control of the display's host.
/// Only a compact display has such a place: its bar has no room for the
/// uptime, and the host's control (the browser page's launcher) stands at
/// the right end instead of over the bar's own words. Empty otherwise.
pub fn shell_status_host_slot(layout: &ShellLayoutV1) -> ShellRect {
    if !layout.is_compact() {
        return ShellRect::EMPTY;
    }
    if layout.units.is_some() {
        return layout.placed(shell_status_host_slot(&layout.in_units()));
    }
    ShellRect {
        x: layout.status.right() - HOST_SLOT_W,
        y: layout.status.y + 1,
        w: HOST_SLOT_W,
        h: layout.status.h - 1,
    }
}

/// True when going from `from` to `to` moves a part of the shell: the work
/// area, the column or a panel. A change of look alone moves nothing.
pub fn shell_layout_slides(from: &ShellLayoutV1, to: &ShellLayoutV1) -> bool {
    from.w == to.w
        && from.h == to.h
        && from.view == to.view
        && (from.main != to.main || from.side != to.side || from.panels != to.panels)
}

/// The parts of the surface a move from `from` to `to` can change, as up
/// to two rectangles (an unused one is empty). While the work area stays
/// where it is, only the column's strip and the status bar change; a move
/// of the work area changes everything.
pub fn shell_slide_cover(from: &ShellLayoutV1, to: &ShellLayoutV1) -> [ShellRect; 2] {
    if to.units.is_some() {
        return shell_slide_cover(&from.in_units(), &to.in_units()).map(|r| to.placed(r));
    }
    let all = ShellRect {
        x: 0,
        y: 0,
        w: to.w,
        h: to.h,
    };
    // Only panel placements and the tray stay inside the narrow cover.
    // A simultaneous change to any other field needs its own chrome repainted.
    let panels_only = ShellLayoutV1 {
        panels: to.panels,
        tray: to.tray,
        ..*from
    };
    if panels_only != *to || to.side.is_empty() {
        return [all, ShellRect::EMPTY];
    }
    // Light and cards reach a little past the column towards the work area.
    let reach = to.theme.gap() + to.theme.radius() + 2;
    let on_the_left = to.side.x < to.main.x;
    let (x0, x1) = if on_the_left {
        (0, (to.side.right() + reach).min(to.w))
    } else {
        ((to.side.x - reach).max(0), to.w)
    };
    [
        ShellRect {
            x: x0,
            y: to.top.bottom(),
            w: x1 - x0,
            h: to.status.y - to.top.bottom(),
        },
        to.status,
    ]
}

fn rect_between(a: ShellRect, b: ShellRect, t: f32) -> ShellRect {
    let mix = |a: i32, b: i32| a + libm::roundf((b - a) as f32 * t) as i32;
    ShellRect {
        x: mix(a.x, b.x),
        y: mix(a.y, b.y),
        w: mix(a.w, b.w),
        h: mix(a.h, b.h),
    }
}

/// The layout a frame shows on the way from `from` (`t` = 0) to `to`
/// (`t` = 1). Parts in both move in a straight line. A panel only one of
/// them has comes in from, or leaves over, the edge of the surface its
/// column is nearest to; so does the column itself when it is hidden or
/// shown. Everything that is not a place (the look, the light, the tools,
/// the tray) is `to`'s from the first frame. At `t >= 1` this is `to`.
pub fn shell_layout_between(from: &ShellLayoutV1, to: &ShellLayoutV1, t: f32) -> ShellLayoutV1 {
    if t >= 1.0 || from.w != to.w || from.h != to.h {
        return *to;
    }
    if to.units.is_some() {
        // The parts move in the shell's own units, like everything it draws.
        let between = shell_layout_between(&from.in_units(), &to.in_units(), t);
        return between.in_pixels(to.pixels(), to.cell, to.chrome.title_h);
    }
    let t = t.max(0.0);
    // Where a rectangle of the column waits while it is off the surface.
    let offstage = |on: ShellRect| ShellRect {
        x: if on.x * 2 + on.w < to.w {
            -on.w - 8
        } else {
            to.w + 8
        },
        ..on
    };
    let side = match (from.side.is_empty(), to.side.is_empty()) {
        (false, false) => rect_between(from.side, to.side, t),
        (false, true) => rect_between(from.side, offstage(from.side), t),
        (true, false) => rect_between(offstage(to.side), to.side, t),
        (true, true) => ShellRect::EMPTY,
    };
    let mut out = *to;
    out.main = rect_between(from.main, to.main, t);
    out.side = side;
    out.term = match (from.term, to.term) {
        (Some(a), Some(b)) => Some(rect_between(a, b, t)),
        _ => to.term,
    };
    let was = |kind: ShellPanelKindV1| from.panel_rect(kind);
    for placement in out.panels.iter_mut().flatten() {
        let start = was(placement.kind).unwrap_or_else(|| offstage(placement.rect));
        placement.rect = rect_between(start, placement.rect, t);
    }
    // Panels that leave take the slots nothing is placed in. A custom panel
    // whose definition is gone has nothing to draw and leaves at once.
    let leaving = from.panels.iter().flatten().filter(|p| {
        to.panel_rect(p.kind).is_none()
            && (p.kind.custom_slot().is_none() || to.custom_panel(p.kind).is_some())
    });
    let mut free = [false; SHELL_PANEL_KIND_COUNT];
    for (at, slot) in out.panels.iter().enumerate() {
        free[at] = slot.is_none();
    }
    let mut slots = (0..SHELL_PANEL_KIND_COUNT).filter(|at| free[*at]);
    for placement in leaving {
        let Some(at) = slots.next() else {
            break;
        };
        out.panels[at] = Some(ShellPanelPlacementV1 {
            kind: placement.kind,
            rect: rect_between(placement.rect, offstage(placement.rect), t),
        });
    }
    out
}
