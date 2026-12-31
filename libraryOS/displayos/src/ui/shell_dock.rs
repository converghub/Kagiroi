//! The dock of a desk, as it stands on the screen. Where its signs stand
//! and how they move is `ui::shell::ShellAppDockV1`'s; this is the part that
//! touches the running system: which programs there are and which of them
//! run, the windows that were put away, and what a press does.
//!
//! The compositor shows it above the windows (`CARRY_DOCK`), so a sign that
//! grows is never under one. A press on it is the dock's through its
//! release, and what the person sets on it is kept at once
//! (`shell_store::save_dock`): nobody saves a dock.

use crate::drivers::keyboard::KeyEvent;
use crate::ui::compositor::{
    self, CARRY_DOCK, DESKTOP_WINDOW, FILES_WINDOW, MEMO_WINDOW, OpenWindow, set_carry_piece,
};
use crate::ui::shell::{
    self, ShellActionV1, ShellAppDockV1, ShellCarryImageV1, ShellChangeSourceV1, ShellCommandV1,
    ShellDockBlockV1, ShellDockDoV1, ShellDockFaceV1, ShellDockItemV1, ShellDockKeyV1,
    ShellDockLookV1, ShellDockMoveV1, ShellDockPickV1, ShellDockPlaceV1, ShellDockSetV1,
    ShellDockShowV1, ShellDockWindowV1, ShellInstalledV1, ShellMenuV1, ShellOutcomeV1,
    ShellStampV1, ShellThemePresetV1, ShellUiV1, ShellViewV1, Sign,
};
use crate::util::sync::Mutex;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

/// A program of the store, as its sign shows it.
struct Program {
    key: ShellDockKeyV1,
    title: String,
    line: String,
    face: Arc<ShellDockFaceV1>,
    /// Its sign where there is only one color for it.
    stamp: Option<ShellStampV1>,
}

/// An open window, and the program it is of.
#[derive(Clone, PartialEq)]
struct Owned {
    window: OpenWindow,
    /// What its client calls its program; empty while it is not known, and
    /// for a window of the desktop's own.
    app: String,
    of: ShellDockKeyV1,
}

/// A window that was put away, in small.
struct Small {
    window: u16,
    face: Arc<ShellDockFaceV1>,
}

struct Dock {
    model: ShellAppDockV1,
    programs: Vec<Program>,
    /// The signs of the desktop's own, and of programs of the image.
    faces: Vec<(String, Arc<ShellDockFaceV1>)>,
    windows: Vec<Owned>,
    small: Vec<Small>,
    /// What was started here and has no window yet.
    coming: Vec<ShellDockKeyV1>,
    /// What the items were last made from.
    told: Option<Told>,
    /// An image of it is on the screen.
    shown: bool,
    moves: bool,
}

/// What the items follow from beside the windows and the programs.
#[derive(Clone, Copy, PartialEq)]
struct Told {
    set: ShellDockSetV1,
    view: ShellViewV1,
    focused: Option<u16>,
    waits: bool,
}

static DOCK: Mutex<Dock> = Mutex::new(Dock {
    model: ShellAppDockV1::new(),
    programs: Vec::new(),
    faces: Vec::new(),
    windows: Vec::new(),
    small: Vec::new(),
    coming: Vec::new(),
    told: None,
    shown: false,
    moves: false,
});
/// A press of the right button that opened a menu here, until it comes up.
static RIGHT_HELD: AtomicBool = AtomicBool::new(false);
/// The dock has the keyboard.
static KEYS: AtomicBool = AtomicBool::new(false);
/// `Dock::shown` for who may not wait for the dock: the compositor asks with
/// its own windows held.
static SHOWN: AtomicBool = AtomicBool::new(false);

/// The largest a window in small is kept, in device pixels.
const SMALL_MOST: (usize, usize) = (360, 240);

const FILES_SIGN: &str = include_str!("shell/signs/files.sign");
const SHELF_SIGN: &str = include_str!("shell/signs/shelf.sign");
const TERMINAL_SIGN: &str = include_str!("shell/signs/terminal.sign");
const SETTINGS_SIGN: &str = include_str!("shell/signs/settings.sign");
const NOTE_SIGN: &str = include_str!("shell/signs/note.sign");

