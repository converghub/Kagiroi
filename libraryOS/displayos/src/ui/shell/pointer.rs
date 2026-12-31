//! What the pointer can reach on the shell: the tools in the top bar, the
//! headers of the panels and, while the panels are being edited, a button on
//! each card and the tray of hidden panels in the status bar.
//!
//! Hit testing and the effect of a click are pure functions of the layout
//! and the composition, and the value layers draw from the same rectangles,
//! so what is shown and what reacts cannot drift apart.

use super::config::{
    SHELL_PANEL_KIND_COUNT, ShellConfigV1, ShellLightV1, ShellPanelKindV1, ShellSideV1,
};
use super::layout::{CARD_HEAD_H, ShellLayoutV1, ShellRect, TOP_H};
use super::mac;
use super::paint;
use super::palette::{self, ShellFocusV1, ShellOutcomeV1, ShellPaletteV1};
use super::panels;
use super::panes::{ShellPaneV1, ShellPanesV1, ShellSplitSideV1};
use super::snapshot::{ShellSnapshotV1, ShellTermLinesV1};
use super::start::{self, ShellOpenV1};
use super::theme::ShellThemeV1;
use super::views;
pub(super) use super::widgets::Touch;

/// Distance of the outermost parts of the bars from the surface edge.
pub(super) const EDGE: i32 = 14;
/// Side of a tool button in the top bar.
pub(super) const TOOL: i32 = 28;
const TOOL_GAP: i32 = 2;
/// The part of a card, from its top, that starts a drag.
const HEADER_GRAB_H: i32 = 32;
const HIDE: i32 = 22;

/// What the status bar says while the panels are being edited.
pub(super) const TRAY_LABEL: &str = "パネルを編集中";
pub(super) const TRAY_HINT: &str = "見出しをつかんで動かす";
pub(super) const TRAY_LABEL_PX: u16 = 12;
pub(super) const TRAY_CHIP_PX: u16 = 11;
const TRAY_CHIP_H: i32 = 20;
/// Room a chip gives its plus sign and its ends.
pub(super) const TRAY_CHIP_LEAD: i32 = 24;
const TRAY_CHIP_TAIL: i32 = 10;
const TRAY_CHIP_GAP: i32 = 6;
/// The tray leaves this much of the bar's right end to the hint.
const TRAY_RESERVE: i32 = 190;

/// A button in the top bar. Which tools the bar shows, and in which order,
/// is the composition's (`tools = light, side, edit`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellToolV1 {
    /// Steps to the next light.
    Light,
    /// Moves the panel column: right, left, hidden.
    Side,
    /// Starts and ends editing of the panels.
    Edit,
    /// Switches the motion of changed values on and off.
    Motion,
    /// Steps to the next look, keeping the tokens the user overrode.
    Theme,
    /// Opens and closes the command palette.
    Palette,
}

impl ShellToolV1 {
    pub const ALL: [Self; 6] = [
        Self::Light,
        Self::Side,
        Self::Edit,
        Self::Motion,
        Self::Theme,
        Self::Palette,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Side => "side",
            Self::Edit => "edit",
            Self::Motion => "motion",
            Self::Theme => "theme",
            Self::Palette => "palette",
        }
    }

    /// What a person is told it does.
    pub const fn said(self) -> &'static str {
        match self {
            Self::Light => "光",
            Self::Side => "側列",
            Self::Edit => "パネルの編集",
            Self::Motion => "動き",
            Self::Theme => "見た目",
            Self::Palette => "検索",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.name() == name)
    }
}

/// What the work area shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellViewV1 {
    /// The terminal.
    #[default]
    Terminal,
    /// The open windows, to pick one.
    Windows,
    /// The system's measurements, large.
    System,
    /// A tile: the work area is given to a window that fills it, and the
    /// shell draws only the area's ground there. Not one of the views the
    /// user picks; it follows the tiles.
    Tile,
    /// The processes that exist.
    Processes,
    Task,
    #[cfg(all(
        debug_assertions,
        feature = "reader-restart",
        not(target_arch = "wasm32")
    ))]
    Reader,
    /// The settings of the composition, changed in place.
    Settings,
    /// What arrived for this desktop, what runs, and where it can go back to.
    Updates,
    /// The parts with their sample data, in every state. Not one of the
    /// views on the rail: the command and the palette open it.
    Parts,
    /// The spatial work area on the same desktop.
    City,
    /// The home of a desk: the sky by the hour over a sea, and the clock.
    /// Windows lie on it. Only a desk has one (`ShellUiV1::desk`).
    Home,
}

impl ShellViewV1 {
    /// The views of the rail. The browser's desktop has no package store.
    #[cfg(not(target_arch = "wasm32"))]
    pub const ALL: [Self; 6] = [
        Self::Terminal,
        Self::Windows,
        Self::System,
        Self::Processes,
        Self::Updates,
        Self::Settings,
    ];
    #[cfg(target_arch = "wasm32")]
    pub const ALL: [Self; 5] = [
        Self::Terminal,
        Self::Windows,
        Self::System,
        Self::Processes,
        Self::Settings,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Windows => "windows",
            Self::System => "system",
            Self::Tile => "tile",
            Self::Processes => "processes",
            Self::Task => "task",
            #[cfg(all(
                debug_assertions,
                feature = "reader-restart",
                not(target_arch = "wasm32")
            ))]
            Self::Reader => "reader",
            Self::Settings => "settings",
            Self::Updates => "updates",
            Self::Parts => "parts",
            Self::City => "city",
            Self::Home => "home",
        }
    }

    /// True for a view that draws its own content over the whole work area.
    /// A floating window would lie over what was asked for, so it steps
    /// aside until the terminal or a tile is shown again.
    pub const fn fills_work_area(self) -> bool {
        !matches!(self, Self::Terminal | Self::Tile | Self::Home)
    }

    /// The view called `name`: one of the rail's, the task view or the
    /// parts view.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .chain([Self::Task, Self::Parts, Self::City, Self::Home])
            .find(|view| view.name() == name)
    }
}

