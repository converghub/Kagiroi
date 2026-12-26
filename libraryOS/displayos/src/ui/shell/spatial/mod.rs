//! Dawn's spatial work area. Navigation is part of the ordinary shell
//! snapshot. The browser consumes the same view request before recording
//! brushes and runs the full WebGL scene, with no second copy of its assets.
use super::{ShellUiV1, ShellViewV1};
#[cfg(not(target_arch = "wasm32"))]
mod camera;
#[cfg(not(target_arch = "wasm32"))]
mod paper_fallback;
#[cfg(not(target_arch = "wasm32"))]
mod vermillion;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use camera::WorldView;
#[cfg(not(target_arch = "wasm32"))]
mod city;
#[cfg(not(target_arch = "wasm32"))]
mod desktop;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use desktop::Desktop;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod entry;
#[cfg(not(target_arch = "wasm32"))]
mod guide;
#[cfg(not(target_arch = "wasm32"))]
mod hud;
#[cfg(not(target_arch = "wasm32"))]
mod internet;
#[cfg(not(target_arch = "wasm32"))]
mod mesh;
#[cfg(not(target_arch = "wasm32"))]
mod orbits;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod pace;
#[cfg(not(target_arch = "wasm32"))]
mod render;
#[cfg(not(target_arch = "wasm32"))]
mod tour;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod transition;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod turns;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod wires;
#[cfg(not(target_arch = "wasm32"))]
pub(super) use city::{covers_view, draw, hit};