/// The programs of the package store that can be opened, anew.
pub fn set_programs(programs: Vec<ShellInstalledV1>) {
    let programs = programs
        .into_iter()
        .filter_map(|one| {
            let name = one.line.strip_prefix("pkg run ")?.trim();
            Some(Program {
                key: ShellDockKeyV1::of_program(name)?,
                face: Arc::new(shell::shell_dock_face(one.sign.as_deref(), &one.picture)),
                stamp: one.sign.as_deref().and_then(ShellStampV1::of),
                title: one.title,
                line: one.line,
            })
        })
        .collect();
    let mut dock = DOCK.lock();
    dock.programs = programs;
    dock.told = None;
}

/// The sign of what is called `name`: a program of the store by the name of
/// its package, or one of the desktop's own.
pub fn face_of(key: ShellDockKeyV1) -> Option<Arc<ShellDockFaceV1>> {
    DOCK.lock().face(key)
}

/// The sign, in one color, of the program that `line` opens.
pub fn stamp_of(line: &str) -> Option<ShellStampV1> {
    let opens = |own: &str| {
        line.strip_prefix(own)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
    };
    let dock = DOCK.lock();
    dock.programs.iter().find(|one| opens(&one.line))?.stamp
}

/// Whether there is a dock now: the shell is a desk, nothing fills the
/// screen, and the person wants one.
fn wanted(ui: &ShellUiV1, set: ShellDockSetV1) -> bool {
    ui.desk
        && set.show != ShellDockShowV1::Never
        && !(ui.spatial.cinema && !ui.edit && ui.view == ShellViewV1::City)
        && !crate::ui::window::shell_boot_active()
        && !compositor::fullscreen_window()
}

/// The dock at the time of this step. Called once per shell step, after the
/// pointer's buttons were handled; `free` is false while something else has
/// the pointer.
pub fn tick(now_ms: u64, pointer: (i32, i32), free: bool) {
    let (cfg, ui) = (shell::shell_config(), shell::shell_ui());
    let screen = crate::drivers::framebuffer::fb_size();
    let Some(screen) = screen.filter(|_| wanted(&ui, cfg.dock)) else {
        hide();
        return;
    };
    // Read before the dock is locked: both take locks of their own.
    let windows = compositor::open_windows();
    let menu = crate::ui::shell_menu::is_open();
    let free = free
        && ui.palette.is_none()
        && !menu
        && !crate::ui::shell_overview::covers(pointer.0, pointer.1)
        && !crate::ui::shell_bar::covers(pointer.0, pointer.1)
        && !crate::ui::shell_toast::covers(pointer.0, pointer.1);
    let waits = crate::ui::shell_feed::snapshot().update_waits;
    let mut dock = DOCK.lock();
    let dock = &mut *dock;
    dock.model.set_look(ShellDockLookV1 {
        size: cfg.dock.size,
        grow: cfg.dock.grow,
        place: cfg.dock.place,
        // It waits for the first guide to tell of it.
        hides: cfg.dock.show == ShellDockShowV1::Edge || crate::ui::shell_welcome::holds_dock(),
        blocks: cfg.dock.blocks,
        motion: cfg.motion,
        contrast: cfg.theme.preset == ShellThemePresetV1::Contrast,
        screen: (screen.0 as i32, screen.1 as i32),
        scale: shell::shell_scale().px(100) as f32 / 100.0,
        bar: shell::SHELL_TOP_BAR_H as f32,
    });
    let told = Told {
        set: cfg.dock,
        view: ui.view,
        focused: compositor::focused_id(),
        waits,
    };
    if dock.follow(windows) || dock.told != Some(told) {
        dock.told = Some(told);
        let items = dock.items(&told);
        dock.model.set_items(items);
    }
    dock.land(now_ms);
    if !menu {
        dock.model.menu_closed();
    }
    if KEYS.load(Ordering::Relaxed) != dock.model.has_keys() {
        KEYS.store(dock.model.has_keys(), Ordering::Relaxed);
    }
    dock.model.point(pointer.0, pointer.1, free);
    dock.moves = dock.model.step(now_ms);
    if !dock.model.is_stale() {
        return;
    }
    match dock.model.image() {
        Some((image, at)) => {
            dock.shown = true;
            SHOWN.store(true, Ordering::Relaxed);
            let (w, h) = (image.w as i32, image.h as i32);
            let piece = ShellCarryImageV1 {
                w,
                h,
                pw: w,
                ph: h,
                border: 0,
                px: image.px,
            };
            set_carry_piece(CARRY_DOCK, Some(at), Some(piece));
        }
        None if dock.shown => {
            dock.shown = false;
            SHOWN.store(false, Ordering::Relaxed);
            set_carry_piece(CARRY_DOCK, None, None);
        }
        None => {}
    }
}

