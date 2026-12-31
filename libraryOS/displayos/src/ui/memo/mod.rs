//! The Memo window: where documents are written.
//!
//! It is one of DisplayOS's own windows, like the terminals after the
//! first. Its text, keys and drawing are `editor` (with `buffer`, `wrap` and
//! `view`, all pure); this file connects it to the window, the keyboard, the
//! pointer, the clipboard and the document store. Keys come in where input
//! is recorded and are only queued there: what they do, and the drawing, is
//! done in the shell's own step, with no lock of the window manager held.
//!
//! Japanese is composed by a composer of the window's own (`ui::ime`), given
//! the keys first, the way a terminal's prompt does it (`ui::text_target`).

pub mod buffer;
pub(crate) mod counts;
pub mod editor;
mod pipeline;
#[cfg(feature = "live-sentence-trial")]
mod trial;
pub mod view;
pub mod wrap;

use crate::drivers::keyboard::{self, KeyEvent};
use crate::storage::documents::{self, News};
use crate::ui::compositor::{self, MEMO_WINDOW};
use crate::ui::ime::Composer;
use crate::ui::pointer::{Owner, Routed, clicks::Clicks};
use crate::ui::shell::{ShellFontV1, ShellNoticeKindV1};
use crate::ui::text::vector::VectorFace;
use crate::util::sync::Mutex;
use alloc::format;
use alloc::string::String;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use editor::{Composing, Editor, Effect, Key};
#[cfg(feature = "live-sentence-trial")]
pub(crate) use trial::trial_state;

/// A key as it was pressed: with or without Shift.
type Pressed = (KeyEvent, bool);

static EDITOR: Mutex<pipeline::Workspace> = Mutex::new(pipeline::Workspace::new());
/// Keys recorded and not handled yet.
static KEYS: Mutex<heapless::Deque<Pressed, 128>> = Mutex::new(heapless::Deque::new());
static DROPPED: AtomicU64 = AtomicU64::new(0);
/// Something about the window may look different now.
static DIRTY: AtomicBool = AtomicBool::new(false);
/// When the window wants to be woken next; 0 when it does not.
static NEXT_MS: AtomicU64 = AtomicU64::new(0);
/// The window was in view at the last step.
static WAS_SHOWN: AtomicBool = AtomicBool::new(false);
static CLICKS: Mutex<Clicks> = Mutex::new(Clicks::NONE);
/// What is being composed, in the page, a name or the search field:
/// whichever of them takes text.
static PREEDIT: AtomicBool = AtomicBool::new(false);

fn now_ms() -> u64 {
    crate::orchestrator::monotonic_ms()
}

pub(crate) fn look() -> view::Look {
    let cfg = crate::ui::shell::shell_config();
    let th = cfg.theme;
    view::Look {
        paper: th.tile,
        side: th.bar,
        ink: th.ink,
        soft: th.ink_soft,
        faint: th.ink_faint,
        line: th.line,
        line_alpha: th.line_alpha,
        accent: cfg.accent(),
        caret: cfg.term_caret(),
        ok: th.ok,
        attention: th.attention,
        face: match th.font {
            ShellFontV1::Cantarell => VectorFace::Cantarell,
            ShellFontV1::Inter => VectorFace::Inter,
            ShellFontV1::Mono => VectorFace::FiraMono,
        },
        scale: view::text_scale(th.font_scale, crate::drivers::framebuffer::UI_SCALE),
    }
}

/// The client area on the screen, while the window is in view.
fn client() -> Option<crate::ui::window::Rect> {
    let mut rect = None;
    compositor::with_window_mut(MEMO_WINDOW, |w| {
        rect = w.visible.then(|| w.client_rect());
        false
    });
    rect
}

/// Whether keys are the window's: it is in view, has the focus, and the
/// desktop (its palette, a menu, a window being arranged) has none of them.
pub fn has_keyboard() -> bool {
    compositor::focused_id() == Some(MEMO_WINDOW)
        && !crate::ui::input::desktop_has_keys()
        && client().is_some()
}