/// The part of the shell under a point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellHitV1 {
    #[default]
    None,
    Tool(ShellToolV1),
    /// A sign of a desk's bar.
    Sign(super::bar::ShellBarSignV1),
    /// The header of a placed panel, where a drag starts.
    Header(ShellPanelKindV1),
    /// The rest of a placed panel. Nothing starts here; a drag can end here.
    Card(ShellPanelKindV1),
    /// The button that hides a panel. Only while editing.
    Hide(ShellPanelKindV1),
    /// A button at the foot of the panel being tried out: it ends the trial
    /// and keeps the panel, or drops it.
    Trial(ShellPanelKindV1, bool),
    /// The one beside them: the program that asked is to make it better.
    Fix(ShellPanelKindV1),
    /// The tray entry that brings a hidden panel back. Only while editing.
    Show(ShellPanelKindV1),
    /// A button of the rail that changes what the work area shows.
    View(ShellViewV1),
    /// The sign at the top right of a desk's page: it closes the page.
    Leave,
    Spatial(super::spatial::Action),
    Task(super::task::TaskAction),
    #[cfg(all(
        debug_assertions,
        feature = "reader-restart",
        not(target_arch = "wasm32")
    ))]
    Reader(super::reader_model::Press),
    /// The rail's button that starts and ends editing of the panels.
    Customize,
    /// The terminal tab (None) or a tab bound to a window id.
    Tab(Option<u16>),
    /// The close mark at the right end of a window's tab.
    TabClose(u16),
    /// The plus after the last tab: it opens a window.
    NewTab,
    /// The status bar while a window's tab is carried: letting the tab go
    /// here closes its window.
    CloseBand,
    /// A pane of the work area while a tab is carried over it (pane 0 is
    /// the whole area while it is not split): near an edge what the tab
    /// names becomes a new pane on that side, in the middle (`None`) it
    /// takes the pane's place.
    Zone {
        pane: u8,
        side: Option<ShellSplitSideV1>,
    },
    /// The gap between two panes, by its split: the boundary can be
    /// picked up here.
    Divider(u8),
    /// The work area while a boundary is carried: where it would lie, as
    /// the share of the first part in thousandths.
    DividerAt(u8, u16),
    /// The terminal's scrollbar, while lines are kept above its grid:
    /// pressed, it shows the lines at that height.
    Scroll,
    /// The surface while the scrollbar is held: how many lines back from
    /// the newest the terminal shows at the pointer's height.
    ScrollTo(u16),
    /// What the Mac recorded, in the top bar or in the bottom bar: a click
    /// opens the copy.
    Mac,
    /// A card of the windows view: a window by its stable id, or the
    /// terminal (`None`).
    WindowCard(Option<u16>),
    /// An entry of the open palette, by its row.
    PaletteRow(u8),
    /// The palette's sheet outside its entries. Nothing acts here.
    Sheet,
    /// Everything outside the open palette: a click here closes it.
    Scrim,
    /// The notices' part of the status bar: a click opens the messages.
    Notices,
    /// A row of the Start panel, by what it opens.
    Open(ShellOpenV1),
    /// A section of the settings view, by its place in the list.
    SettingsSection(u8),
    /// A setting that what is typed there names, by its place among them.
    SettingsFound(u8),
    /// A row of the settings view's section, by its place.
    SettingsRow(u8),
    /// An option of a row in the settings view, by its place among them; the
    /// button of a row that does something is its first.
    SettingsPick(u8, u8),
    /// An arrow of a choice in the settings view: its row, and whether it
    /// steps on (else back).
    SettingsStep(u8, bool),
    /// A button of the settings view itself.
    SettingsButton(super::settings::ShellSettingsButtonV1),
    /// A part of the updates view.
    Updates(super::updates::ShellUpdatesPressV1),
    /// What leads to a page of the system's sheet.
    SystemPage(super::system::ShellSystemPageV1),
    /// A second on the dial of its overview: under the pointer it says how
    /// busy the machine was then.
    SystemSecond(u8),
    /// A group's tab in the parts view, by its place (0: every part).
    PartsTab(u8),
    /// The parts view's button that shows every sample again.
    PartsReplay,
    /// A part's row in the parts view, by the part's place among all
    /// parts, and which of its cells (`u8::MAX`: its name).
    PartsCell(u16, u8),
    /// A control of a sample to try in the parts view: the part, by its
    /// place among all parts, and the control.
    PartsControl(u16, u8),
}

impl ShellHitV1 {
    /// The placed panel this part belongs to.
    pub const fn panel(self) -> Option<ShellPanelKindV1> {
        match self {
            Self::Header(kind)
            | Self::Card(kind)
            | Self::Hide(kind)
            | Self::Trial(kind, _)
            | Self::Fix(kind) => Some(kind),
            #[cfg(all(
                debug_assertions,
                feature = "reader-restart",
                not(target_arch = "wasm32")
            ))]
            Self::Reader(_) => None,
            Self::None
            | Self::Tool(_)
            | Self::Sign(_)
            | Self::Show(_)
            | Self::View(_)
            | Self::Leave
            | Self::Spatial(_)
            | Self::Customize
            | Self::Tab(_)
            | Self::TabClose(_)
            | Self::NewTab
            | Self::CloseBand
            | Self::Zone { .. }
            | Self::Divider(_)
            | Self::DividerAt(..)
            | Self::Scroll
            | Self::ScrollTo(_)
            | Self::Mac
            | Self::WindowCard(_)
            | Self::PaletteRow(_)
            | Self::Sheet
            | Self::Scrim
            | Self::Notices
            | Self::Task(_)
            | Self::Open(_)
            | Self::SettingsSection(_)
            | Self::SettingsFound(_)
            | Self::SettingsRow(_)
            | Self::SettingsPick(..)
            | Self::SettingsStep(..)
            | Self::SettingsButton(_)
            | Self::Updates(_)
            | Self::SystemPage(_)
            | Self::SystemSecond(_)
            | Self::PartsTab(_)
            | Self::PartsReplay
            | Self::PartsCell(..)
            | Self::PartsControl(..) => None,
        }
    }

    /// True for a part that acts when it is pressed and released.
    pub const fn is_button(self) -> bool {
        #[cfg(all(
            debug_assertions,
            feature = "reader-restart",
            not(target_arch = "wasm32")
        ))]
        if matches!(self, Self::Reader(_)) {
            return true;
        }
        matches!(
            self,
            Self::Tool(_)
                | Self::Sign(_)
                | Self::Hide(_)
                | Self::Trial(..)
                | Self::Fix(_)
                | Self::Show(_)
                | Self::View(_)
                | Self::Leave
                | Self::Spatial(_)
                | Self::Task(_)
                | Self::Customize
                | Self::Tab(_)
                | Self::TabClose(_)
                | Self::NewTab
                | Self::Mac
                | Self::WindowCard(_)
                | Self::PaletteRow(_)
                | Self::Scrim
                | Self::Notices
                | Self::Open(_)
                | Self::SettingsSection(_)
                | Self::SettingsFound(_)
                | Self::SettingsRow(_)
                | Self::SettingsPick(..)
                | Self::SettingsStep(..)
                | Self::SettingsButton(_)
                | Self::Updates(_)
                | Self::SystemPage(_)
                | Self::PartsTab(_)
                | Self::PartsReplay
                | Self::PartsCell(..)
                | Self::PartsControl(..)
        )
    }
}

