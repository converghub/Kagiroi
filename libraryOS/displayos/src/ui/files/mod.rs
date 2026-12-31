//! The window "ファイル": the person's files, drawn by the desktop itself.
//!
//! What the window holds and does is `desk`, how it looks is `view`, both
//! made of the parts next to them, and all of that is pure. This file
//! connects it to the window, the keys, the pointer, the clipboard, and to
//! the keeper of the files (`runtime::files`), a program that does what a
//! disk makes one wait for. Keys come in where input is recorded and are only
//! queued there: what they do, and the drawing, is done in the shell's own
//! step, with no lock of the window manager held.
//!
//! The window draws its own header: DisplayOS puts only the border, the
//! corners and the shadow around it (`Decoration::Own`).

mod album;
mod art;
mod desk;
mod field;
mod kinds;
mod look;
mod mosaic;
mod paint;
mod signs;
mod view;

use crate::drivers::framebuffer::{CursorShape, UI_SCALE};
use crate::drivers::keyboard::{self, KeyEvent};
use crate::runtime::files::{self as keeper, News};
use crate::runtime::files_core::Ask;
use crate::ui::compositor::{self, FILES_WINDOW};
use crate::ui::pointer::{Owner, Routed, clicks::Clicks};
use crate::ui::shell::{ShellFontV1, ShellInputV1, ShellNoticeKindV1, mix};
use crate::ui::shell_feed;
use crate::ui::text::vector::VectorFace;
use crate::ui::window::Rect;
use crate::util::sync::Mutex;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use core::sync::atomic::{AtomicU64, Ordering};
use desk::{Act, Desk, Keeper, Where, Zone};
use look::Look;

/// The folder all the others lie in.
const TOP: &str = "/home";
/// The next picture of something that moves.
const FRAME_MS: u64 = 16;
/// The keeper is started again this often in a row, when it ends by itself.
const STARTS: u32 = 3;
/// It has stood long enough for what ended it to be something new.
const STOOD_MS: u64 = 20_000;

/// The next drawing waits so long at most for the last one to be shown, and
/// this often it is looked whether it was.
const SHOWN_MS: u64 = 50;
const LOOK_MS: u64 = 3;

/// The window while it is open.
struct Held {
    desk: Desk,
    /// How often the keeper was started, and when last.
    starts: u32,
    started: u64,
    /// Where its pixels lie, while it is in view.
    surface: Option<usize>,
    /// How many frames the desktop had drawn when the window was drawn last,
    /// and when that was.
    drawn: (u32, u64),
}

static HELD: Mutex<Option<Box<Held>>> = Mutex::new(None);
/// Keys recorded and not handled yet, each with or without Shift.
static KEYS: Mutex<heapless::Deque<(KeyEvent, bool), 128>> = Mutex::new(heapless::Deque::new());
/// When the window wants to be woken next; 0 when it does not.
static NEXT_MS: AtomicU64 = AtomicU64::new(0);
static CLICKS: Mutex<Clicks> = Mutex::new(Clicks::NONE);
/// How the files were shown last: as a list, and in which order.
static SHOWN: Mutex<(bool, desk::Order)> = Mutex::new((false, desk::Order::Name));

struct Door;

impl Keeper for Door {
    fn ask(&mut self, ask: &Ask) -> Option<u32> {
        keeper::ask(ask)
    }
}

fn now_ms() -> u64 {
    crate::orchestrator::monotonic_ms()
}

fn look() -> Look {
    let cfg = crate::ui::shell::shell_config();
    let th = cfg.theme;
    let sum = |color: [u8; 3]| color.map(u32::from).iter().sum::<u32>();
    let light = sum(th.tile) > sum(th.ink);
    let (ground, pane) = if light {
        (th.bar, th.tile)
    } else {
        (th.tile, th.card)
    };
    Look {
        ground,
        pane,
        raised: if light {
            th.card
        } else {
            mix(pane, th.ink, 0.02)
        },
        ink: th.ink,
        soft: th.ink_soft,
        line: th.line,
        line_strength: f32::from(th.line_alpha) / 255.0,
        tone: cfg.accent(),
        bad: [0xD8, 0x44, 0x3C],
        light,
        plain: ground == pane,
        face: match th.font {
            ShellFontV1::Cantarell => VectorFace::Cantarell,
            ShellFontV1::Inter => VectorFace::Inter,
            ShellFontV1::Mono => VectorFace::FiraMono,
        },
        scale: crate::ui::memo::view::text_scale(th.font_scale, UI_SCALE) * 9 / 10,
    }
}