/// Whether a key that is otherwise the desktop's belongs to what is being
/// composed: F7 turns it into katakana.
pub fn composes_with(key: &KeyEvent) -> bool {
    matches!(key, KeyEvent::F7) && PREEDIT.load(Ordering::Acquire)
}

fn changed() {
    DIRTY.store(true, Ordering::Release);
    crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty("memo"));
}

/// A key recorded while the window has the keyboard. What it does is done
/// in the next step.
pub fn take_key(key: KeyEvent, shift: bool) {
    #[cfg(feature = "live-sentence-trial")]
    crate::runtime::live_trial::received(&key);
    let queued = KEYS.lock().push_back((key, shift));
    if queued.is_err() {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
    changed();
}

/// Whether a version of the desktop does this that may still fall and leave
/// the one before it to go on.
pub(crate) fn on_trial() -> bool {
    #[cfg(all(
        target_arch = "aarch64",
        target_os = "none",
        not(feature = "resident-images")
    ))]
    return crate::runtime::r#loop::live::on_trial();
    #[cfg(not(all(
        target_arch = "aarch64",
        target_os = "none",
        not(feature = "resident-images")
    )))]
    false
}

/// A key caught by the last input pump belongs to the memo queue, not
/// to the shell line. Never spin if the editor could not be constructed.
pub(crate) fn ready_to_edit() -> bool {
    let queued = !KEYS.lock().is_empty();
    queued && EDITOR.lock().as_ref().is_some()
}

fn key_of((key, shift): Pressed) -> Option<Key> {
    Some(match key {
        KeyEvent::Char(ch) => Key::Char(ch),
        KeyEvent::Enter => Key::Enter,
        KeyEvent::Tab => Key::Tab,
        KeyEvent::Esc => Key::Escape,
        KeyEvent::Backspace => Key::Backspace,
        KeyEvent::Delete => Key::Delete,
        KeyEvent::Left => Key::Left,
        KeyEvent::Right => Key::Right,
        KeyEvent::Up | KeyEvent::CtrlUp => Key::Up,
        KeyEvent::Down | KeyEvent::CtrlDown => Key::Down,
        KeyEvent::WordLeft => Key::WordLeft,
        KeyEvent::WordRight => Key::WordRight,
        KeyEvent::Home => Key::Home,
        KeyEvent::End | KeyEvent::CtrlE => Key::End,
        KeyEvent::PageUp => Key::PageUp,
        KeyEvent::PageDown => Key::PageDown,
        KeyEvent::CtrlA => Key::SelectAll,
        KeyEvent::CtrlC => Key::Copy,
        KeyEvent::CtrlX => Key::Cut,
        KeyEvent::CtrlV => Key::Paste(String::from(
            core::str::from_utf8(&crate::ui::clipboard::get_text()).ok()?,
        )),
        KeyEvent::CtrlShiftZ => Key::Redo,
        KeyEvent::CtrlZ if shift => Key::Redo,
        KeyEvent::CtrlZ => Key::Undo,
        KeyEvent::CtrlY => Key::Redo,
        KeyEvent::CtrlS => Key::Save,
        KeyEvent::CtrlN => Key::New,
        KeyEvent::CtrlF => Key::Find,
        KeyEvent::CtrlL => Key::Counts,
        KeyEvent::CtrlD => Key::ToggleTask,
        KeyEvent::Chord {
            ch: 'b',
            ctrl: true,
            alt: false,
        } => Key::RunCpp,
        KeyEvent::Chord {
            ch: 'g',
            ctrl: true,
            alt: false,
        } => Key::NextTask,
        KeyEvent::CtrlO => Key::List,
        KeyEvent::CtrlR => Key::Rename,
        KeyEvent::CtrlK => Key::KillLine,
        KeyEvent::CtrlU => Key::KillStart,
        KeyEvent::CtrlW => Key::KillWord,
        _ => return None,
    })
}