/// Takes the dock off the screen.
fn hide() {
    let mut dock = DOCK.lock();
    dock.moves = false;
    // The next one starts from what there is then.
    dock.told = None;
    dock.model.set_keys(false);
    KEYS.store(false, Ordering::Relaxed);
    if core::mem::take(&mut dock.shown) {
        SHOWN.store(false, Ordering::Relaxed);
        set_carry_piece(CARRY_DOCK, None, None);
    }
}

/// When the dock next changes by itself; `None` while nothing on it moves.
pub fn deadline() -> Option<u64> {
    let moves = DOCK.lock().moves;
    moves.then(|| crate::orchestrator::monotonic_ms().saturating_add(16))
}

/// Whether the dock lies over the windows: what fills the screen by itself
/// can not then.
pub fn anything_shown() -> bool {
    SHOWN.load(Ordering::Relaxed)
}

/// True when (`x`, `y`) is on the dock.
pub fn covers(x: i32, y: i32) -> bool {
    // Asked for from under the window list too: a dock that is busy is
    // asked again at the next step.
    DOCK.try_lock()
        .is_some_and(|dock| dock.shown && dock.model.covers(x, y))
}

/// The left button changed at (`x`, `y`). Returns true when the dock takes
/// it: a press on it, and everything until its release.
pub fn button(x: i32, y: i32, down: bool) -> bool {
    if crate::ui::shell_palette::is_open() {
        return false;
    }
    let does = {
        let mut dock = DOCK.lock();
        if down {
            return dock.shown && dock.model.press(x, y);
        }
        if !dock.model.is_held() {
            return false;
        }
        dock.model.point(x, y, true);
        dock.model.release(x, y)
    };
    for does in does {
        carry_out(does);
    }
    true
}

/// The right button changed at (`x`, `y`). True when it is the dock's.
pub fn right_button(x: i32, y: i32, down: bool) -> bool {
    if !down {
        return RIGHT_HELD.swap(false, Ordering::Relaxed);
    }
    if crate::ui::shell_palette::is_open() {
        return false;
    }
    let does = {
        let mut dock = DOCK.lock();
        dock.shown.then(|| dock.model.menu_at(x, y)).flatten()
    };
    let Some(does) = does else {
        return false;
    };
    RIGHT_HELD.store(true, Ordering::Relaxed);
    crate::ui::shell_menu::close();
    carry_out(does);
    true
}

/// The keyboard goes to the dock: at home, where nothing else has it.
pub fn take_keys() -> bool {
    let mut dock = DOCK.lock();
    if dock.told.is_none() {
        return false;
    }
    dock.model.set_keys(true);
    KEYS.store(true, Ordering::Relaxed);
    drop(dock);
    crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty("dock-keys"));
    true
}

/// A key while the dock has the keyboard; false when it has not, and for a
/// key that takes it from the dock and means what it always does.
pub fn key(event: &KeyEvent) -> bool {
    if !KEYS.load(Ordering::Relaxed) {
        return false;
    }
    let side = shell::shell_config().dock.place != ShellDockPlaceV1::Bottom;
    let does = {
        let mut dock = DOCK.lock();
        let model = &mut dock.model;
        let does = match (event, side) {
            (KeyEvent::Right, false) | (KeyEvent::Down, true) | (KeyEvent::Tab, _) => {
                model.key(ShellDockMoveV1::Next)
            }
            (KeyEvent::Left, false) | (KeyEvent::Up, true) => model.key(ShellDockMoveV1::Back),
            (KeyEvent::Up, false) | (KeyEvent::Right | KeyEvent::Left, true) => {
                model.key(ShellDockMoveV1::Menu)
            }
            (KeyEvent::Enter | KeyEvent::Char(' '), _) => {
                let does = model.key(ShellDockMoveV1::Open);
                model.set_keys(false);
                does
            }
            (KeyEvent::Down, false) => None,
            (other, _) => {
                model.set_keys(false);
                KEYS.store(false, Ordering::Relaxed);
                drop(dock);
                redraw();
                return matches!(other, KeyEvent::Esc);
            }
        };
        KEYS.store(model.has_keys(), Ordering::Relaxed);
        does
    };
    if let Some(does) = does {
        carry_out(does);
    }
    redraw();
    true
}