/// WebGL overlays a separate DOM layer. Keep the desktop below it intact.
#[cfg(target_arch = "wasm32")]
pub(super) const fn covers_view(_: &super::ShellLayoutV1) -> bool {
    false
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum World {
    #[default]
    Nexus,
    Corridor,
    Ink,
    #[cfg(not(target_arch = "wasm32"))]
    Internet,
    #[cfg(not(target_arch = "wasm32"))]
    Daybreak,
}
impl World {
    const fn sites(self) -> usize {
        match self {
            Self::Ink => 28,
            #[cfg(not(target_arch = "wasm32"))]
            Self::Internet => internet::PORTS,
            #[cfg(not(target_arch = "wasm32"))]
            Self::Daybreak => 2,
            _ => 9,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Scene(World),
    Focus(u8),
    Next(bool),
    Zoom(bool),
    Turn(bool),
    Tilt(bool),
    Lift(bool),
    Home,
    Tour,
    Cinema,
    Back,
    #[cfg(not(target_arch = "wasm32"))]
    History(turns::Browse),
    /// To the updates view.
    #[cfg(not(target_arch = "wasm32"))]
    Updates,
    /// Opens the program at this place of that view's board.
    #[cfg(not(target_arch = "wasm32"))]
    Launch(u16),
    #[cfg(not(target_arch = "wasm32"))]
    Processes,
    #[cfg(not(target_arch = "wasm32"))]
    Process(u32),
    #[cfg(not(target_arch = "wasm32"))]
    Page(u8),
    #[cfg(not(target_arch = "wasm32"))]
    Retrace,
    #[cfg(not(target_arch = "wasm32"))]
    Open(u8),
    #[cfg(not(target_arch = "wasm32"))]
    Export(u8),
    #[cfg(not(target_arch = "wasm32"))]
    Link(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Navigation {
    pub world: World,
    pub selected: Option<u8>,
    pub previous: ShellViewV1,
    pub(crate) returning: bool,
    pub(crate) cinema: bool,
    orbit: [i16; 4],
    touring: bool,
    since: u64,
    phase_ms: u32,
    // Seeking binds the camera and all animated materials to the same playhead.
    keyed: bool,
    #[cfg(not(target_arch = "wasm32"))]
    flight: Option<camera::Flight>,
    #[cfg(not(target_arch = "wasm32"))]
    route: internet::Route,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) pe_export: bool,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) history: turns::Cursor,
    #[cfg(not(target_arch = "wasm32"))]
    orbits: Option<orbits::Selection>,
    // 1000 at the desktop, 0 on arrival. Set only on the frame being painted.
    approach: u16,
}

impl Default for Navigation {
    fn default() -> Self {
        Self::REST
    }
}

impl Navigation {
    pub const REST: Self = Self {
        world: World::Nexus,
        selected: None,
        previous: ShellViewV1::Terminal,
        returning: false,
        cinema: false,
        orbit: [0; 4],
        touring: false,
        since: 0,
        phase_ms: 0,
        keyed: false,
        #[cfg(not(target_arch = "wasm32"))]
        flight: None,
        #[cfg(not(target_arch = "wasm32"))]
        route: internet::Route::EMPTY,
        #[cfg(not(target_arch = "wasm32"))]
        pe_export: false,
        #[cfg(not(target_arch = "wasm32"))]
        history: turns::Cursor::CLOSED,
        #[cfg(not(target_arch = "wasm32"))]
        orbits: None,
        approach: 0,
    };
    fn move_by(&mut self, axis: usize, up: bool, limit: i16) {
        let steps = &mut self.orbit[axis];
        *steps = (*steps + if up { 1 } else { -1 }).clamp(-limit, limit);
        self.touring = false;
    }
    fn focus(&mut self, id: Option<u8>) {
        if id.is_some() && self.world == World::Corridor {
            self.world = World::Nexus;
        }
        self.selected = id;
        self.orbit = [0; 4];
        self.phase_ms = 0;
        self.keyed = false;
        self.since = 0;
        self.touring = false;
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.flight = None;
        }
    }
    fn visit(&mut self, id: u8) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.world == World::Internet {
            self.travel(id * internet::PER_PORT, true);
            return;
        }
        self.focus(Some(id));
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn orbiting(&self) -> bool {
        self.orbits.is_some() && self.world == World::Nexus && !self.cinema && !self.history.open()
    }

    pub fn apply(ui: &mut ShellUiV1, action: Action) {
        if ui.view != ShellViewV1::City
            || ui.palette.is_some()
            || (ui.edit && action != Action::Back)
        {
            return;
        }
        let nav = &mut ui.spatial;
        #[cfg(not(target_arch = "wasm32"))]
        if nav.history.open()
            && matches!(
                action,
                Action::Focus(_)
                    | Action::Next(_)
                    | Action::Page(_)
                    | Action::Retrace
                    | Action::Link(_)
                    | Action::Open(_)
                    | Action::Export(_)
            )
        {
            // A pending key or touch must never activate a hidden link.
            return;
        }
        // Daybreak has no selectable links. R brings the live history back at the Nexus.
        #[cfg(not(target_arch = "wasm32"))]
        if nav.world == World::Daybreak {
            match action {
                Action::History(turns::Browse::Toggle) => {
                    nav.world = World::Nexus;
                    nav.focus(None);
                }
                Action::Home => {
                    nav.focus(None);
                    nav.keyed = true;
                    return;
                }
                Action::History(_)
                | Action::Page(_)
                | Action::Retrace
                | Action::Open(_)
                | Action::Export(_)
                | Action::Link(_)
                | Action::Focus(_)
                | Action::Next(_) => return,
                _ => {}
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if nav.orbiting() {
            match action {
                Action::Scene(_) | Action::Back | Action::Cinema | Action::History(_) => {
                    nav.orbits = None;
                }
                // The spheres cover the district targets, including for
                // stale Enter and press events. No service operation here.
                Action::Focus(_)
                | Action::Page(_)
                | Action::Retrace
                | Action::Open(_)
                | Action::Export(_)
                | Action::Link(_) => return,
                _ => {}
            }
        }
        match action {
            #[cfg(not(target_arch = "wasm32"))]
            Action::Updates => {
                ui.edit = false;
                ui.view = ShellViewV1::Updates;
            }
            // The pointer's part gives its command to the terminal.
            #[cfg(not(target_arch = "wasm32"))]
            Action::Launch(_) => {}
            #[cfg(not(target_arch = "wasm32"))]
            Action::Processes => {
                if nav.world == World::Nexus && !nav.cinema && !nav.history.open() {
                    nav.orbits = if nav.orbiting() {
                        None
                    } else {
                        Some(orbits::Selection::open())
                    };
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Action::Process(_) | Action::Next(_) if nav.orbiting() => {
                if let Some(selection) = &mut nav.orbits {
                    selection.choose(action);
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            Action::Process(_) => return,
            Action::Scene(world) => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    nav.route = internet::Route::EMPTY;
                }
                nav.world = world;
                nav.focus(None);
                #[cfg(not(target_arch = "wasm32"))]
                if world == World::Daybreak {
                    nav.history = turns::Cursor::CLOSED;
                    nav.touring = true;
                    nav.keyed = true;
                }
            }
            Action::Focus(id) if usize::from(id) < nav.world.sites() => nav.visit(id),
            Action::Focus(_) => return,
            Action::Next(next) => {
                let n = nav.world.sites() as u8;
                let id = if next {
                    nav.selected.map_or(0, |i| (i + 1) % n)
                } else {
                    (nav.selected.unwrap_or(0) + n - 1) % n
                };
                nav.visit(id);
            }
            Action::Home => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    nav.route = internet::Route::EMPTY;
                }
                nav.focus(None);
            }
            #[cfg(not(target_arch = "wasm32"))]
            Action::History(choice) => {
                nav.cinema = false;
                nav.history.browse(choice);
            }
            #[cfg(not(target_arch = "wasm32"))]
            Action::Page(id) => nav.travel(id, true),
            #[cfg(not(target_arch = "wasm32"))]
            Action::Retrace => nav.retrace(),
            #[cfg(not(target_arch = "wasm32"))]
            Action::Link(next) => nav.choose_link(next),
            #[cfg(not(target_arch = "wasm32"))]
            Action::Open(id) => nav.request(id, false),
            #[cfg(not(target_arch = "wasm32"))]
            Action::Export(id) => nav.request(id, true),
            Action::Turn(positive) => nav.move_by(0, positive, 512),
            Action::Tilt(positive) => nav.move_by(1, positive, 20),
            Action::Zoom(positive) => nav.move_by(2, positive, 20),
            Action::Lift(positive) => nav.move_by(3, positive, 28),
            Action::Tour => nav.touring = !nav.touring,
            Action::Cinema => {
                nav.cinema = !nav.cinema;
                #[cfg(not(target_arch = "wasm32"))]
                {
                    nav.history = turns::Cursor::CLOSED;
                }
            }
            Action::Back => {
                ui.edit = false;
                ui.view = nav.previous;
                nav.returning = true;
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn settle(old: &ShellUiV1, ui: &mut ShellUiV1, now: u64, motion: bool) {
    if ui.view != ShellViewV1::City {
        if old.view == ShellViewV1::City {
            ui.spatial = old.spatial.paused(now);
            ui.spatial.history = turns::Cursor::CLOSED;
            ui.spatial.returning = false;
        }
    } else if old.view != ShellViewV1::City {
        ui.spatial.previous = old.view;
        ui.edit = false;
    } else {
        ui.spatial.begin(&old.spatial, now, motion);
    }
    if ui.view != ShellViewV1::City || ui.edit || ui.palette.is_some() || !ui.spatial.orbiting() {
        ui.spatial.orbits = None;
    }
    if !motion && ui.spatial.moving(now) {
        ui.spatial = ui.spatial.paused(now);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