/// Where the pointer is on the shell and what it holds. Part of the snapshot,
/// so the regions that show it are redrawn like any other changed value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShellUiV1 {
    pub hover: ShellHitV1,
    /// The part the button went down on, until it comes up.
    pub pressed: ShellHitV1,
    /// The panels are being edited.
    pub edit: bool,
    /// The command palette, while it is open.
    pub palette: Option<ShellPaletteV1>,
    /// What the work area shows.
    pub view: ShellViewV1,
    /// The shell is a desk: a home with a dock, where programs open without
    /// the terminal. Else it is the bench: the terminal among its panels.
    pub desk: bool,
    pub spatial: super::spatial::Navigation,
    pub task: super::task::TaskPage,
    /// Where and when the button last went down: a wave spreads from there
    /// through the dots around it.
    pub ripple: Option<ShellPressV1>,
    /// The work area split into panes; `None` while it is one.
    pub panes: Option<ShellPanesV1>,
    /// The settings view's state, while it is shown.
    pub settings: Option<super::settings::ShellSettingsV1>,
    pub updates: super::updates::ShellUpdatesUiV1,
    /// What a desk's bar shows of the pointer.
    pub bar: super::bar::ShellBarUiV1,
    /// Which page of the system's sheet is shown, and since when.
    pub system: super::system::ShellSystemUiV1,
    /// The last thing that happened to a panel's grip and when, while
    /// motion is on: what its dots move from (`shell_grip_moment`).
    pub grip: Option<ShellGripMomentV1>,
    /// The wash of the chosen row sliding to its new row, while motion is
    /// on (`shell_chosen_moment`).
    pub slide: Option<ShellSlideV1>,
    /// The parts view's state, while it is shown.
    pub parts: Option<super::parts::ShellPartsV1>,
}

/// The wash of a chosen row on its way from where it stood: it reaches the
/// new row `motion::TOUCH_MS` after `at_ms`. `now_ms` is the time the shell
/// is drawn at, set by the caller at every step while it slides
/// (`shell_slide_ticked`), so that the drawing needs no clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellSlideV1 {
    pub from: ShellRect,
    pub at_ms: u64,
    pub now_ms: u64,
}

/// Where the chosen row of the list the keyboard is in stands, with the
/// list it is in: the palette's (1) or the settings view's (2). `None`
/// without such a row.
fn chosen_place(layout: &ShellLayoutV1, ui: &ShellUiV1) -> Option<(u8, ShellRect)> {
    if let Some(palette) = ui.palette {
        return super::palette::chosen_rect(layout, &palette).map(|r| (1, r));
    }
    if ui.view == ShellViewV1::Settings
        && let Some(open) = ui.settings
    {
        return super::settings::chosen_rect(layout, &open).map(|r| (2, r));
    }
    None
}

/// Where the chosen row of the palette or the settings view stands, and
/// where its wash is drawn now: they differ while it slides.
pub fn shell_chosen_row(layout: &ShellLayoutV1, ui: &ShellUiV1) -> Option<(ShellRect, ShellRect)> {
    let map = layout.pixels();
    chosen_place(&layout.in_units(), ui)
        .map(|(_, r)| (map.place(r), map.place(chosen_drawn(ui, r))))
}

/// `after`, with the wash of its chosen row set to slide from where it
/// stood in `before` when the choice moved within one list. With motion
/// off (`moves` false) nothing slides: the wash is at its row at once.
pub fn shell_chosen_moment(
    layout: &ShellLayoutV1,
    before: &ShellUiV1,
    mut after: ShellUiV1,
    now_ms: u64,
    moves: bool,
) -> ShellUiV1 {
    // Where the wash slides from is kept in the shell's own units.
    let layout = &layout.in_units();
    let (was, now) = (chosen_place(layout, before), chosen_place(layout, &after));
    after.slide = match (was, now) {
        (Some((list, from)), Some((same, to))) if moves && list == same && from != to => {
            // From where the wash stands now, should it still be on its way.
            let from = match before.slide {
                Some(slide) => super::widgets::chosen_slide(
                    slide.from,
                    from,
                    now_ms.saturating_sub(slide.at_ms),
                    true,
                ),
                None => from,
            };
            Some(ShellSlideV1 {
                from,
                at_ms: now_ms,
                now_ms,
            })
        }
        (Some(_), Some(_)) if moves && was == now => after.slide,
        _ => None,
    };
    after
}

/// True while a chosen row's wash is still on its way at `now_ms`.
pub fn shell_chosen_sliding(ui: &ShellUiV1, now_ms: u64) -> bool {
    ui.slide
        .is_some_and(|slide| now_ms.saturating_sub(slide.at_ms) < super::motion::TOUCH_MS)
}

/// `ui` drawn at `now_ms`: the wash moves on, and is done once it arrived.
pub fn shell_slide_ticked(mut ui: ShellUiV1, now_ms: u64) -> ShellUiV1 {
    ui.slide = ui
        .slide
        .filter(|slide| now_ms.saturating_sub(slide.at_ms) < super::motion::TOUCH_MS)
        .map(|slide| ShellSlideV1 { now_ms, ..slide });
    ui
}

/// Where the wash of the chosen row at `to` is drawn in `ui`.
pub(super) fn chosen_drawn(ui: &ShellUiV1, to: ShellRect) -> ShellRect {
    match ui.slide {
        Some(slide) => super::widgets::chosen_slide(
            slide.from,
            to,
            slide.now_ms.saturating_sub(slide.at_ms),
            true,
        ),
        None => to,
    }
}

/// What happened to a panel's grip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellGripPhaseV1 {
    /// The pointer came over the header: the dots brighten and part.
    Near,
    /// The header was picked up: the dots close and take the accent.
    Carry,
    /// The panel was let go: it settles and its dots light row by row.
    Landed,
}

/// When a panel's grip changed, on the motion clock
/// (`ShellSnapshotV1::anim_ms`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellGripMomentV1 {
    pub kind: ShellPanelKindV1,
    pub phase: ShellGripPhaseV1,
    pub at_ms: u64,
}