/// The client area on the screen, while the window is in view.
fn client() -> Option<Rect> {
    let mut rect = None;
    compositor::with_window_mut(FILES_WINDOW, |w| {
        rect = w.visible.then(|| w.client_rect());
        false
    });
    rect
}

/// The same place in the window, when nothing lies between it and the
/// pointer there.
fn inside(x: i32, y: i32) -> Option<(i32, i32)> {
    use crate::ui::{shell_bar, shell_dock, shell_menu, shell_overview, shell_palette};
    use crate::ui::{shell_toast, shell_welcome};
    let client = client()?;
    let covered = !crate::ui::window::hit_rect(client, x, y)
        || compositor::topmost_at(x, y) != Some(FILES_WINDOW)
        || crate::ui::dispatch::frame_edge_at(x, y).is_some()
        || shell_palette::is_open()
        || shell_menu::covers(x, y)
        || shell_overview::is_open()
        || shell_welcome::is_open()
        || shell_bar::covers(x, y)
        || shell_dock::covers(x, y)
        || shell_toast::covers(x, y);
    (!covered).then(|| (x - client.x, y - client.y))
}

fn changed() {
    crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty("files"));
}

fn attention(what: &str) {
    shell_feed::notify(ShellNoticeKindV1::Attention, what);
}

/// Opens the window, or brings it to the front, with a folder of the
/// person's or where it was.
pub fn open(folder: Option<&str>) {
    let folder = folder.map(|folder| {
        let folder = folder.trim_end_matches('/');
        if folder.starts_with('/') {
            String::from(folder)
        } else {
            format!("{TOP}/{folder}")
        }
    });
    let below = |path: &str| path == TOP || path.starts_with(&format!("{TOP}/"));
    if folder.as_deref().is_some_and(|path| !below(path)) {
        return attention("いまは、ホームの中のフォルダーだけを開けます");
    }
    if !compositor::open_files_window() {
        return attention("ファイルの窓を開く場所がありません。先にほかの窓を閉じてください");
    }
    let now = now_ms();
    let mut held = HELD.lock();
    let held = held.get_or_insert_with(|| {
        let mut desk = Desk::new(look(), TOP.as_bytes());
        let (list, order) = *SHOWN.lock();
        desk.shown_as(list, order);
        Box::new(Held {
            desk,
            starts: 0,
            started: 0,
            surface: None,
            drawn: (0, 0),
        })
    });
    if held.starts == 0 {
        held.begin(now);
    }
    if let Some(folder) = folder {
        held.desk.now = now;
        held.desk.go(Where::Folder(folder.into_bytes()), &mut Door);
    }
    changed();
}

impl Held {
    /// Starts the keeper, and asks it for what is on show.
    fn begin(&mut self, now: u64) {
        self.starts += 1;
        self.started = now;
        match keeper::open(now) {
            Ok(()) => self.desk.met(&mut Door),
            Err(why) => self.desk.lost(&why, true),
        }
    }

    fn hear(&mut self, now: u64) {
        for news in keeper::step(now) {
            match news {
                News::Told(id, told) => self.desk.told(id, told, &mut Door),
                News::Lost(why) => {
                    if now.saturating_sub(self.started) > STOOD_MS {
                        self.starts = 0;
                    }
                    let again = self.starts < STARTS;
                    self.desk.lost(&why, !again);
                    if again {
                        self.begin(now);
                    }
                }
            }
        }
    }

    fn keys(&mut self, now: u64) {
        loop {
            let Some((key, shift)) = KEYS.lock().pop_front() else {
                return;
            };
            if matches!(key, KeyEvent::F5) && !keeper::is_there() {
                self.starts = 0;
                self.begin(now);
                continue;
            }
            let held = match key {
                KeyEvent::CtrlV => crate::ui::clipboard::get_text(),
                _ => Default::default(),
            };
            let paste = core::str::from_utf8(&held).unwrap_or("");
            self.desk.key(key, shift, paste, &mut Door);
        }
    }