/// What the composer holds, for drawing.
fn composing(composer: &Composer) -> Composing {
    let mut shown = Composing {
        preedit: composer.preedit().to_vec(),
        caret: composer.caret(),
        phrase: composer.focused(),
        ..Composing::default()
    };
    if let Some(view) = composer.candidates() {
        shown.candidates = view
            .items
            .iter()
            .map(|item| AsRef::<[char]>::as_ref(item).iter().collect())
            .collect();
        (shown.selected, shown.first, shown.total) = (view.selected, view.first, view.total);
    }
    shown
}

/// Commit the current preedit before a pointer or window move.
fn finish_composing() {
    EDITOR.lock().finish();
}

/// Does what the editor asked for. The editor is not locked here: an answer
/// may come back into it at once.
fn carry_out() {
    loop {
        let Some(effect) = EDITOR.lock().next_effect(on_trial()) else {
            return;
        };
        match effect {
            Effect::RunCpp { source, input } => {
                use crate::ui::{shell_palette, terminal};
                match crate::runtime::run_job::start_cpp(source, input) {
                    Ok(()) => {
                        let window = terminal::session_windows()[terminal::active_session()]
                            .unwrap_or(compositor::DESKTOP_WINDOW);
                        if window == compositor::DESKTOP_WINDOW {
                            terminal::surface_console_set_visible(true);
                        }
                        shell_palette::pick(window);
                    }
                    Err(why) => {
                        crate::ui::shell_feed::notify(ShellNoticeKindV1::Attention, &why);
                    }
                }
            }
            Effect::Copy(text) => {
                let _ = crate::ui::clipboard::set_text(&text);
            }
            Effect::Ask(job) => {
                if let Err(why) = documents::request(editor::ASKER, job.clone())
                    && let Some(editor) = EDITOR.lock().as_mut()
                {
                    editor.refused(job, why, now_ms());
                }
            }
        }
    }
}

/// Opens the window, with the document titled `title` or the one used last.
pub fn open(title: Option<&str>) {
    open_with(|editor| editor.open(title, now_ms()));
}

/// Opens the window with a document the palette offered.
pub fn open_id(id: u16) {
    open_with(|editor| editor.open_id(id, now_ms()));
}

fn open_with(f: impl FnOnce(&mut Editor)) {
    if !compositor::open_memo_window() {
        crate::ui::shell_feed::notify(
            ShellNoticeKindV1::Attention,
            "ノートの窓を開く場所がありません。先にほかの窓を閉じてください",
        );
        return;
    }
    finish_composing();
    let cpp = crate::runtime::run_job::cpp_available();
    {
        let mut guard = EDITOR.lock();
        let Some(editor) = guard.open(|| Editor::new(look())) else {
            drop(guard);
            crate::ui::shell_feed::notify(
                ShellNoticeKindV1::Attention,
                "ノートを開けませんでした。起動し直すと開けることがあります",
            );
            return;
        };
        editor.set_cpp_available(cpp);
        editor.forget_drawn();
        f(editor);
        guard.observe();
    }
    carry_out();
    changed();
}

/// What happened to the documents is kept among the messages, where it can
/// be read after the window's own line moved on. Text that is kept as it is
/// typed says nothing, unless it can not be and the window is not there to
/// say so.
fn announce(news: &News) {
    use ShellNoticeKindV1::{Attention, Ok as Success};
    use documents::Job;
    let (kind, text) = match news {
        News::Saved { title, version, .. } => (
            Success,
            format!("ノートを保存しました（v{version}）: {title}"),
        ),
        News::Renamed { title, .. } => (Success, format!("ノートの名前を変えました: {title}")),
        News::Trashed { title, .. } => (Success, format!("ノートをゴミ箱に入れました: {title}")),
        News::Restored { title, .. } => (Success, format!("ノートを元に戻しました: {title}")),
        News::Removed { count, .. } => (Success, format!("ノートを完全に消しました: {count} 件")),
        News::Failed { job, why, .. } => {
            let what = match job {
                Job::List | Job::Read { .. } => return,
                Job::Keep { .. } if client().is_some() => return,
                Job::Keep { .. } => "保存していない文の控えを取れませんでした",
                Job::Write { .. } | Job::Add { .. } => "ノートを保存できませんでした",
                _ => "ノートを変更できませんでした",
            };
            (Attention, format!("{what}: {}", why.words()))
        }
        _ => return,
    };
    crate::ui::shell_feed::notify(kind, &text);
}