fn redraw() {
    crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty("dock"));
}

/// The part of the desktop itself that a window belongs to.
fn own_program(window: u16) -> Option<ShellDockKeyV1> {
    match window {
        MEMO_WINDOW => Some(ShellDockKeyV1::Notes),
        FILES_WINDOW => Some(ShellDockKeyV1::Files),
        _ => crate::ui::terminal::session_of_window(window).map(|_| ShellDockKeyV1::Terminal),
    }
}

/// What on the dock a window belongs to: the terminal, or its program.
pub fn key_of_window(window: u16) -> Option<ShellDockKeyV1> {
    if let Some(own) = own_program(window) {
        return Some(own);
    }
    let app = crate::runtime::tasks::wayland_window_app_id(window)?;
    DOCK.lock().program_called(&app)
}

/// The sign of what an open window belongs to: the terminal, a program of
/// the store, or what the window itself says it is. `None` for one that says
/// nothing.
pub fn face_of_window(window: u16) -> Option<Arc<ShellDockFaceV1>> {
    if let Some(face) = key_of_window(window).and_then(face_of) {
        return Some(face);
    }
    // Both take locks of their own.
    let name = crate::runtime::tasks::wayland_window_app_id(window)
        .filter(|app| !app.is_empty())
        .or_else(|| {
            let open = compositor::open_windows();
            let own = open.iter().find(|own| own.id == window)?;
            Some(own.title.to_string())
        })
        .filter(|name| !name.is_empty())?;
    let make = || shell::shell_dock_face(None, &shell::shell_emblem(&name));
    Some(DOCK.lock().named(&name, make))
}

/// The sign of a page of the work area that has one.
pub fn face_of_page(view: ShellViewV1) -> Option<Arc<ShellDockFaceV1>> {
    face_of(match view {
        ShellViewV1::Updates => ShellDockKeyV1::Shelf,
        ShellViewV1::Terminal => ShellDockKeyV1::Terminal,
        ShellViewV1::Settings => ShellDockKeyV1::Settings,
        _ => return None,
    })
}

/// Where a window that opens now comes from: the middle of the sign it was
/// started from, in device pixels.
pub fn origin_of(window: u16) -> Option<(i32, i32)> {
    let program = program_of(window)?;
    let dock = DOCK.try_lock().filter(|dock| dock.shown)?;
    dock.model.middle_of(program).map(|(at, _)| at)
}

/// What on the dock a window is of, or was started from. The compositor
/// asks while it draws: `None` when the dock is busy, or not there.
pub fn program_of(window: u16) -> Option<ShellDockKeyV1> {
    let own = own_program(window);
    let app = crate::runtime::tasks::wayland_window_app_id(window).unwrap_or_default();
    let dock = DOCK.try_lock().filter(|dock| dock.shown)?;
    own.or_else(|| dock.program_called(&app).filter(|_| !app.is_empty()))
        .or_else(|| {
            let known = dock.windows.iter().find(|own| own.window.id == window);
            known.map(|own| own.of)
        })
        // It has not said yet what it is: the only one that is awaited.
        .or_else(|| match dock.coming.as_slice() {
            [only] if app.is_empty() => Some(*only),
            _ => None,
        })
}

/// The block on the dock that window `window` of `program` goes by: its own,
/// when it lies there put away, else its program's.
pub fn block_of(window: u16, program: Option<ShellDockKeyV1>) -> Option<ShellDockBlockV1> {
    let dock = DOCK.try_lock().filter(|dock| dock.shown)?;
    dock.model
        .block_of(ShellDockKeyV1::Small(window))
        .or_else(|| dock.model.block_of(program?))
}