impl ShellGripPhaseV1 {
    /// How long what this phase starts takes.
    pub const fn length_ms(self) -> u64 {
        match self {
            Self::Near | Self::Carry => super::motion::TOUCH_MS,
            Self::Landed => super::widgets::GRIP_LAND_MS,
        }
    }
}

/// `after`, with what happened to a grip between `before` and it stamped
/// at `now_ms`: a header picked up, a panel let go, the pointer come over
/// a header. With motion off (`moves` false) nothing is stamped and the
/// grips show their final look at once.
pub fn shell_grip_moment(
    before: &ShellUiV1,
    mut after: ShellUiV1,
    now_ms: u64,
    moves: bool,
) -> ShellUiV1 {
    if !moves {
        after.grip = None;
        return after;
    }
    let at_ms = now_ms.max(1);
    let stamp = |kind, phase| Some(ShellGripMomentV1 { kind, phase, at_ms });
    let held = |ui: &ShellUiV1| match ui.pressed {
        ShellHitV1::Header(kind) => Some(kind),
        _ => None,
    };
    let near = |ui: &ShellUiV1| match (ui.pressed, ui.hover) {
        (ShellHitV1::None, ShellHitV1::Header(kind)) => Some(kind),
        _ => None,
    };
    match (held(before), held(&after)) {
        (_, Some(kind)) if held(before) != Some(kind) => {
            after.grip = stamp(kind, ShellGripPhaseV1::Carry);
        }
        (Some(kind), None) => after.grip = stamp(kind, ShellGripPhaseV1::Landed),
        (_, None) => {
            // Coming near does not cut short a panel that is still landing.
            let landing = after.grip.is_some_and(|g| {
                g.phase == ShellGripPhaseV1::Landed
                    && now_ms.saturating_sub(g.at_ms) < g.phase.length_ms()
            });
            if let Some(kind) = near(&after)
                && near(before) != Some(kind)
                && !landing
            {
                after.grip = stamp(kind, ShellGripPhaseV1::Near);
            }
        }
        _ => {}
    }
    after
}

/// True while a grip's change is still running at `now_ms`: the shell is
/// drawn every frame until it is over.
pub fn shell_grip_moving(ui: &ShellUiV1, now_ms: u64) -> bool {
    ui.grip
        .is_some_and(|g| now_ms >= g.at_ms && now_ms - g.at_ms < g.phase.length_ms())
}

/// A press of the button: where on the shell's surface, and when on the
/// motion clock (`ShellSnapshotV1::anim_ms`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellPressV1 {
    pub x: i16,
    pub y: i16,
    pub at_ms: u64,
    /// It was on the sea of a desk's home.
    pub sea: bool,
}

impl ShellPressV1 {
    /// Whether the wave from it still runs, or its last frame is due.
    pub fn runs(&self, now_ms: u64) -> bool {
        let lasts = if self.sea {
            super::home::WAVE_MS
        } else {
            panels::RIPPLE_MS
        };
        now_ms.saturating_sub(self.at_ms) < lasts + 100
    }

    /// A gap in the panel column isn't an action, but a wave can reach
    /// nearby dots from it. Keep the press in surface pixels, like real
    /// control hits. Test the propagation distance in layout units.
    pub fn ripple(
        layout: &ShellLayoutV1,
        hit: ShellHitV1,
        x: i32,
        y: i32,
        now_ms: u64,
    ) -> Option<Self> {
        if layout.cinema || x < 0 || y < 0 || x >= layout.w || y >= layout.h {
            return None;
        }
        let own = layout.pixels();
        let sea = hit == ShellHitV1::Sheet
            && super::home::on_sea(&layout.in_units(), own.unit_x(x), own.unit_y(y));
        // Nothing else on the home has dots that a wave could pass.
        if layout.desk.is_some() && layout.view == ShellViewV1::Home && !sea {
            return None;
        }
        if hit == ShellHitV1::None {
            if !layout.side.contains(x, y) {
                return None;
            }
            let map = layout.pixels();
            let (u, v) = (map.unit_x(x), map.unit_y(y));
            if !layout.in_units().panels.iter().flatten().any(|p| {
                let r = p.rect;
                let dx = (u - u.clamp(r.x, r.right())) as f32;
                let dy = (v - v.clamp(r.y, r.bottom())) as f32;
                dx * dx + dy * dy < panels::RIPPLE_REACH * panels::RIPPLE_REACH
            }) {
                return None;
            }
        }
        Some(Self {
            x: x.try_into().ok()?,
            y: y.try_into().ok()?,
            at_ms: now_ms.max(1),
            sea,
        })
    }
}

/// What a card shows of the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CardUi {
    pub(super) edit: bool,
    pub(super) hide: Touch,
    /// The buttons that keep and drop a panel on trial, and have it fixed.
    pub(super) trial: [Touch; 3],
    /// The pointer rests on the header: the card can be picked up.
    pub(super) grip: bool,
    /// The card is being carried.
    pub(super) carried: bool,
    /// Another card is carried over this one and would take its place.
    pub(super) target: bool,
}

impl ShellUiV1 {
    pub const REST: Self = Self {
        hover: ShellHitV1::None,
        pressed: ShellHitV1::None,
        edit: false,
        palette: None,
        view: ShellViewV1::Terminal,
        desk: false,
        spatial: super::spatial::Navigation::REST,
        task: super::task::TaskPage::NEW,
        ripple: None,
        panes: None,
        settings: None,
        updates: super::updates::ShellUpdatesUiV1::NEW,
        bar: super::bar::ShellBarUiV1::REST,
        system: super::system::ShellSystemUiV1::NEW,
        grip: None,
        slide: None,
        parts: None,
    };

    /// Where windows lie, and where every other view leads back to: the home
    /// of a desk, the terminal of a bench.
    pub const fn stage(&self) -> ShellViewV1 {
        if self.desk {
            ShellViewV1::Home
        } else {
            ShellViewV1::Terminal
        }
    }

    /// What a window that is gone to now lies over: the stage, or on a desk
    /// the terminal while that is shown.
    pub const fn ground(&self) -> ShellViewV1 {
        if matches!(self.view, ShellViewV1::Terminal) {
            ShellViewV1::Terminal
        } else {
            self.stage()
        }
    }

    /// On a desk the terminal is a page: the windows that were out when it
    /// was gone to lie behind it until it is left, and only what is gone to
    /// from there lies over it.
    pub fn covers_windows(&self) -> bool {
        self.view.fills_work_area() || (self.desk && self.view == ShellViewV1::Terminal)
    }