/// What became of something the window asked the store for.
pub fn told(news: News) {
    #[cfg(feature = "live-sentence-trial")]
    crate::runtime::live_trial::heard(&news);
    announce(&news);
    {
        let mut guard = EDITOR.lock();
        let Some(editor) = guard.as_mut() else {
            return;
        };
        documents::with_index(|index| editor.list(index));
        editor.told(news, now_ms());
        guard.observe();
    }
    carry_out();
    changed();
}

/// A command changed the documents.
pub fn documents_changed() {
    {
        let mut guard = EDITOR.lock();
        let Some(editor) = guard.as_mut() else {
            return;
        };
        documents::with_index(|index| editor.follow(index, now_ms()));
        guard.observe();
    }
    carry_out();
    changed();
}

pub fn has_unsaved() -> bool {
    EDITOR
        .lock()
        .as_ref()
        .is_some_and(|editor| editor.has_unsaved())
}

/// Keeps every text that was typed and not saved, now.
pub fn keep_unsaved() {
    if let Some(editor) = EDITOR.lock().as_mut() {
        editor.keep_unsaved(true, now_ms());
    }
    carry_out();
}

/// The presses of the left button that went to windows, and where the
/// pointer is while one is held.
pub fn pointer(routed: &Routed, x: i32, y: i32) {
    let Some(client) = client() else {
        return;
    };
    // A press can select a different page or move the insertion point
    // without draining a single key. Publish the final pointer state once
    // without attributing any deliveries to it.
    let mut moved = false;
    for &(px, py, down) in &routed.window {
        if !down {
            if let Some(editor) = EDITOR.lock().as_mut()
                && editor.dragging()
            {
                editor.drag(px - client.x, py - client.y, now_ms());
                editor.release();
                moved = true;
                changed();
            }
            continue;
        }
        let inside = crate::ui::window::hit_rect(client, px, py)
            && crate::ui::dispatch::frame_edge_at(px, py).is_none()
            && compositor::topmost_at(px, py) == Some(MEMO_WINDOW);
        if !inside {
            CLICKS.lock().reset();
            continue;
        }
        let counts = EDITOR
            .lock()
            .as_mut()
            .is_some_and(|editor| editor.over_counts(px - client.x, py - client.y));
        if !counts {
            finish_composing();
        }
        let clicks = CLICKS.lock().press(now_ms(), px, py);
        if let Some(editor) = EDITOR.lock().as_mut() {
            let shift = keyboard::shift_is_held();
            editor.press(px - client.x, py - client.y, clicks, shift, now_ms());
            moved = true;
        }
        carry_out();
        changed();
    }
    let mut guard = EDITOR.lock();
    if let Some(editor) = guard.as_mut()
        && editor.dragging()
    {
        if routed.lost || routed.owner != Owner::Window {
            editor.release();
        } else {
            let before = editor.active_position();
            editor.drag(x - client.x, y - client.y, now_ms());
            moved |= before != editor.active_position();
        }
        changed();
    }
    if moved {
        guard.observe();
    }
}

/// The wheel turned: over the window it moves the page or the list.
pub fn wheel(lines: i32) -> bool {
    let Some(client) = client() else {
        return false;
    };
    let (x, y) = crate::drivers::framebuffer::cursor_xy_px();
    let (x, y) = (x as i32, y as i32);
    if !crate::ui::window::hit_rect(client, x, y)
        || compositor::topmost_at(x, y) != Some(MEMO_WINDOW)
        || crate::ui::shell_palette::is_open()
    {
        return false;
    }
    if let Some(editor) = EDITOR.lock().as_mut() {
        editor.wheel(x - client.x, y - client.y, -lines * 3);
    }
    changed();
    true
}