impl Dock {
    fn program_called(&self, app: &str) -> Option<ShellDockKeyV1> {
        let key = ShellDockKeyV1::of_program(app)?;
        let there = self.programs.iter().any(|program| program.key == key);
        there.then_some(key)
    }

    /// Takes over which windows there are. True when that changed something.
    fn follow(&mut self, windows: Vec<OpenWindow>) -> bool {
        let before = core::mem::take(&mut self.windows);
        for window in windows {
            let known = before
                .iter()
                .find(|old| old.window.id == window.id && old.window.title == window.title);
            let app = match known.filter(|old| !old.app.is_empty()) {
                Some(old) => old.app.clone(),
                None if window.external => {
                    crate::runtime::tasks::wayland_window_app_id(window.id).unwrap_or_default()
                }
                None => String::new(),
            };
            let of = if let Some(own) = own_program(window.id) {
                own
            } else if let Some(key) = self.program_called(&app) {
                key
            } else {
                // The windows of one program of the image stand together.
                let first = self
                    .windows
                    .iter()
                    .find(|other| !app.is_empty() && other.app == app)
                    .map(|other| other.of);
                let own = || {
                    let least = before.iter().find(|old| !app.is_empty() && old.app == app);
                    least.map_or(ShellDockKeyV1::Guest(window.id), |old| old.of)
                };
                first.unwrap_or_else(own)
            };
            self.windows.push(Owned { window, app, of });
        }
        let away = |id: u16| {
            self.windows
                .iter()
                .find(|own| own.window.id == id)
                .is_some_and(|own| own.window.minimized)
        };
        self.small.retain(|small| away(small.window));
        for at in 0..self.windows.len() {
            let (window, of) = (self.windows[at].window, self.windows[at].of);
            if window.minimized && self.small.iter().all(|small| small.window != window.id) {
                let program = self.face_of(of, at);
                let face = match compositor::window_miniature(window.id, SMALL_MOST) {
                    Some(image) => Arc::new(ShellDockFaceV1::Window(image, Some(program))),
                    None => program,
                };
                self.small.push(Small {
                    window: window.id,
                    face,
                });
            }
        }
        before != self.windows
    }

    /// The signs that leapt until their window came stand still again.
    fn land(&mut self, now_ms: u64) {
        let (model, windows) = (&mut self.model, &self.windows);
        self.coming.retain(|key| {
            let there = windows.iter().any(|own| own.of == *key);
            if there {
                model.landed(*key, now_ms);
            }
            !there && model.is_leaping(*key)
        });
    }

    fn face(&mut self, key: ShellDockKeyV1) -> Option<Arc<ShellDockFaceV1>> {
        let own = match key {
            ShellDockKeyV1::Files => FILES_SIGN,
            ShellDockKeyV1::Shelf => SHELF_SIGN,
            ShellDockKeyV1::Terminal => TERMINAL_SIGN,
            ShellDockKeyV1::Settings => SETTINGS_SIGN,
            ShellDockKeyV1::Notes => NOTE_SIGN,
            _ => {
                let program = self.programs.iter().find(|program| program.key == key);
                return program.map(|program| program.face.clone());
            }
        };
        let word = key.word()?;
        Some(self.named(word, || {
            Sign::parse(own).map_or(ShellDockFaceV1::Rule, ShellDockFaceV1::Sign)
        }))
    }

    /// The face kept under `name`, made when it is asked for first.
    fn named(
        &mut self,
        name: &str,
        make: impl FnOnce() -> ShellDockFaceV1,
    ) -> Arc<ShellDockFaceV1> {
        if let Some((_, face)) = self.faces.iter().find(|(known, _)| known == name) {
            return face.clone();
        }
        let face = Arc::new(make());
        // Programs come and go: more than a dock ever holds is not kept.
        if self.faces.len() >= 48 {
            self.faces.remove(0);
        }
        self.faces.push((name.to_string(), face.clone()));
        face
    }

    /// The face of `key`; of a program of the image, from what window `at`
    /// says it is.
    fn face_of(&mut self, key: ShellDockKeyV1, at: usize) -> Arc<ShellDockFaceV1> {
        if let Some(face) = self.face(key) {
            return face;
        }
        let own = &self.windows[at];
        let name = if own.app.is_empty() {
            own.window.title.to_string()
        } else {
            own.app.clone()
        };
        self.named(&name, || {
            shell::shell_dock_face(None, &shell::shell_emblem(&name))
        })
    }