    /// Where `command` is carried out: a program with a window opens over
    /// what windows lie on, everything else prints in the terminal.
    pub(super) fn stage_of(&self, command: &super::ShellCommandV1) -> ShellViewV1 {
        if self.desk && command.opens_window() {
            self.ground()
        } else {
            ShellViewV1::Terminal
        }
    }

    pub(super) fn touch(&self, part: ShellHitV1) -> Touch {
        if self.hover != part {
            Touch::Rest
        } else if self.pressed == part {
            Touch::Pressed
        } else if self.pressed == ShellHitV1::None {
            Touch::Hover
        } else {
            Touch::Rest
        }
    }

    pub(super) fn card(&self, kind: ShellPanelKindV1) -> CardUi {
        let carried = self.pressed == ShellHitV1::Header(kind);
        let other_carried = matches!(self.pressed, ShellHitV1::Header(from) if from != kind);
        CardUi {
            edit: self.edit,
            hide: if self.edit {
                self.touch(ShellHitV1::Hide(kind))
            } else {
                Touch::Rest
            },
            trial: [0, 1, 2].map(|at| self.touch(trial_hit(kind, at))),
            grip: self.hover == ShellHitV1::Header(kind) && self.pressed == ShellHitV1::None,
            carried,
            target: other_carried && self.hover.panel() == Some(kind),
        }
    }

    /// What the tray shows of the pointer; nothing while it is not shown.
    pub(super) fn tray(&self) -> (bool, ShellHitV1, ShellHitV1) {
        let show = |hit: ShellHitV1| match hit {
            ShellHitV1::Show(_) if self.edit => hit,
            _ => ShellHitV1::None,
        };
        (self.edit, show(self.hover), show(self.pressed))
    }

    /// What the tools show of the pointer and of the states they switch.
    pub(super) fn tools(&self) -> (bool, bool, ShellHitV1, ShellHitV1) {
        let tool = |hit: ShellHitV1| match hit {
            ShellHitV1::Tool(_) => hit,
            _ => ShellHitV1::None,
        };
        (
            self.edit,
            self.palette.is_some(),
            tool(self.hover),
            tool(self.pressed),
        )
    }
}

/// The strip of tools at the right end of the top bar; empty without tools.
pub(super) fn tools_rect(layout: &ShellLayoutV1) -> ShellRect {
    let count = layout.tools.iter().flatten().count() as i32;
    let w = (count * (TOOL + TOOL_GAP) - TOOL_GAP).max(0);
    ShellRect {
        x: layout.w - EDGE - w,
        y: (TOP_H - TOOL) / 2,
        w,
        h: TOOL,
    }
}

/// The tools the bar shows, left to right, each with its button.
pub(super) fn tool_rects(
    layout: &ShellLayoutV1,
) -> impl Iterator<Item = (ShellToolV1, ShellRect)> + '_ {
    let strip = tools_rect(layout);
    layout
        .tools
        .iter()
        .flatten()
        .enumerate()
        .map(move |(at, tool)| {
            (
                *tool,
                ShellRect {
                    x: strip.x + at as i32 * (TOOL + TOOL_GAP),
                    y: strip.y,
                    w: TOOL,
                    h: TOOL,
                },
            )
        })
}

/// The button that hides a card, at the right end of its header.
pub(super) fn hide_rect(card: ShellRect) -> ShellRect {
    ShellRect {
        x: card.right() - 10 - HIDE,
        y: card.y + (CARD_HEAD_H - HIDE) / 2,
        w: HIDE,
        h: HIDE,
    }
}

/// Where the tray's label starts.
pub(super) const TRAY_LABEL_X: i32 = EDGE + 14;

/// The hidden panels as tray entries, in composition order, for as many as
/// fit before the hint.
pub(super) fn tray_chips(
    layout: &ShellLayoutV1,
) -> [Option<(ShellPanelKindV1, ShellRect)>; SHELL_PANEL_KIND_COUNT] {
    let mut out = [None; SHELL_PANEL_KIND_COUNT];
    // A compact display shows no column, so nothing is brought back to it.
    if layout.is_compact() {
        return out;
    }
    let label = layout.theme.text(TRAY_LABEL_PX, [0; 3]);
    let chip = layout.theme.text(TRAY_CHIP_PX, [0; 3]);
    let mut x = TRAY_LABEL_X + paint::measure(TRAY_LABEL, label) + 16;
    let limit = layout.w - EDGE - TRAY_RESERVE;
    let y = layout.status.y + 1 + (layout.status.h - 1 - TRAY_CHIP_H) / 2;
    for (slot, kind) in out.iter_mut().zip(layout.tray.into_iter().flatten()) {
        let w = TRAY_CHIP_LEAD + paint::measure(layout.panel_title(kind), chip) + TRAY_CHIP_TAIL;
        if x + w > limit {
            break;
        }
        *slot = Some((
            kind,
            ShellRect {
                x,
                y,
                w,
                h: TRAY_CHIP_H,
            },
        ));
        x += w + TRAY_CHIP_GAP;
    }
    out
}

/// The part of the shell at surface point (`x`, `y`), given what the
/// surface shows (`snap`): while the panels are edited there are the hide
/// buttons and the tray, and while the palette is open only the palette
/// answers.
pub fn shell_hit(layout: &ShellLayoutV1, snap: &ShellSnapshotV1, x: i32, y: i32) -> ShellHitV1 {
    // The point comes in the surface's pixels; the parts are found in units.
    let map = layout.pixels();
    hit_in_units(&layout.in_units(), snap, map.unit_x(x), map.unit_y(y))
}