/// Whether the pointer at a place of the screen is over the page's text.
pub fn over_text(x: i32, y: i32) -> bool {
    let Some(client) = client() else {
        return false;
    };
    crate::ui::window::hit_rect(client, x, y)
        && compositor::topmost_at(x, y) == Some(MEMO_WINDOW)
        && EDITOR
            .lock()
            .as_mut()
            .is_some_and(|editor| editor.over_text(x - client.x, y - client.y))
}

/// When the shell should wake for the window.
pub fn deadline() -> Option<u64> {
    let next = NEXT_MS.load(Ordering::Relaxed);
    (next != 0).then_some(next)
}

/// Once per step of the shell's loop: the keys recorded since the last one,
/// what is due by now, and the drawing of what changed.
pub fn step(now: u64) {
    if EDITOR.lock().as_ref().is_none() {
        return;
    }
    // A version fell with this one half done, or with what one had asked for.
    let mut again = EDITOR.lock().take_back();
    carry_out();
    loop {
        #[cfg(feature = "live-sentence-trial")]
        let first = again.is_none();
        let Some(pressed) = again.or_else(|| KEYS.lock().front().copied()) else {
            break;
        };
        // It leaves the queue once it is held: there may be no memory to.
        if on_trial() {
            EDITOR.lock().hold(pressed);
        }
        if again.take().is_none() {
            KEYS.lock().pop_front();
        }
        #[cfg(feature = "live-sentence-trial")]
        crate::runtime::live_trial::begins(&pressed.0, first);
        {
            let mut editor = EDITOR.lock();
            let effects = editor.press(pressed, now);
            editor.done(effects);
        }
        #[cfg(feature = "live-sentence-trial")]
        crate::runtime::live_trial::done();
        carry_out();
    }
    let shown = client().is_some();
    // A spatial cover retains the actual window. Do not commit a preedit
    // or trigger a close-time save on F4. Keep ticking ordinary autosave.
    let retained = shown || compositor::memo_covered_by_city();
    if WAS_SHOWN.swap(retained, Ordering::AcqRel) && !retained {
        finish_composing();
        keep_unsaved();
    }
    let focused = has_keyboard();
    // The candidates are shown where they are composed; the bottom bar says
    // which way the keys go in, as it does for a terminal.
    crate::ui::shell_feed::set_input(
        crate::ui::shell_feed::InputOwner::Memo,
        focused.then(|| {
            let mut said = crate::ui::shell::ShellInputV1::EMPTY;
            said.kana = EDITOR.lock().enabled();
            said
        }),
    );
    let look = look();
    let motion = crate::ui::shell::shell_config().motion;
    let mut next = None;
    let mut redraw = DIRTY.swap(false, Ordering::AcqRel);
    if let Some(editor) = EDITOR.lock().as_mut() {
        next = editor.tick(now);
        let (caret, blink) = if focused && motion {
            let phase = crate::ui::terminal::caret_phase(now, editor.moved_ms());
            (phase.shown, phase.next_ms)
        } else {
            (true, None)
        };
        redraw |= editor.set_caret(caret, focused);
        next = [next, blink].into_iter().flatten().min();
    }
    carry_out();
    NEXT_MS.store(next.unwrap_or(0), Ordering::Relaxed);
    if shown {
        draw(look, redraw);
    }
}

/// Draws what changed into the window's pixels and damages those parts.
fn draw(look: view::Look, redraw: bool) {
    let mut parts = alloc::vec::Vec::new();
    let mut client = crate::ui::window::Rect {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    };
    compositor::with_window_mut(MEMO_WINDOW, |w| {
        let mut guard = EDITOR.lock();
        let Some(editor) = guard.as_mut() else {
            return false;
        };
        let fitted = editor.fit(w.surf_w, w.surf_h, look);
        if !fitted && !redraw {
            return false;
        }
        let Some(pixels) = crate::ui::window::surf_slice_mut(w.surf_off, w.surf_w, w.surf_h) else {
            return false;
        };
        client = w.client_rect();
        parts = editor.draw(pixels);
        !parts.is_empty()
    });
    for part in parts {
        compositor::damage_rect(client.x + part.x, client.y + part.y, part.w, part.h);
    }
}