    /// What stands on the dock, in order.
    fn items(&mut self, told: &Told) -> Vec<ShellDockItemV1> {
        let programs: Vec<ShellDockKeyV1> = self.programs.iter().map(|one| one.key).collect();
        let mut keys = told.set.arranged(programs.into_iter());
        for own in &self.windows {
            // What runs is there, whether it is kept or not.
            if !keys.contains(&own.of) {
                let at = keys
                    .iter()
                    .position(|key| *key == ShellDockKeyV1::Terminal)
                    .unwrap_or(keys.len());
                keys.insert(at, own.of);
            }
        }
        let mut out = Vec::with_capacity(keys.len() + self.small.len() + 1);
        for key in keys {
            let first = self.windows.iter().position(|own| own.of == key);
            let face = match (self.face(key), first) {
                (Some(face), _) => face,
                (None, Some(at)) => self.face_of(key, at),
                (None, None) => continue,
            };
            let count = self.windows.iter().filter(|own| own.of == key).count();
            let front = self
                .windows
                .iter()
                .any(|own| own.of == key && told.focused == Some(own.window.id));
            let view = match key {
                ShellDockKeyV1::Shelf => told.view == ShellViewV1::Updates,
                ShellDockKeyV1::Settings => told.view == ShellViewV1::Settings,
                ShellDockKeyV1::Terminal => told.view == ShellViewV1::Terminal,
                _ => false,
            };
            let on_desktop = told.focused.is_none_or(|id| id == DESKTOP_WINDOW);
            let name = match key {
                ShellDockKeyV1::Files => "ファイル".to_string(),
                ShellDockKeyV1::Shelf => "棚".to_string(),
                ShellDockKeyV1::Terminal => "端末".to_string(),
                ShellDockKeyV1::Settings => "設定".to_string(),
                ShellDockKeyV1::Notes => "ノート".to_string(),
                _ => self
                    .programs
                    .iter()
                    .find(|program| program.key == key)
                    .map(|program| program.title.clone())
                    .or_else(|| Some(self.windows[first?].window.title.to_string()))
                    .unwrap_or_default(),
            };
            let waits = told.waits && key == ShellDockKeyV1::Shelf;
            let note = match count {
                _ if waits => "更新が届いています".to_string(),
                0 | 1 => String::new(),
                count => alloc::format!("窓 {count}つ"),
            };
            out.push(ShellDockItemV1 {
                key,
                name,
                note,
                face,
                runs: count > 0 || view,
                front: front || view && on_desktop,
                count: u8::from(waits),
            });
        }
        if !self.small.is_empty() {
            out.push(ShellDockItemV1 {
                key: ShellDockKeyV1::Rule,
                name: String::new(),
                note: String::new(),
                face: Arc::new(ShellDockFaceV1::Rule),
                runs: false,
                front: false,
                count: 0,
            });
        }
        for small in &self.small {
            let window = self
                .windows
                .iter()
                .find(|own| own.window.id == small.window);
            out.push(ShellDockItemV1 {
                key: ShellDockKeyV1::Small(small.window),
                name: window.map_or("", |own| own.window.title).to_string(),
                note: String::new(),
                face: small.face.clone(),
                runs: false,
                front: false,
                count: 0,
            });
        }
        out
    }

    /// The windows of `key`, the one in front first.
    fn windows_of(&self, key: ShellDockKeyV1) -> Vec<OpenWindow> {
        self.windows
            .iter()
            .filter(|own| own.of == key)
            .map(|own| own.window)
            .collect()
    }

    /// The signs that are kept, as they stand.
    fn kept(&self, set: ShellDockSetV1) -> Vec<ShellDockKeyV1> {
        set.arranged(self.programs.iter().map(|program| program.key))
    }
}

// ---- what comes of it -------------------------------------------------------