fn hit_in_units(layout: &ShellLayoutV1, snap: &ShellSnapshotV1, x: i32, y: i32) -> ShellHitV1 {
    let ui = &snap.ui;
    if let Some(open) = &ui.palette {
        return palette::hit(layout, open, &snap.mac, x, y);
    }
    if layout.cinema {
        // The whole displayed scene is a return target. A palette above it
        // still owns its pointer, and hidden panels never answer a click.
        return if x >= 0 && y >= 0 && x < layout.w && y < layout.h {
            ShellHitV1::Spatial(super::spatial::Action::Cinema)
        } else {
            ShellHitV1::None
        };
    }
    let edit = ui.edit;
    // A carried tab turns the status bar into the place to close it.
    // A carried tab makes the status bar the place to close its window,
    // and each pane of the work area a place to put what it names.
    if let ShellHitV1::Tab(tab) = ui.pressed {
        if tab.is_some() && layout.status.contains(x, y) {
            return ShellHitV1::CloseBand;
        }
        if let Some((pane, room)) = layout.pane_at(x, y) {
            let (fx, fy) = (
                (x - room.x) as f32 / room.w.max(1) as f32,
                (y - room.y) as f32 / room.h.max(1) as f32,
            );
            let nearest = [
                (ShellSplitSideV1::Left, fx),
                (ShellSplitSideV1::Right, 1.0 - fx),
                (ShellSplitSideV1::Top, fy),
                (ShellSplitSideV1::Bottom, 1.0 - fy),
            ]
            .into_iter()
            .fold((ShellSplitSideV1::Left, f32::MAX), |best, next| {
                if next.1 < best.1 { next } else { best }
            });
            return ShellHitV1::Zone {
                pane,
                side: (nearest.1 < 0.27).then_some(nearest.0),
            };
        }
    }
    // A carried boundary lies wherever the pointer is over the work area.
    if let ShellHitV1::Divider(split) = ui.pressed {
        return match layout.dividers.iter().flatten().find(|d| d.split == split) {
            Some(divider) if layout.area.contains(x, y) => {
                // Only as far as every pane keeps room: the share steps
                // back towards where the boundary lies until the panes fit.
                let wanted = divider.share_at(x, y);
                let lies = divider.share_at(
                    divider.rect.x + divider.rect.w / 2,
                    divider.rect.y + divider.rect.h / 2,
                );
                let mut share = wanted;
                while share != lies
                    && !ui
                        .panes
                        .and_then(|panes| panes.with_share(split, share))
                        .is_some_and(|panes| layout.panes_fit(panes))
                {
                    share = if share > lies {
                        share.saturating_sub(10).max(lies)
                    } else {
                        (share + 10).min(lies)
                    };
                }
                ShellHitV1::DividerAt(split, share)
            }
            _ => ShellHitV1::None,
        };
    }
    // The held scrollbar follows the pointer's height wherever it is.
    if ui.pressed == ShellHitV1::Scroll {
        return ShellHitV1::ScrollTo(scroll_back_at(layout, snap.term_lines, y));
    }
    if snap.term_lines.kept > 0 && layout.term_scroll().contains(x, y) {
        return ShellHitV1::Scroll;
    }
    for divider in layout.dividers.iter().flatten() {
        let grab = ShellRect {
            x: divider.rect.x - 2,
            y: divider.rect.y - 2,
            w: divider.rect.w + 4,
            h: divider.rect.h + 4,
        };
        if grab.contains(x, y) {
            return ShellHitV1::Divider(divider.split);
        }
    }
    if let Some(sign) = super::bar::hit(layout, snap, x, y) {
        return ShellHitV1::Sign(sign);
    }
    if let Some(hit) = views::hit(layout, snap, x, y) {
        return hit;
    }
    if (mac::lamp_rect(layout).contains(x, y) && mac::shell_mac_seats(&snap.mac).is_some())
        || (!edit && panels::mac_status_rect(layout, snap).contains(x, y))
    {
        return ShellHitV1::Mac;
    }
    for (tool, button) in tool_rects(layout) {
        if button.contains(x, y) {
            return ShellHitV1::Tool(tool);
        }
    }
    for placement in layout.panels.iter().flatten() {
        let card = placement.rect;
        if !card.contains(x, y) {
            continue;
        }
        return if edit && hide_rect(card).contains(x, y) {
            ShellHitV1::Hide(placement.kind)
        } else if y < card.y + HEADER_GRAB_H {
            ShellHitV1::Header(placement.kind)
        } else if layout.trial.is_some()
            && layout.trial == placement.kind.custom_slot()
            && let Some(at) = super::layout::trial_buttons(layout)
                .and_then(|buttons| buttons.iter().position(|r| r.contains(x, y)))
        {
            trial_hit(placement.kind, at)
        } else if placement.kind == ShellPanelKindV1::Start
            && !edit
            && let Some(row) = start::hit(layout, snap, card, x, y)
        {
            row
        } else {
            ShellHitV1::Card(placement.kind)
        };
    }
    // What the bars say of the system leads to the System view, and the
    // notices to the messages they came from; not while something else is
    // held, which lands on neither.
    let free = matches!(
        ui.pressed,
        ShellHitV1::None | ShellHitV1::Notices | ShellHitV1::View(_)
    );
    if free && panels::region_rect(layout, panels::REGION_STATE).contains(x, y) {
        return ShellHitV1::View(ShellViewV1::System);
    }
    if free && !edit {
        let [system, notices] = panels::status_parts(layout, snap);
        if system.contains(x, y) {
            return ShellHitV1::View(ShellViewV1::System);
        }
        if notices.contains(x, y) {
            return ShellHitV1::Notices;
        }
    }
    if edit {
        for (kind, chip) in tray_chips(layout).into_iter().flatten() {
            if chip.contains(x, y) {
                return ShellHitV1::Show(kind);
            }
        }
    }
    ShellHitV1::None
}

/// How many lines back from the newest the terminal shows when its
/// scrollbar is held at height `y`: the lines in view are centered on the
/// pointer, as far as there are lines on either side.
pub fn scroll_back_at(layout: &ShellLayoutV1, lines: ShellTermLinesV1, y: i32) -> u16 {
    if layout.units.is_some() {
        return scroll_back_at(&layout.in_units(), lines, layout.pixels().unit_y(y));
    }
    let track = layout.term_scroll();
    let rows = layout.term_rows();
    if track.is_empty() || rows <= 0 || lines.kept == 0 {
        return 0;
    }
    let kept = i32::from(lines.kept);
    let total = kept + rows;
    // The line at the pointer's height, counted from the oldest kept.
    let at = (y - track.y).clamp(0, track.h) * total / track.h.max(1);
    let top = (at - rows / 2).clamp(0, kept);
    (kept - top) as u16
}