    /// Whether what was drawn last is still to be shown. The pointer says
    /// where it is more often than the desktop shows a frame, and what is
    /// drawn over by the next drawing was drawn for nobody.
    fn waits(&self, now: u64) -> bool {
        let (frames, at) = self.drawn;
        frames == compositor::draw_call_count() && now.saturating_sub(at) < SHOWN_MS
    }

    /// Draws what changed into the window's pixels and damages those parts.
    fn draw(&mut self, now: u64, look: Look, still: bool) {
        let mut parts = alloc::vec::Vec::new();
        let mut client = Rect {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        };
        compositor::with_window_mut(FILES_WINDOW, |w| {
            let desk = &mut self.desk;
            if self.surface.replace(w.surf_off) != Some(w.surf_off) {
                desk.painter.forget();
                desk.dirty = true;
            }
            desk.fit((w.surf_w, w.surf_h), look, still);
            if !desk.dirty && !desk.moving {
                return false;
            }
            let Some(pixels) = crate::ui::window::surf_slice_mut(w.surf_off, w.surf_w, w.surf_h)
            else {
                return false;
            };
            client = w.client_rect();
            desk.dirty = false;
            let scene = view::show(desk);
            parts = desk.painter.draw(scene, pixels);
            desk.album.ask(&mut Door);
            desk.look_again();
            !parts.is_empty()
        });
        if !parts.is_empty() {
            self.drawn = (compositor::draw_call_count(), now);
        }
        for part in parts {
            compositor::damage_rect(client.x + part.x0, client.y + part.y0, part.w(), part.h());
        }
    }
}

/// Whether keys are the window's: it is in view, has the focus, and the
/// desktop (its palette, a menu, a window being arranged) has none of them.
pub fn has_keyboard() -> bool {
    compositor::focused_id() == Some(FILES_WINDOW)
        && !crate::ui::input::desktop_has_keys()
        && client().is_some()
}

/// Whether a key that is otherwise the desktop's is the window's while it
/// has the keyboard: F2 gives a file another name.
pub fn composes_with(key: &KeyEvent) -> bool {
    matches!(key, KeyEvent::F2)
}

/// A key recorded while the window has the keyboard. What it does is done
/// in the next step.
pub fn take_key(key: KeyEvent, shift: bool) {
    let _ = KEYS.lock().push_back((key, shift));
    changed();
}

/// Whether a key was taken after the last step: the next one comes at once.
pub fn keys_wait() -> bool {
    let queued = !KEYS.lock().is_empty();
    queued && HELD.lock().is_some()
}

/// The presses of the left button that went to windows, and where the
/// pointer is while one is held.
pub fn pointer(routed: &Routed, x: i32, y: i32) {
    let Some(client) = client() else {
        return;
    };
    let ctrl = keyboard::ctrl_is_held();
    let over = inside(x, y);
    let mut held = HELD.lock();
    let Some(held) = held.as_mut() else {
        return;
    };
    let desk = &mut held.desk;
    for &(px, py, down) in &routed.window {
        let at = (px - client.x, py - client.y);
        if !down {
            if desk.holds() {
                desk.drag(at.0, at.1, ctrl);
                desk.release(at.0, at.1, &mut Door);
            }
        } else if inside(px, py).is_some() {
            let clicks = CLICKS.lock().press(now_ms(), px, py);
            desk.press(at, clicks, keyboard::shift_is_held(), ctrl, &mut Door);
        } else {
            CLICKS.lock().reset();
        }
    }
    if desk.holds() {
        if routed.lost || routed.owner != Owner::Window {
            desk.let_go();
        } else {
            desk.drag(x - client.x, y - client.y, ctrl);
        }
    } else if let Some((x, y)) = over {
        desk.hover(x, y);
    } else {
        desk.leave();
    }
}