fn carry_out(does: ShellDockDoV1) {
    match does {
        ShellDockDoV1::Open(key) => open(key),
        ShellDockDoV1::Menu(key, spot) => show_menu(key, spot),
        ShellDockDoV1::Order(key, order) => {
            let set = shell::shell_config().dock;
            let before = DOCK.lock().kept(set);
            if before != order {
                // One that only ran is kept from where it was put.
                let set = set.with_kept(key, true, &before);
                keep(set.ordered(&order));
            }
        }
        ShellDockDoV1::Off(key, _) => keep_sign(key, false),
        ShellDockDoV1::Size(size) => {
            let set = shell::shell_config().dock;
            keep(ShellDockSetV1 { size, ..set });
        }
    }
}

/// What an entry of a menu of the dock does.
pub fn pick(pick: ShellDockPickV1) {
    match pick {
        ShellDockPickV1::Open(key) => open(key),
        ShellDockPickV1::More(ShellDockKeyV1::Terminal) => {
            crate::ui::shell_palette::act(ShellActionV1::NewWindow);
        }
        ShellDockPickV1::More(key) => start(key),
        ShellDockPickV1::Keep(key, kept) => keep_sign(key, kept),
        ShellDockPickV1::Away(key, away) => {
            let windows = DOCK.lock().windows_of(key);
            for window in windows.iter().rev() {
                if away {
                    compositor::minimize_window(window.id);
                } else if window.minimized {
                    crate::ui::shell_palette::pick(window.id);
                }
            }
        }
        ShellDockPickV1::Quit(key) => {
            let windows = DOCK.lock().windows_of(key);
            for window in windows {
                crate::ui::shell_palette::close_window(window.id);
            }
        }
        ShellDockPickV1::Set(set) => {
            keep(set);
            if set.show == ShellDockShowV1::Never {
                crate::ui::shell_feed::notify(
                    shell::ShellNoticeKindV1::Ok,
                    "ドックを隠しました。ホームの何もない所を右クリックすると戻せます",
                );
            }
        }
        ShellDockPickV1::Settings => {
            crate::ui::shell_palette::show_settings(shell::ShellSettingsSectionV1::Home);
        }
    }
}

/// A sign was pressed.
fn open(key: ShellDockKeyV1) {
    let ui = shell::shell_ui();
    let focused = compositor::focused_id();
    let on_desktop = focused.is_none_or(|id| id == DESKTOP_WINDOW);
    let home = |shown: bool, action: ShellActionV1| {
        // Pressed again, what is shown goes, as a window would.
        if shown && on_desktop {
            crate::ui::shell_palette::show(ShellViewV1::Home);
        } else {
            crate::ui::shell_palette::act(action);
        }
    };
    match key {
        ShellDockKeyV1::Shelf => home(ui.view == ShellViewV1::Updates, ShellActionV1::Shelf),
        ShellDockKeyV1::Settings => home(
            ui.view == ShellViewV1::Settings,
            ShellActionV1::View(ShellViewV1::Settings),
        ),
        ShellDockKeyV1::Small(id) => crate::ui::shell_palette::pick(id),
        ShellDockKeyV1::Rule => {}
        ShellDockKeyV1::Files
        | ShellDockKeyV1::Terminal
        | ShellDockKeyV1::Notes
        | ShellDockKeyV1::Program(_)
        | ShellDockKeyV1::Guest(_) => {
            let windows = DOCK.lock().windows_of(key);
            let page = ShellActionV1::View(ShellViewV1::Terminal);
            if key == ShellDockKeyV1::Terminal {
                let on_page = ui.view == ShellViewV1::Terminal && on_desktop;
                let front = focused.is_some_and(|id| windows.iter().any(|own| own.id == id));
                if windows.is_empty() {
                    return home(ui.view == ShellViewV1::Terminal, page);
                }
                if front && !on_page {
                    // After its windows comes the page of the first one.
                    return crate::ui::shell_palette::act(page);
                }
            }
            if windows.is_empty() && key == ShellDockKeyV1::Notes {
                return crate::ui::shell_palette::act(ShellActionV1::Memo);
            }
            // A window of the store's program does not stand in for it.
            if key == ShellDockKeyV1::Files && windows.iter().all(|own| own.id != FILES_WINDOW) {
                return crate::ui::shell_palette::act(ShellActionV1::Files);
            }
            if windows.is_empty() {
                return start(key);
            }
            bring(key, &windows, focused);
        }
    }
}