/// What a click on `hit` does: the composition and the edit state after it.
/// A part that is not a button changes nothing.
pub fn shell_click(cfg: ShellConfigV1, edit: bool, hit: ShellHitV1) -> (ShellConfigV1, bool) {
    match hit {
        #[cfg(all(
            debug_assertions,
            feature = "reader-restart",
            not(target_arch = "wasm32")
        ))]
        ShellHitV1::Reader(_) => (cfg, edit),
        ShellHitV1::Tool(ShellToolV1::Light) => {
            // From a light of the user's own the tool steps to the first of
            // the lights that come with the shell; its colors are kept.
            let next = ShellLightV1::ALL
                .iter()
                .position(|light| *light == cfg.light)
                .map_or(0, |at| (at + 1) % ShellLightV1::ALL.len());
            (cfg.with_light(ShellLightV1::ALL[next]), edit)
        }
        ShellHitV1::Tool(ShellToolV1::Side) => {
            let next = match cfg.side {
                ShellSideV1::Right => ShellSideV1::Left,
                ShellSideV1::Left => ShellSideV1::Hidden,
                ShellSideV1::Hidden => ShellSideV1::Right,
            };
            (cfg.with_side(next), edit)
        }
        ShellHitV1::Tool(ShellToolV1::Edit) => (cfg, !edit),
        ShellHitV1::Tool(ShellToolV1::Motion) => (cfg.with_motion(!cfg.motion), edit),
        ShellHitV1::Tool(ShellToolV1::Theme) => (cfg.with_theme_stepped(), edit),
        ShellHitV1::Hide(kind) => (cfg.with_panel_enabled(kind, false), edit),
        ShellHitV1::Trial(_, keep) => (cfg.with_trial_ended(keep), edit),
        ShellHitV1::Show(kind) => (cfg.with_panel_enabled(kind, true), edit),
        // Opening the palette is a change of the pointer state, not of the
        // composition; `shell_release` does it.
        ShellHitV1::Tool(ShellToolV1::Palette)
        | ShellHitV1::Sign(_)
        | ShellHitV1::None
        | ShellHitV1::Header(_)
        | ShellHitV1::Card(_)
        | ShellHitV1::Fix(_)
        | ShellHitV1::Task(_)
        | ShellHitV1::View(_)
        | ShellHitV1::Leave
        | ShellHitV1::Spatial(_)
        | ShellHitV1::Tab(_)
        | ShellHitV1::TabClose(_)
        | ShellHitV1::NewTab
        | ShellHitV1::CloseBand
        | ShellHitV1::Zone { .. }
        | ShellHitV1::Divider(_)
        | ShellHitV1::DividerAt(..)
        | ShellHitV1::Scroll
        | ShellHitV1::ScrollTo(_)
        | ShellHitV1::SettingsSection(_)
        | ShellHitV1::SettingsFound(_)
        | ShellHitV1::SettingsRow(_)
        | ShellHitV1::SettingsPick(..)
        | ShellHitV1::SettingsStep(..)
        | ShellHitV1::SettingsButton(_)
        | ShellHitV1::Updates(_)
        | ShellHitV1::SystemPage(_)
        | ShellHitV1::SystemSecond(_)
        | ShellHitV1::PartsTab(_)
        | ShellHitV1::PartsReplay
        | ShellHitV1::PartsCell(..)
        | ShellHitV1::PartsControl(..)
        | ShellHitV1::Mac
        | ShellHitV1::WindowCard(_)
        | ShellHitV1::PaletteRow(_)
        | ShellHitV1::Sheet
        | ShellHitV1::Scrim
        | ShellHitV1::Notices
        | ShellHitV1::Open(_) => (cfg, edit),
        ShellHitV1::Customize => (cfg, !edit),
    }
}

/// What releasing the button on `hit` does after it went down on
/// `ui.pressed`: a button acts when both are the same part, and a carried
/// panel takes the place of the panel it is released over. The outcome's
/// state holds nothing pressed.
/// The button at that place of `layout::TRIAL_WORDS`.
fn trial_hit(kind: ShellPanelKindV1, at: usize) -> ShellHitV1 {
    match at {
        0 | 1 => ShellHitV1::Trial(kind, at == 0),
        _ => ShellHitV1::Fix(kind),
    }
}

pub fn shell_release(cfg: ShellConfigV1, ui: ShellUiV1, hit: ShellHitV1) -> ShellOutcomeV1 {
    let out = released(cfg, ui, hit);
    ShellOutcomeV1 {
        ui: super::parts::shell_parts_opened(super::settings::shell_settings_opened(
            &out.cfg, out.ui,
        )),
        ..out
    }
}