/// The wheel turned. True when the window took it.
pub fn wheel(lines: i32) -> bool {
    let (x, y) = crate::drivers::framebuffer::cursor_xy_px();
    if inside(x as i32, y as i32).is_none() {
        return false;
    }
    if let Some(held) = HELD.lock().as_mut() {
        let by = held.desk.look.px(64.0);
        held.desk.wheel(-lines as f32 * by);
    }
    changed();
    true
}

/// The right button at a place over the window. True when it shows a menu of
/// its own.
pub fn menu(x: i32, y: i32) -> bool {
    let Some((x, y)) = inside(x, y) else {
        return false;
    };
    if let Some(held) = HELD.lock().as_mut() {
        held.desk.menu_at(x, y, &mut Door);
    }
    changed();
    true
}

/// The pointer's shape over the window; `None` elsewhere.
pub fn cursor(x: i32, y: i32) -> Option<CursorShape> {
    let held = HELD.lock();
    let desk = &held.as_ref()?.desk;
    if desk.carry.is_some() {
        return Some(CursorShape::Grabbing);
    }
    let (x, y) = inside(x, y)?;
    Some(match desk.zone_at(x, y) {
        Zone::Search => CursorShape::IBeam,
        Zone::Name(_) if desk.rename.is_some() => CursorShape::IBeam,
        _ => CursorShape::Arrow,
    })
}

/// When the shell should wake for the window.
pub fn deadline() -> Option<u64> {
    let next = NEXT_MS.load(Ordering::Relaxed);
    (next != 0).then_some(next)
}

/// Once per step of the shell's loop: what the keeper said, the keys recorded
/// since the last one, what is due by now, and the drawing of what changed.
pub fn step(now: u64) {
    let mut slot = HELD.lock();
    let Some(held) = slot.as_mut() else {
        return;
    };
    if !compositor::window_open(FILES_WINDOW) {
        *slot = None;
        drop(slot);
        KEYS.lock().clear();
        NEXT_MS.store(0, Ordering::Relaxed);
        shell_feed::set_input(shell_feed::InputOwner::Files, None);
        return keeper::close();
    }
    let focused = has_keyboard();
    let shown = client().is_some();
    let desk = &mut held.desk;
    if desk.focused != focused {
        desk.focused = focused;
        desk.dirty = true;
    }
    let cfg = crate::ui::shell::shell_config();
    desk.zone_ms = i64::from(cfg.utc_offset_min) * 60_000;
    let ahead = (shell_feed::wall_clock_s() * 1000) as i64 - now as i64;
    if (ahead - desk.ahead_ms).abs() > 1500 {
        desk.ahead_ms = ahead;
        desk.dirty = true;
    }
    let grown = compositor::is_maximized(FILES_WINDOW);
    if desk.grown != grown {
        desk.grown = grown;
        desk.dirty = true;
    }
    held.hear(now);
    held.keys(now);
    let desk = &mut held.desk;
    // Letters go in as they are where none are written.
    shell_feed::set_input(
        shell_feed::InputOwner::Files,
        focused.then(|| {
            let mut said = ShellInputV1::EMPTY;
            said.kana = desk.kana();
            said
        }),
    );
    *SHOWN.lock() = (desk.list, desk.order);
    let acts = core::mem::take(&mut desk.acts);
    let next = if !shown {
        held.surface = None;
        None
    } else if (desk.moving || desk.dirty) && held.waits(now) {
        Some(now + LOOK_MS)
    } else {
        held.desk.tick(now, &mut Door);
        held.draw(now, look(), !cfg.motion);
        let desk = &held.desk;
        if desk.moving || desk.dirty {
            Some(now + FRAME_MS)
        } else {
            desk.next_ms()
        }
    };
    NEXT_MS.store(next.unwrap_or(0), Ordering::Relaxed);
    drop(slot);
    for act in acts {
        match act {
            Act::Carry => crate::ui::dispatch::carry_client_window(FILES_WINDOW),
            Act::Grow => compositor::toggle_maximize(FILES_WINDOW),
            Act::Shrink => {
                compositor::minimize_window(FILES_WINDOW);
            }
            Act::Close => crate::ui::shell_palette::close_window(FILES_WINDOW),
            Act::Text(text) => {
                let _ = crate::ui::clipboard::set_text(&text);
            }
        }
    }
}