/// Opens the `n`th sign of the dock, counted from 1, as a press on it does.
/// False without a desk, and when there are not as many.
pub fn open_nth(n: usize) -> bool {
    if !shell::shell_ui().desk {
        return false;
    }
    let key = DOCK.lock().model.nth(n);
    key.map(open).is_some()
}

/// Brings the windows of `key` to the front: those that are out, or the one
/// that was put away last. When they are in front already, the next of them.
fn bring(key: ShellDockKeyV1, windows: &[OpenWindow], focused: Option<u16>) {
    if shell::shell_ui().view.fills_work_area() {
        // What stepped aside for the view comes back with its end.
        crate::ui::shell_palette::show(ShellViewV1::Home);
    }
    let out: Vec<u16> = windows
        .iter()
        .filter(|window| !window.minimized)
        .map(|window| window.id)
        .collect();
    let front = focused.is_some_and(|id| out.contains(&id));
    match out.as_slice() {
        [] => {
            if let Some(window) = windows.first() {
                crate::ui::shell_palette::pick(window.id);
            }
        }
        // It is in front already: its sign says so with one leap.
        [_] if front => {
            let now = crate::orchestrator::monotonic_ms();
            let mut dock = DOCK.lock();
            dock.model.leaps(key, now);
            dock.model.landed(key, now);
        }
        [.., last] if front => crate::ui::shell_palette::pick(*last),
        out => {
            for id in out.iter().rev() {
                compositor::bring_to_front(*id);
            }
            crate::ui::shell_palette::pick(out[0]);
        }
    }
}

/// Starts the program of `key`; its sign leaps until its window comes.
fn start(key: ShellDockKeyV1) {
    let now = crate::orchestrator::monotonic_ms();
    let line = {
        let mut dock = DOCK.lock();
        let line = dock
            .programs
            .iter()
            .find(|program| program.key == key)
            .and_then(|program| ShellCommandV1::new(&program.line));
        if line.is_some() {
            dock.model.leaps(key, now);
            // One that has a window lands at once, and says that it heard.
            if !dock.coming.contains(&key) {
                dock.coming.push(key);
            }
        }
        line
    };
    if let Some(line) = line {
        if shell::shell_ui().view.fills_work_area() {
            // The window it opens is what the person wants to see.
            crate::ui::shell_palette::show(ShellViewV1::Home);
        }
        crate::ui::shell_palette::run(line);
    }
}

fn show_menu(key: Option<ShellDockKeyV1>, spot: (i32, i32)) {
    let set = shell::shell_config().dock;
    let focused = compositor::focused_id();
    let menu: ShellMenuV1 = match key {
        None => shell::shell_dock_own_menu(set),
        Some(key) => {
            let dock = DOCK.lock();
            let windows: Vec<ShellDockWindowV1> = dock
                .windows_of(key)
                .iter()
                .map(|window| ShellDockWindowV1 {
                    id: window.id,
                    title: window.title,
                    front: focused == Some(window.id),
                    away: window.minimized,
                })
                .collect();
            let kept = dock.kept(set).contains(&key);
            shell::shell_dock_menu(key, &windows, kept)
        }
    };
    crate::ui::shell_menu::open_by(menu, spot, set.place);
}

/// Keeps a sign on the dock, or takes it off.
fn keep_sign(key: ShellDockKeyV1, kept: bool) {
    let set = shell::shell_config().dock;
    let shown = DOCK.lock().kept(set);
    keep(set.with_kept(key, kept, &shown));
}

/// Puts how the dock is set into effect, and keeps it for the next boot.
fn keep(set: ShellDockSetV1) {
    let (cfg, ui) = (shell::shell_config(), shell::shell_ui());
    if cfg.dock == set {
        return;
    }
    let next = shell::shell_settings_dock_kept(ui, set);
    let outcome = ShellOutcomeV1::of(cfg.with_dock(set), next);
    let composed = crate::ui::shell_palette::carry_out(cfg, &outcome, ShellChangeSourceV1::Dock);
    crate::ui::shell_palette::settle(ui, outcome.ui, composed);
    if crate::ui::shell_store::save_dock(set).is_err() {
        crate::ui::shell_feed::notify(
            shell::ShellNoticeKindV1::Attention,
            "ドックの変更を保存できませんでした",
        );
    }
}