fn released(cfg: ShellConfigV1, mut ui: ShellUiV1, hit: ShellHitV1) -> ShellOutcomeV1 {
    let pressed = core::mem::take(&mut ui.pressed);
    let unchanged = ShellOutcomeV1::of(cfg, ui);
    // The settings view's own parts act where the press was let go.
    if super::settings::takes(&ui, pressed, hit) {
        return super::settings::released(cfg, ui, hit);
    }
    // So do the updates view's and the parts view's.
    if let ShellHitV1::Updates(press) = hit
        && pressed == hit
    {
        return super::updates::pressed(cfg, ui, press);
    }
    if let ShellHitV1::SystemPage(page) = hit
        && pressed == hit
    {
        return ShellOutcomeV1::of(cfg, super::system::turned(ui, page));
    }
    if super::parts::is_own(hit) && pressed == hit {
        return super::parts::released(cfg, ui, hit);
    }
    if matches!(hit, ShellHitV1::Fix(_)) && pressed == hit {
        return super::palette::shell_act(cfg, ui, super::ShellActionV1::Fix);
    }
    // A tab that was carried onto the work area: what it names goes into
    // a pane there. Near an edge of a pane a new one opens on that side;
    // in the middle it takes the pane's place, and trades places with the
    // pane it was in.
    if let (ShellHitV1::Tab(tab), ShellHitV1::Zone { pane, side }) = (pressed, hit) {
        let shows = tab.map_or(ShellPaneV1::Terminal, ShellPaneV1::Window);
        let panes = match (ui.panes, side, shows) {
            // One work area: a window beside the terminal, or alone in it.
            (None, Some(side), ShellPaneV1::Window(_)) => {
                Some(Some(ShellPanesV1::pair(ShellPaneV1::Terminal, shows, side)))
            }
            (None, None, ShellPaneV1::Window(_)) => Some(None),
            (None, _, ShellPaneV1::Terminal) => None,
            (Some(panes), Some(side), _) => panes.moved(pane as usize, side, shows).map(Some),
            (Some(panes), None, _) => panes.showing(pane as usize, shows).map(Some),
        };
        return match panes {
            None => unchanged,
            Some(panes) => {
                ui.view = ShellViewV1::Terminal;
                ui.panes = panes;
                ShellOutcomeV1 {
                    ui,
                    tile: tab.map(|window| (window, true)),
                    focus: Some(tab.map_or(ShellFocusV1::Terminal, ShellFocusV1::WindowId)),
                    ..unchanged
                }
            }
        };
    }
    // A boundary that was carried: the split takes the share it was left at.
    if let (ShellHitV1::Divider(split), ShellHitV1::DividerAt(at, share)) = (pressed, hit)
        && split == at
        && let Some(panes) = ui.panes.and_then(|panes| panes.with_share(split, share))
    {
        ui.panes = Some(panes);
        return ShellOutcomeV1 { ui, ..unchanged };
    }
    // A window's tab that was carried somewhere else: onto another tab it
    // takes that tab's place, onto the plus the end of the row, and onto
    // the status bar its window is closed.
    if let ShellHitV1::Tab(Some(tab)) = pressed {
        match hit {
            ShellHitV1::CloseBand => {
                return ShellOutcomeV1 {
                    close: Some(tab),
                    ..unchanged
                };
            }
            ShellHitV1::Tab(Some(other)) | ShellHitV1::TabClose(other) if other != tab => {
                return ShellOutcomeV1 {
                    reorder: Some((tab, Some(other))),
                    ..unchanged
                };
            }
            ShellHitV1::NewTab => {
                return ShellOutcomeV1 {
                    reorder: Some((tab, None)),
                    ..unchanged
                };
            }
            _ => {}
        }
    }
    match (pressed, hit.panel()) {
        (ShellHitV1::Header(from), Some(to)) if from != to => ShellOutcomeV1 {
            cfg: cfg.with_panel_dropped(from, to),
            ..unchanged
        },
        _ if !pressed.is_button() || pressed != hit => unchanged,
        (ShellHitV1::Tool(ShellToolV1::Palette), _) | (ShellHitV1::Scrim, _) => {
            palette::shell_palette_toggled(cfg, ui)
        }
        (ShellHitV1::Notices, _) => palette::shell_messages_toggled(cfg, ui),
        (ShellHitV1::Sign(sign), _) => super::bar::pressed(cfg, ui, sign),
        (ShellHitV1::Open(open), _) => {
            palette::shell_act(cfg, ui, palette::ShellActionV1::Open(open))
        }
        (ShellHitV1::Mac, _) => palette::shell_mac_sheet(cfg, ui),
        (ShellHitV1::PaletteRow(row), _) => {
            match ui
                .palette
                .and_then(|open| open.rows.get(row as usize).copied().flatten())
            {
                Some(entry) => palette::shell_act(cfg, ui, entry.action),
                None => unchanged,
            }
        }
        #[cfg(all(
            debug_assertions,
            feature = "reader-restart",
            not(target_arch = "wasm32")
        ))]
        (ShellHitV1::Reader(press), _)
            if pressed == hit
                && ui.view == ShellViewV1::Reader
                && !ui.edit
                && ui.palette.is_none() =>
        {
            ShellOutcomeV1 {
                io: Some(super::palette::ShellIoV1::Reader(press)),
                ..unchanged
            }
        }
        (ShellHitV1::Task(super::task::TaskAction::Back), _) => {
            ui.view = ui.stage();
            ShellOutcomeV1 {
                ui,
                focus: Some(
                    ui.task
                        .origin_window
                        .map_or(ShellFocusV1::Terminal, ShellFocusV1::WindowId),
                ),
                ..unchanged
            }
        }
        (ShellHitV1::Task(action), _) => {
            ui.task.select(action);
            ShellOutcomeV1 { ui, ..unchanged }
        }
        #[cfg(not(target_arch = "wasm32"))]
        (ShellHitV1::Spatial(super::spatial::Action::Launch(at)), _) => {
            super::updates::pressed(cfg, ui, super::updates::ShellUpdatesPressV1::Open(at))
        }
        (ShellHitV1::Spatial(action), _) => {
            super::spatial::Navigation::apply(&mut ui, action);
            ShellOutcomeV1 { ui, ..unchanged }
        }
        // Pressed again at home, it clears the home of its windows, or
        // brings back those that went.
        (ShellHitV1::View(view), _) => {
            palette::shell_act(cfg, ui, palette::ShellActionV1::View(view))
        }
        (ShellHitV1::Leave, _) => {
            palette::shell_act(cfg, ui, palette::ShellActionV1::View(ui.stage()))
        }
        // Picking a window, or the terminal, by its tab or by its card in
        // the windows view, brings the work area back to the terminal: the
        // window lies over it.
        (ShellHitV1::Tab(tab) | ShellHitV1::WindowCard(tab), _) => {
            ui.view = tab.map_or(ShellViewV1::Terminal, |_| ui.ground());
            // The terminal has no pane: it gets the whole work area back.
            if tab.is_none()
                && ui
                    .panes
                    .is_some_and(|panes| !panes.has(ShellPaneV1::Terminal))
            {
                ui.panes = None;
            }
            ShellOutcomeV1 {
                ui,
                focus: Some(tab.map_or(ShellFocusV1::Terminal, ShellFocusV1::WindowId)),
                ..unchanged
            }
        }
        // Closing a window and opening a terminal are done by the window
        // manager and the terminal: the shell only asks.
        (ShellHitV1::TabClose(window), _) => ShellOutcomeV1 {
            close: Some(window),
            ..unchanged
        },
        (ShellHitV1::NewTab, _) => ShellOutcomeV1 {
            open: true,
            ..unchanged
        },
        _ => {
            let (cfg, edit) = shell_click(cfg, ui.edit, pressed);
            ui.edit = edit;
            ShellOutcomeV1 {
                ui,
                cfg,
                ..unchanged
            }
        }
    }
}

static UI: spin::Mutex<ShellUiV1> = spin::Mutex::new(ShellUiV1::REST);

/// Where the pointer is on the shell right now.
pub fn shell_ui() -> ShellUiV1 {
    *UI.lock()
}

/// The look what floats over the views is drawn in: the composition's, as
/// the frame around it is a desk or the bench.
pub fn shell_look() -> ShellThemeV1 {
    let look = super::config::shell_config().theme;
    if UI.lock().desk { look.at_desk() } else { look }
}

/// Do not copy the entire shell and its command palette on every pointer tick.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn active_navigation() -> Option<super::spatial::Navigation> {
    let ui = UI.lock();
    (ui.view == ShellViewV1::City && ui.palette.is_none()).then_some(ui.spatial)
}

/// Records where the pointer is; true when that changed.
pub fn set_shell_ui(ui: ShellUiV1) -> bool {
    let mut current = UI.lock();
    let changed = *current != ui;
    *current = ui;
    changed
}
