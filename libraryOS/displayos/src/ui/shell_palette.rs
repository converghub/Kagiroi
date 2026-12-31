//! Puts what the pointer and the keyboard do on the shell into effect: the
//! composition, the pointer state, the saved composition and the redraw.
//! The decisions are the shell's pure functions (`ui::shell`); this is the
//! part that touches the running system.

use crate::drivers::keyboard::KeyEvent;
use crate::shell::program_keys::OverAll;
use crate::ui::ime::Composer;
use crate::ui::shell::{
    self, ShellChangeSourceV1, ShellCommandV1, ShellConfigV1, ShellFocusV1, ShellIoV1,
    ShellOutcomeV1, ShellPaletteKeyV1, ShellSettingsKeyV1, ShellSheetV1, ShellUiV1, ShellViewV1,
};
use core::sync::atomic::{AtomicBool, Ordering};

/// A command line the shell handed over and the terminal has not taken yet.
/// One at a time: a second one before the first is taken replaces it.
static RUN: crate::util::sync::Mutex<Option<ShellCommandV1>> = crate::util::sync::Mutex::new(None);

/// Takes the command line the shell handed over, if there is one. The
/// terminal's input loop calls this and submits the line as typed input, so
/// it passes everything a typed line passes.
pub fn take_run() -> Option<ShellCommandV1> {
    RUN.lock().take()
}

pub fn has_pending_run() -> bool {
    RUN.lock().is_some()
}

/// A pointer release may happen during rendering. Leave package resolution
/// for the input step, apart from command lines that stop a terminal's pager.
static FILE_SEARCH: crate::util::sync::Mutex<Option<shell::ShellFileSearchV1>> =
    crate::util::sync::Mutex::new(None);

pub(crate) fn take_file_search() -> Option<shell::ShellFileSearchV1> {
    FILE_SEARCH.lock().take()
}

/// The composer of the palette's field, while the palette is open.
static COMPOSER: crate::util::sync::Mutex<Composer> =
    crate::util::sync::Mutex::new(Composer::new());

/// Whether Japanese goes into the search a desk opens next. While no text has
/// the keyboard, the keys that switch it switch this.
static DESK_KANA: AtomicBool = AtomicBool::new(false);

/// The composer of what is typed in the settings view.
static SETTINGS_COMPOSER: crate::util::sync::Mutex<Composer> =
    crate::util::sync::Mutex::new(Composer::new());

/// The composer of what is typed into a sample of the parts view.
static PARTS_COMPOSER: crate::util::sync::Mutex<Composer> =
    crate::util::sync::Mutex::new(Composer::new());

/// Dawn window id that hosts the shell.
const SHELL_WINDOW_ID: u16 = 6;

/// True while the command palette is open and owns the keyboard.
pub fn is_open() -> bool {
    shell::shell_ui().palette.is_some()
}

/// True while an open sheet takes the place of the windows, on the shell's
/// own surface. Over a desk it lies above them, and they stay in view.
pub fn hides_windows() -> bool {
    let ui = shell::shell_ui();
    ui.palette.is_some() && !crate::ui::shell_search::lies_over(&ui)
}

/// Says what was changed about the desktop and that it can be taken back.
/// What is typed answers in the terminal; what the pointer or the palette
/// does has only this.
fn announce_change() {
    let what = shell::with_shell_changes(|changes| {
        changes
            .undo_label()
            .map(|label| alloc::format!("{label}（Ctrl+P から取り消せます）"))
    });
    if let Some(what) = what {
        crate::ui::shell_feed::notify(shell::ShellNoticeKindV1::Info, &what);
    }
}

/// Keeps what a person changed by hand: it is there at the next start
/// without being asked for. What is typed at the terminal, or done by a
/// program, is kept only by `shell save`.
fn keep(before: &ShellConfigV1, source: ShellChangeSourceV1) {
    use ShellChangeSourceV1 as From;
    let by_hand = match source {
        From::Settings => true,
        // At the bench the terminal is where one saves.
        From::Palette | From::Pointer | From::Undo | From::Redo => shell::shell_ui().desk,
        // The dock keeps its own.
        From::Dock | From::Typed | From::Program | From::Internal => false,
    };
    if by_hand && crate::ui::shell_store::keep(before, &shell::shell_config()).is_err() {
        crate::ui::shell_feed::notify(
            shell::ShellNoticeKindV1::Attention,
            "設定の変更を保存できませんでした",
        );
    }
}

/// Takes the last change of the composition back, or does it again. Returns
/// true when the composition in effect changed.
fn step(undo: bool) -> bool {
    use shell::ShellNoticeKindV1::{Attention, Ok as Success};
    match shell::step_shell_config(undo, crate::orchestrator::monotonic_ms()) {
        Ok(step) => {
            let text = if undo {
                alloc::format!("取り消しました: {}", step.what())
            } else {
                alloc::format!("やり直しました: {}", step.what())
            };
            crate::ui::shell_feed::notify(Success, &text);
            keep(
                &step.before,
                if undo {
                    ShellChangeSourceV1::Undo
                } else {
                    ShellChangeSourceV1::Redo
                },
            );
            step.before != step.after
        }
        Err(refused) => {
            crate::ui::shell_feed::notify(Attention, refused.text(undo));
            false
        }
    }
}

/// Tells the program whose panel is on trial in `cfg` what the person wants
/// made better: what is said of that, or why it was not told.
pub fn tell_asker(
    cfg: &ShellConfigV1,
    word: &str,
) -> Result<alloc::string::String, alloc::string::String> {
    let by = cfg.trial.and_then(|trial| trial.by());
    let by = by.ok_or("プログラムが試しに出したパネルはありません")?;
    crate::runtime::panel_asks::fix(by, word)?;
    let name = by.name.as_str();
    Ok(match word.trim() {
        "" => alloc::format!("{name} に「直して」と伝えました"),
        word => alloc::format!("{name} に「{word}」と伝えました"),
    })
}

/// Gives a command line to the terminal as if it had been typed there.
pub(crate) fn run(command: ShellCommandV1) {
    *RUN.lock() = Some(command);
    crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty("shell-run"));
}

/// Puts an outcome's composition into effect and does its file work.
/// `before` is the composition the outcome started from, and `source` the
/// surface it came from. Returns true when the composition in effect changed.
pub fn carry_out(
    before: ShellConfigV1,
    outcome: &ShellOutcomeV1,
    source: ShellChangeSourceV1,
) -> bool {
    let fs = libos_common::fs::global_fs();
    let mut next = outcome.cfg;
    let mut stepped = false;
    let mut loaded = None;
    match outcome.io {
        #[cfg(all(
            debug_assertions,
            feature = "reader-restart",
            not(target_arch = "wasm32")
        ))]
        Some(ShellIoV1::Reader(press)) => {
            crate::storage::persistence::reader_press(press);
        }
        Some(ShellIoV1::Undo) => {
            stepped = step(true);
            next = before;
        }
        Some(ShellIoV1::Redo) => {
            stepped = step(false);
            next = before;
        }
        Some(ShellIoV1::Fix(word)) => {
            use shell::ShellNoticeKindV1::{Attention, Ok as Success};
            let (kind, said) = match tell_asker(&before, word.as_str()) {
                Ok(said) => (Success, said),
                Err(why) => (Attention, why),
            };
            crate::ui::shell_feed::notify(kind, &said);
        }
        Some(ShellIoV1::Program(at)) => {
            if let Some(command) = crate::ui::shell_sources::program_command(at) {
                run(command);
            }
        }
        Some(ShellIoV1::FindFiles(search)) => {
            *FILE_SEARCH.lock() = Some(search);
            crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty(
                "shell-find-files",
            ));
        }
        Some(ShellIoV1::Again) => crate::runtime::launch_report::reopen(),
        Some(ShellIoV1::Update(press)) => crate::shell::commands::pkg_live_press(press),
        // The palette is off the screen by then.
        Some(ShellIoV1::Picture(window)) => {
            crate::runtime::picture::take(window, 400);
        }
        Some(ShellIoV1::Overview) => crate::ui::shell_overview::toggle(),
        Some(ShellIoV1::Welcome) => crate::ui::shell_welcome::open(),
        Some(ShellIoV1::Files) => crate::ui::files::open(None),
        Some(ShellIoV1::ShutDown | ShellIoV1::Restart) => {
            use crate::runtime::machine_power_core::PowerAction;
            let action = if outcome.io == Some(ShellIoV1::ShutDown) {
                PowerAction::Off
            } else {
                PowerAction::Restart
            };
            crate::runtime::machine_power::request(action, false);
        }
        Some(ShellIoV1::Save) => {
            let saved = crate::ui::shell_store::save(&outcome.cfg);
            if source == ShellChangeSourceV1::Settings {
                // The settings view says it saved; the bar says when the disk
                // has it, and only what went wrong is told here.
                if !matches!(saved, Ok(crate::ui::shell_store::Kept::Queued)) {
                    let report = crate::ui::shell_store::save_report(saved);
                    crate::ui::shell_feed::notify(
                        shell::ShellNoticeKindV1::Attention,
                        report.trim_start_matches("shell: ").trim_end(),
                    );
                }
            } else {
                crate::drivers::framebuffer::write_str(crate::ui::shell_store::save_report(saved));
            }
        }
        Some(ShellIoV1::Load) => {
            // The JSON file, or the text form saved before it.
            let saved = [shell::SHELL_SETTINGS_FILE, shell::SHELL_CONFIG_FILE]
                .into_iter()
                .find_map(|name| fs.read_all(name).ok())
                .and_then(|bytes| {
                    core::str::from_utf8(bytes.as_slice())
                        .ok()
                        .and_then(|text| shell::parse_shell_settings(text).ok())
                });
            match saved {
                Some(saved) => {
                    next = shell::ShellConfigV1 {
                        arrangement: shell::ShellArrangementV1::NONE,
                        ..saved
                    };
                    loaded = Some(saved);
                }
                None => crate::drivers::framebuffer::write_str("shell: 読める保存がありません\n"),
            }
        }
        None => {}
    }
    // A window that becomes a tile of a pane: the split is recorded first,
    // so that the tile coming into view does not take the terminal's part.
    if outcome.tile.is_some_and(|(_, tiled)| tiled) && outcome.ui.panes.is_some() {
        let mut ui = shell::shell_ui();
        ui.panes = outcome.ui.panes;
        ui.view = ShellViewV1::Terminal;
        let _ = shell::set_shell_ui(ui);
    }
    if let Some((window, tiled)) = outcome.tile {
        let _ = crate::ui::compositor::set_window_tiled(window, tiled);
        crate::ui::shell_feed::request_refresh();
    }
    if let Some(window) = outcome.close {
        close_window(window);
    }
    if let Some(window) = outcome.minimize {
        let _ = crate::ui::compositor::minimize_window(window);
    }
    if outcome.clear {
        crate::ui::compositor::clear_or_restore();
    }
    if let Some((tab, before)) = outcome.reorder {
        crate::ui::shell_feed::move_tab(tab, before);
    }
    if let Some(window) = outcome.arrange {
        crate::ui::window_keys::begin(window);
    }
    if outcome.open && !crate::shell::terminal_sessions::open_terminal() {
        crate::ui::shell_feed::notify(
            shell::ShellNoticeKindV1::Attention,
            "これ以上端末を開けません",
        );
    }
    match outcome.focus {
        Some(ShellFocusV1::Terminal) => {
            // The terminal is in the work area, under the tiles; in a
            // split it has its own part and the tile stays.
            if outcome.ui.panes.is_none() {
                crate::ui::compositor::tiles_step_back();
            }
            // Neither what lies over it: it would be typed into blind. A desk
            // shows it as a page, in front of all windows; on the home
            // nothing is typed, and windows lie on it.
            if outcome.ui.view != ShellViewV1::Home {
                if outcome.ui.desk {
                    crate::ui::compositor::floats_step_aside();
                } else {
                    crate::ui::compositor::floats_uncover_terminal();
                }
            }
            crate::ui::compositor::set_focus(Some(SHELL_WINDOW_ID));
            // The tabs show who has the keyboard: without waiting for the
            // next sample.
            crate::ui::shell_feed::request_refresh();
        }
        Some(ShellFocusV1::WindowId(id)) => {
            // Only a window that is still listed: it may have closed since
            // the palette opened.
            let snap = crate::ui::shell_feed::snapshot();
            let listed = (snap.window_count as usize).min(snap.windows.len());
            if snap.windows[..listed].iter().any(|window| window.id == id) {
                front(id);
            }
        }
        None => {}
    }
    match outcome.memo {
        Some(shell::ShellMemoV1::Last) => crate::ui::memo::open(None),
        Some(shell::ShellMemoV1::Note(id)) => crate::ui::memo::open_id(id),
        None => {}
    }
    if let Some(command) = outcome.run {
        run(command);
    }
    let now_ms = crate::orchestrator::monotonic_ms();
    if before.keeps_unseen(&next, now_ms) {
        crate::ui::shell_feed::notify(
            shell::ShellNoticeKindV1::Attention,
            shell::SHELL_TRIAL_UNSEEN,
        );
        return stepped;
    }
    let changed = match loaded {
        // Also when only the terminals stand differently in it.
        Some(saved) => shell::load_shell_config(saved, source, now_ms) && next != before,
        None => {
            let changed = next != before && shell::apply_shell_config(next, source, now_ms);
            if changed {
                keep(&before, source);
            }
            changed
        }
    };
    // The settings view and the dock show what was changed where it was.
    let seen = matches!(
        source,
        ShellChangeSourceV1::Settings | ShellChangeSourceV1::Dock
    );
    if changed && !seen {
        announce_change();
    }
    stepped || changed
}

/// Keeps the open messages in step, once a sample: what was said since they
/// opened is listed, and their ages go on.
pub fn follow_messages() {
    let mut ui = shell::shell_ui();
    let Some(open) = ui
        .palette
        .filter(|open| open.sheet() == ShellSheetV1::Messages)
    else {
        return;
    };
    ui.palette = Some(open.relisted(&shell::shell_config(), &ui));
    let _ = shell::set_shell_ui(ui);
    crate::ui::compositor::refresh_shell_sheet();
}

/// Closes window `id` the way its owner expects. The desktop stays, and
/// says so.
pub fn close_window(id: u16) {
    use crate::ui::compositor::WindowCloseOutcome;
    match crate::ui::compositor::request_window_close(id) {
        WindowCloseOutcome::RequestedFromClient
        | WindowCloseOutcome::Closed
        | WindowCloseOutcome::NotFound => {}
        WindowCloseOutcome::Refused => crate::ui::shell_feed::notify(
            shell::ShellNoticeKindV1::Attention,
            "この端末は閉じられません",
        ),
    }
    crate::ui::shell_feed::request_refresh();
}

/// Closes the window that has the keyboard (Alt+F4). Without one that is
/// the terminal, which stays.
pub fn close_focused() {
    close_window(crate::ui::compositor::focused_id().unwrap_or(SHELL_WINDOW_ID));
}

/// Gives the keyboard to window `id` as a press on its tab does; the
/// desktop's id stands for the first terminal.
pub fn pick(id: u16) {
    let tab = shell::ShellHitV1::Tab((id != SHELL_WINDOW_ID).then_some(id));
    let (cfg, ui) = (shell::shell_config(), shell::shell_ui());
    let mut held = ui;
    held.pressed = tab;
    apply(shell::shell_release(cfg, held, tab), cfg, ui);
}

/// What a press on `sign` of the bar does to the shell, from another place
/// that leads there.
pub fn press_sign(sign: shell::ShellBarSignV1) {
    let sign = shell::ShellHitV1::Sign(sign);
    let (cfg, ui) = (shell::shell_config(), shell::shell_ui());
    let mut held = ui;
    held.pressed = sign;
    apply(shell::shell_release(cfg, held, sign), cfg, ui);
}

/// Does one of the palette's actions, from wherever it was chosen.
pub fn act(action: shell::ShellActionV1) {
    let (cfg, ui) = (shell::shell_config(), shell::shell_ui());
    apply(shell::shell_act(cfg, ui, action), cfg, ui);
}

fn front(window: u16) {
    // A tile that stepped back comes into view again.
    let _ = crate::ui::compositor::set_window_visible(window, true);
    crate::ui::compositor::reflow_tiles();
    crate::ui::compositor::bring_to_front(window);
    crate::ui::compositor::set_focus(Some(window));
    crate::ui::shell_feed::request_refresh();
}

/// Records the pointer state `ui` and redraws what shows the difference to
/// `before`. `composed` says the composition changed, which redraws all.
/// The terminal is held exactly while the palette is open.
pub fn settle(before: ShellUiV1, mut ui: ShellUiV1, composed: bool) {
    let now_ms = crate::orchestrator::monotonic_ms();
    if composed {
        // The settings show what is in effect, whoever changed it.
        ui = shell::shell_settings_opened(&shell::shell_config(), ui);
    }
    shell::shell_updates_chosen(&before, &mut ui, now_ms);
    shell::shell_settings_chosen(&before, &mut ui, now_ms);
    shell::shell_system_came(&before, &mut ui, now_ms);
    if ui.view == ShellViewV1::City
        && ui.spatial.world == shell::spatial::World::Internet
        && (before.view != ui.view || before.spatial.world != ui.spatial.world)
    {
        // The offline x64 collection and the online browser are distinct
        // desktop profiles. Probe only on entry, outside the paint loop.
        let mut magic = [0; 2];
        ui.spatial.pe_export = matches!(
            ioos::elf::read_rootfs_at_kernel_first(
                "/usr/share/kagiroi/x64/md2html.exe",
                0,
                &mut magic
            ),
            Ok(2)
        ) && magic == *b"MZ"
            && crate::shell::program_catalog::find_program("/usr/bin/wsk").is_some();
    }
    if before.view == ShellViewV1::City
        && ui.view == ShellViewV1::City
        && let Some((url, export)) = ui.spatial.take_page_request()
    {
        let result = if export {
            let text = ui.spatial.markdown().unwrap_or_default();
            // Use the same catalog and file checks as the WSK command.
            // Markdown is a single argv value and never part of a shell line.
            crate::shell::program_catalog::find_program("bash")
                .ok_or_else(|| {
                    alloc::string::String::from("Windows アプリの起動に必要な Bash がありません")
                })
                .and_then(|shell| {
                    crate::runtime::run_job::start(
                        "md2html.exe",
                        &[
                            shell.path,
                            "/usr/bin/wsk".into(),
                            "md2html.exe".into(),
                            "--text".into(),
                            text,
                        ],
                        None,
                        false,
                    )
                })
        } else {
            crate::shell::commands::open_sky_page(url)
        };
        match result {
            Ok(()) => {
                // Go through the regular uncover path even for a conversion.
                // A terminal split can have other live tiles beside it.
                shell::spatial::Navigation::apply(&mut ui, shell::spatial::Action::Back);
                if export && ui.view != ShellViewV1::Terminal {
                    crate::ui::shell_feed::notify(
                        shell::ShellNoticeKindV1::Ok,
                        "HTML の変換結果を端末に出力します",
                    );
                }
            }
            Err(reason) => {
                ui.spatial.launch_failed();
                crate::ui::shell_feed::notify(shell::ShellNoticeKindV1::Attention, &reason);
            }
        }
    }
    if ui.view == ShellViewV1::Task && before.view != ui.view {
        ui.task = shell::TaskPage::NEW;
        ui.task.origin_window =
            crate::ui::terminal::session_windows()[crate::ui::terminal::active_session()];
    }
    let returning_focus = if before.view == ShellViewV1::City && ui.view != ShellViewV1::City {
        crate::ui::compositor::uncover_desktop(&mut ui)
    } else {
        None
    };
    // A tile in view keeps the work area, and without one the terminal has
    // it: what was carried out before this decides which, not the outcome.
    ui = reconciled(ui, before.panes);
    let tile = crate::ui::compositor::tile_shown();
    let terminal_pane = ui
        .panes
        .is_some_and(|panes| panes.has(shell::ShellPaneV1::Terminal));
    match (tile, ui.view) {
        // In a pane of its own the terminal stays beside the tiles.
        (_, ShellViewV1::Tile) if terminal_pane => ui.view = ShellViewV1::Terminal,
        (true, ShellViewV1::Terminal | ShellViewV1::Home) if !terminal_pane => {
            ui.view = ShellViewV1::Tile
        }
        (false, ShellViewV1::Tile) => ui.view = ui.stage(),
        _ => {}
    }
    let opened = before.palette.is_none() && ui.palette.is_some();
    if opened {
        // The palette offers the windows that are open as it opens.
        let snap = crate::ui::shell_feed::snapshot();
        let listed = (snap.window_count as usize).min(snap.windows.len());
        let cfg = shell::shell_config();
        ui.palette = ui.palette.map(|palette| {
            let palette = palette
                .with_windows(&cfg, &ui, &snap.windows[..listed])
                .with_again(&cfg, &ui, snap.start.again.as_str());
            shell::with_shell_changes(|changes| {
                palette.with_undo(&cfg, &ui, changes.undo_label(), changes.redo_label())
            })
        });
        // And the documents: those known by now. The list of them is read
        // from the disk when nobody needed it before.
        ui = with_notes(ui);
        if crate::storage::documents::with_index(|_| ()).is_none() {
            let _ = crate::storage::documents::request(
                crate::storage::documents::Asker::Palette,
                crate::storage::documents::Job::List,
            );
        }
        // And what the system has to start: read before, never here.
        let offered = crate::shell::program_catalog::offered();
        ui.palette = ui
            .palette
            .map(|palette| palette.with_programs(&cfg, &ui, offered));
    }
    let closed = before.palette.is_some() && ui.palette.is_none();
    // What was carried out before this may have changed the view on its
    // own (a tile coming into view does): the difference to what is
    // recorded counts as much as the difference to `before`.
    let recorded = shell::shell_ui();
    // A split moves the terminal like another composition would.
    let split = before.panes != ui.panes || recorded.panes != ui.panes;
    let viewed = before.view != ui.view || recorded.view != ui.view;
    shell::spatial::settle(
        &before,
        &mut ui,
        crate::orchestrator::monotonic_ms(),
        shell::shell_config().motion,
    );
    // Over the windows of a desk the sheet covers no text of the terminal's.
    let over = crate::ui::shell_search::lies_over(&ui);
    if (opened && !over) || (viewed && ui.view != ShellViewV1::Terminal) {
        crate::ui::terminal::surface_hold(true);
    }
    // The wash of a chosen row slides to the row the choice moved to.
    if let Some(layout) = crate::ui::window::shell_shown_layout() {
        ui = shell::shell_chosen_moment(
            &layout,
            &recorded,
            ui,
            crate::orchestrator::monotonic_ms(),
            shell::shell_config().motion,
        );
    }
    // What the parts view left for the clock is done now.
    ui = shell::shell_parts_stamped(
        crate::ui::window::shell_shown_layout().as_ref(),
        ui,
        crate::orchestrator::monotonic_ms(),
    );
    let changed = shell::set_shell_ui(ui);
    if opened || closed {
        // A field of its own each time: it starts without a composition, and
        // says nothing once it is gone. On a desk Japanese goes into it when
        // the bar said so before it opened; else it begins with letters.
        let kana = opened && ui.desk && crate::ui::shell_feed::reads_kana();
        let mut composer = COMPOSER.lock();
        if closed {
            DESK_KANA.store(composer.enabled(), Ordering::Relaxed);
        }
        *composer = Composer::new();
        if kana {
            composer.set_enabled(true);
        }
        crate::ui::shell_feed::set_input(
            crate::ui::shell_feed::InputOwner::Palette,
            opened.then(|| crate::ui::shell_feed::composing(&composer)),
        );
    }
    if viewed && ui.view == ShellViewV1::City && before.view != ShellViewV1::City {
        crate::ui::compositor::cover_desktop(&before);
    } else if viewed
        && !matches!(
            ui.view,
            ShellViewV1::Terminal | ShellViewV1::Tile | ShellViewV1::City | ShellViewV1::Home
        )
    {
        // Another view takes the work area: the tiles give way to it.
        crate::ui::compositor::tiles_step_back();
    }
    if viewed && ui.covers_windows() {
        // The floating windows step aside so that they do not lie over the
        // cards, the settings or whatever else the view shows.
        crate::ui::compositor::floats_step_aside();
    } else if !ui.covers_windows() {
        // And come back where they were once the terminal or a tile is
        // shown. A window picked from the view is already in front.
        crate::ui::compositor::floats_come_back();
    }
    if let Some(focus) = returning_focus {
        crate::ui::compositor::restore_desktop_focus(focus);
    }
    if closed || viewed {
        // Only lets go when nothing else holds the terminal.
        crate::ui::window::shell_release_terminal();
    }
    if split
        || (viewed
            && matches!(
                ui.view,
                ShellViewV1::System | ShellViewV1::Processes | ShellViewV1::Updates
            ))
        || (ui.spatial.orbiting() && !recorded.spatial.orbiting())
    {
        // The tiles take their new place with the next sample, and the list
        // of processes is read with it: neither waits for the second to end.
        crate::ui::shell_feed::request_refresh();
    }
    let expanded = ui.view == ShellViewV1::City
        && (ui.spatial.cinema && !ui.edit) != (recorded.spatial.cinema && !recorded.edit);
    if composed || ((opened || closed) && !over) || viewed || split || expanded {
        crate::ui::compositor::refresh_shell_composition();
    } else if changed && ui.palette.is_some() {
        // Typing, choosing or pointing inside the open palette.
        crate::ui::compositor::refresh_shell_sheet();
    } else if changed {
        crate::ui::compositor::refresh_shell_pointer();
    }
}

/// Brings the terminal into the work area, for a line that is carried out
/// there.
pub fn show_terminal() {
    if shell::shell_ui().view != ShellViewV1::Terminal {
        show(ShellViewV1::Terminal);
    }
}

/// Whether the shell is a desk or the bench follows the composition and
/// whether the desktop has a disk of its own. Called once per shell step.
pub fn frame_tick() {
    let kept =
        crate::storage::persistence::disk_state() == crate::storage::persistence::Disk::Present;
    let desk = shell::shell_config().frame.is_desk(kept);
    let before = shell::shell_ui();
    if before.desk == desk {
        return;
    }
    let was_stage = matches!(
        before.view,
        ShellViewV1::Terminal | ShellViewV1::Home | ShellViewV1::Tile
    );
    let mut ui = before;
    ui.desk = desk;
    if before.view == ShellViewV1::Home || was_stage && before.view != ShellViewV1::Tile {
        ui.view = ui.stage();
    }
    settle(before, ui, true);
}

/// Whether what is typed goes to a terminal: one is shown, as a page or in a
/// window, and has the keyboard.
fn terminal_reads(ui: &ShellUiV1) -> bool {
    match crate::ui::compositor::focused_id() {
        Some(id) if id != SHELL_WINDOW_ID => crate::ui::terminal::session_of_window(id).is_some(),
        _ => matches!(ui.view, ShellViewV1::Terminal | ShellViewV1::Tile),
    }
}

/// Whether what is typed is for the desk or a window on it, and for no
/// terminal.
pub fn desk_reads() -> bool {
    let ui = shell::shell_ui();
    ui.desk && !terminal_reads(&ui)
}

/// The bar of a desk says how the search will be read while no text has the
/// keyboard. Called once per shell step.
pub fn say_desk_input() {
    let own = desk_reads();
    crate::ui::shell_feed::set_input(
        crate::ui::shell_feed::InputOwner::Desk,
        own.then(|| {
            let mut said = shell::ShellInputV1::EMPTY;
            said.kana = DESK_KANA.load(Ordering::Relaxed);
            said
        }),
    );
}

/// A key that switches between letters and Japanese while no text has the
/// keyboard. False when it is no such key.
pub fn switch_desk_input(key: &KeyEvent) -> bool {
    let kana = DESK_KANA.load(Ordering::Relaxed);
    let Some(kana) = crate::ui::text_target::switched(key, kana, false) else {
        return false;
    };
    DESK_KANA.store(kana, Ordering::Relaxed);
    say_desk_input();
    true
}

/// The wash of a chosen row on its way: drawn again at the time of this
/// step until it arrived. Called once per shell step.
pub fn slide_tick(now_ms: u64) {
    let ui = shell::shell_ui();
    if ui.slide.is_none() {
        return;
    }
    let next = shell::shell_slide_ticked(ui, now_ms);
    if shell::set_shell_ui(next) {
        if next.palette.is_some() {
            crate::ui::compositor::refresh_shell_sheet();
        } else {
            crate::ui::compositor::refresh_shell_pointer();
        }
    }
}

/// When the wash of a chosen row is next drawn on its way; `None` while
/// none slides.
pub fn slide_deadline() -> Option<u64> {
    let now = crate::orchestrator::monotonic_ms();
    shell::shell_chosen_sliding(&shell::shell_ui(), now).then(|| now.saturating_add(16))
}

fn apply(outcome: ShellOutcomeV1, before_cfg: ShellConfigV1, before_ui: ShellUiV1) {
    let source = if before_ui.palette.is_none() && before_ui.view == ShellViewV1::Settings {
        ShellChangeSourceV1::Settings
    } else {
        ShellChangeSourceV1::Palette
    };
    let composed = carry_out(before_cfg, &outcome, source);
    settle(before_ui, outcome.ui, composed);
}

/// Opens the palette, or closes it when it is open. Does nothing while the
/// shell is not what Dawn shows.
pub fn toggle() {
    if crate::ui::window::shell_shown_layout().is_none() {
        return;
    }
    let (cfg, ui) = (shell::shell_config(), shell::shell_ui());
    apply(shell::shell_palette_toggled(cfg, ui), cfg, ui);
}

/// Opens the messages, or closes them when they are open.
pub fn toggle_messages() {
    if crate::ui::window::shell_shown_layout().is_none() {
        return;
    }
    let (cfg, ui) = (shell::shell_config(), shell::shell_ui());
    apply(shell::shell_messages_toggled(cfg, ui), cfg, ui);
}

/// Opens the list of keys, or closes it when it is open. False when it
/// could not: the shell is not what Dawn shows, and the key that asked is
/// left to whatever else it means.
pub fn toggle_keys() -> bool {
    if crate::ui::window::shell_shown_layout().is_none() {
        return false;
    }
    let (cfg, ui) = (shell::shell_config(), shell::shell_ui());
    apply(shell::shell_keys_toggled(cfg, ui), cfg, ui);
    true
}

/// Gives the work area to a tile that came into view, and back to the
/// terminal when the last tile left it. A window without pixels of its own
/// over its whole client area shows what lies under it, so the shell draws
/// no terminal under a tile.
pub fn follow_tiles() {
    let shown = crate::ui::compositor::tile_shown();
    let ui = shell::shell_ui();
    // Split into panes, `settle` decides: it drops the pane of a window
    // that is no tile any more, and ends a split that has too little left.
    if ui.panes.is_some() {
        settle(ui, ui, false);
        return;
    }
    match (shown, ui.view) {
        (true, ShellViewV1::Terminal | ShellViewV1::Home) => show(ShellViewV1::Tile),
        (false, ShellViewV1::Tile) => show(ui.stage()),
        _ => {}
    }
}

/// Splits the work area into `panes`: every window they name becomes a tile
/// of its pane.
pub fn arrange_panes(panes: Option<shell::ShellPanesV1>) {
    let before = shell::shell_ui();
    let mut ui = before;
    ui.panes = panes;
    ui.view = panes.map_or(ui.stage(), |_| ShellViewV1::Terminal);
    // Recorded first, so that a tile coming into view does not take the
    // terminal's part.
    let _ = shell::set_shell_ui(ui);
    // All of them become tiles before the panes are looked at: a pane whose
    // window is no tile yet would be dropped.
    for leaf in panes.iter().flat_map(|panes| panes.leaves()).flatten() {
        if let shell::ShellPaneV1::Window(id) = leaf {
            let _ = crate::ui::compositor::set_window_visible(id, true);
            if !crate::ui::compositor::is_maximized(id) {
                crate::ui::compositor::toggle_maximize(id);
            }
        }
    }
    settle(before, ui, true);
    crate::ui::shell_feed::request_refresh();
}

/// The pointer state with its panes brought in line with the windows: a
/// window that is no tile any more gives up its pane, the tile that has the
/// keyboard but no pane takes a window's pane, and panes that do not fit,
/// or that another view covers, end.
fn reconciled(mut ui: ShellUiV1, before: Option<shell::ShellPanesV1>) -> ShellUiV1 {
    use shell::ShellPaneV1 as Pane;
    let Some(mut panes) = ui.panes else {
        return ui;
    };
    ui.panes = None;
    if !matches!(ui.view, ShellViewV1::Terminal | ShellViewV1::Tile) {
        return ui;
    }
    loop {
        let gone = panes.leaves().iter().position(
            |leaf| matches!(leaf, Some(Pane::Window(id)) if !crate::ui::compositor::is_tile(*id)),
        );
        let Some(at) = gone else {
            break;
        };
        match panes.without(at) {
            Some(rest) => panes = rest,
            None => return ui,
        }
    }
    if let Some(id) = crate::ui::compositor::focused_tile()
        && !panes.has(Pane::Window(id))
        && let Some(at) = panes
            .leaves()
            .iter()
            .position(|leaf| matches!(leaf, Some(Pane::Window(_))))
        && let Some(next) = panes.showing(at, Pane::Window(id))
    {
        panes = next;
    }
    if !crate::ui::window::shell_panes_fit(panes) {
        crate::ui::shell_feed::notify(
            shell::ShellNoticeKindV1::Attention,
            "その並べ方では、窓が小さくなりすぎます",
        );
        // What was there before stays, when it still holds.
        let still = before.filter(|was| {
            *was != panes
                && crate::ui::window::shell_panes_fit(*was)
                && was.leaves().iter().flatten().all(|leaf| match leaf {
                    Pane::Window(id) => crate::ui::compositor::is_tile(*id),
                    Pane::Terminal => true,
                })
        });
        ui.panes = still;
        return ui;
    }
    ui.panes = Some(panes);
    ui
}

/// The pointer state with the documents in its open palette.
fn with_notes(mut ui: ShellUiV1) -> ShellUiV1 {
    let cfg = shell::shell_config();
    let notes = crate::storage::documents::recent(12);
    ui.palette = ui.palette.map(|palette| {
        let notes = notes.iter().map(|(id, title)| (*id, title.as_str()));
        palette.with_notes(&cfg, &ui, notes)
    });
    ui
}

/// The list of documents was read. A palette in which nothing was typed or
/// chosen yet offers them; in any other one no entry moves under the hand.
pub fn notes_arrived() {
    // The Start panel names them too.
    crate::ui::shell_feed::request_refresh();
    let before = shell::shell_ui();
    if before.palette.is_some_and(|palette| palette.untouched()) {
        settle(before, with_notes(before), false);
    }
}

/// Shows `view` in the work area.
pub fn show(view: ShellViewV1) {
    if view == ShellViewV1::City {
        act(shell::ShellActionV1::View(view));
        return;
    }
    let before = shell::shell_ui();
    let mut ui = before;
    if view != ui.view {
        ui.settings = None;
    }
    ui.view = view;
    let ui = shell::shell_parts_opened(shell::shell_settings_opened(&shell::shell_config(), ui));
    settle(before, ui, false);
}

/// Shows the settings at `section`.
pub fn show_settings(section: shell::ShellSettingsSectionV1) {
    let before = shell::shell_ui();
    let mut ui = before;
    ui.view = ShellViewV1::Settings;
    let mut ui = shell::shell_settings_opened(&shell::shell_config(), ui);
    ui.settings = ui.settings.map(|open| open.turned_to(section));
    settle(before, ui, false);
}

/// The keys of the parts view while it is shown and the palette is not:
/// it steps through the parts and groups, presses the sample to try and
/// shows samples again (`shell_parts_key`). Keys it does not take pass, so
/// that what is typed goes back to the terminal. Returns false when the
/// view is not shown or the key is not its.
fn parts_key(event: &KeyEvent) -> bool {
    use shell::ShellPartsKeyV1 as K;
    let ui = shell::shell_ui();
    if ui.view != ShellViewV1::Parts || ui.palette.is_some() || event.is_desktop() {
        return false;
    }
    let Some(layout) = crate::ui::window::shell_shown_layout() else {
        return false;
    };
    if shell::shell_parts_typing(&ui) {
        parts_typed(event, &layout, ui);
        return true;
    }
    let key = match event {
        KeyEvent::Up | KeyEvent::CtrlUp => K::Up,
        KeyEvent::Down | KeyEvent::CtrlDown => K::Down,
        KeyEvent::Left | KeyEvent::WordLeft => K::Left,
        KeyEvent::Right | KeyEvent::WordRight => K::Right,
        KeyEvent::Home => K::Home,
        KeyEvent::End => K::End,
        KeyEvent::PageUp => K::PageUp,
        KeyEvent::PageDown => K::PageDown,
        KeyEvent::Tab => K::Tab,
        KeyEvent::Enter => K::Enter,
        KeyEvent::Char(' ') => K::Replay,
        KeyEvent::Char('r' | 'R') => K::ReplayAll,
        KeyEvent::Esc => K::Esc,
        _ => return false,
    };
    let cfg = shell::shell_config();
    apply(shell::shell_parts_key(&layout, cfg, ui, key), cfg, ui);
    true
}

/// The keys of the updates view while it is shown and the palette is not:
/// they go from part to part and do what stands there. The others pass, so
/// that what is typed goes back to the terminal.
fn updates_key(event: &KeyEvent) -> bool {
    use shell::ShellUpdatesKeyV1 as K;
    let ui = shell::shell_ui();
    if ui.view != ShellViewV1::Updates || ui.palette.is_some() || event.is_desktop() {
        return false;
    }
    let Some(layout) = crate::ui::window::shell_shown_layout() else {
        return false;
    };
    let key = match event {
        KeyEvent::Up => K::Up,
        KeyEvent::Down => K::Down,
        KeyEvent::Left => K::Left,
        KeyEvent::Right => K::Right,
        KeyEvent::Tab if crate::ui::runtime::key_with_shift() => K::Back,
        KeyEvent::Tab => K::Next,
        KeyEvent::Enter | KeyEvent::Char(' ') => K::Enter,
        KeyEvent::Esc => K::Esc,
        _ => return false,
    };
    let cfg = shell::shell_config();
    apply(shell::shell_updates_key(&layout, cfg, ui, key), cfg, ui);
    true
}

/// The arrows and Tab turn the pages of the system's sheet.
fn system_key(event: &KeyEvent) -> bool {
    let ui = shell::shell_ui();
    if ui.palette.is_some() || event.is_desktop() {
        return false;
    }
    let (dir, round) = match event {
        KeyEvent::Left => (-1, false),
        KeyEvent::Right => (1, false),
        KeyEvent::Tab if crate::ui::runtime::key_with_shift() => (-1, true),
        KeyEvent::Tab => (1, true),
        _ => return false,
    };
    let cfg = shell::shell_config();
    let Some(outcome) = shell::shell_system_key(cfg, ui, dir, round) else {
        return false;
    };
    apply(outcome, cfg, ui);
    true
}

/// Every key while the parts view types into a sample to try: characters,
/// Backspace and Delete, Japanese composed by the input method (as in the
/// settings view) and a paste go into the sample's text; Esc, Tab and an
/// arrow up or down stop typing (`shell_parts_key`).
fn parts_typed(event: &KeyEvent, layout: &shell::ShellLayoutV1, ui: ShellUiV1) {
    use shell::ShellPartsKeyV1 as K;
    let cfg = shell::shell_config();
    let mut outcome = ShellOutcomeV1::of(cfg, ui);
    let mut composer = PARTS_COMPOSER.lock();
    let shift = crate::ui::runtime::key_with_shift();
    let typed = |outcome: &mut ShellOutcomeV1, key: K| {
        let io = outcome.io;
        *outcome = shell::shell_parts_key(layout, outcome.cfg, outcome.ui, key);
        outcome.io = outcome.io.or(io);
    };
    let taken = crate::ui::text_target::feed(&mut composer, event, shift, |text| {
        for ch in text {
            typed(&mut outcome, K::Char(*ch));
        }
    });
    let key = match event {
        _ if taken => None,
        KeyEvent::Char(ch) => Some(K::Char(*ch)),
        KeyEvent::Backspace => Some(K::Backspace),
        KeyEvent::Delete => Some(K::Delete),
        KeyEvent::Home | KeyEvent::CtrlA => Some(K::Home),
        KeyEvent::End | KeyEvent::CtrlE => Some(K::End),
        KeyEvent::Left | KeyEvent::WordLeft => Some(K::Left),
        KeyEvent::Right | KeyEvent::WordRight => Some(K::Right),
        KeyEvent::Up | KeyEvent::CtrlUp => Some(K::Up),
        KeyEvent::Down | KeyEvent::CtrlDown => Some(K::Down),
        KeyEvent::PageUp => Some(K::PageUp),
        KeyEvent::PageDown => Some(K::PageDown),
        KeyEvent::Tab => Some(K::Tab),
        KeyEvent::Enter => Some(K::Enter),
        KeyEvent::Esc | KeyEvent::CtrlC => Some(K::Esc),
        KeyEvent::CtrlV => {
            // A paste is typed as its characters, up to the first line's
            // end: the sample is one line.
            let clip = crate::ui::clipboard::get_text();
            let text = core::str::from_utf8(&clip).unwrap_or("");
            for ch in text.chars().take_while(|ch| *ch != '\n' && *ch != '\r') {
                typed(&mut outcome, K::Char(ch));
            }
            None
        }
        // Every other key is the view's too while it types, and does
        // nothing.
        _ => None,
    };
    if let Some(key) = key {
        typed(&mut outcome, key);
    }
    let still = shell::shell_parts_typing(&outcome.ui);
    outcome.ui = shell::shell_parts_composed(outcome.ui, composer.preedit(), composer.enabled());
    crate::ui::shell_feed::set_input(
        crate::ui::shell_feed::InputOwner::Palette,
        still.then(|| crate::ui::shell_feed::composing(&composer)),
    );
    drop(composer);
    apply(outcome, cfg, ui);
}

/// The wheel over the parts view moves its rows; false when the work area
/// does not show it under the pointer, which leaves the wheel to others.
pub fn parts_wheel(lines: i32, at: (i32, i32)) -> bool {
    let before = shell::shell_ui();
    if before.view != ShellViewV1::Parts || before.palette.is_some() {
        return false;
    }
    if !matches!(
        crate::ui::window::shell_part_at(at.0, at.1),
        shell::ShellHitV1::PartsCell(..)
            | shell::ShellHitV1::PartsControl(..)
            | shell::ShellHitV1::PartsTab(_)
            | shell::ShellHitV1::PartsReplay
            | shell::ShellHitV1::Sheet
    ) {
        return false;
    }
    let Some(layout) = crate::ui::window::shell_shown_layout() else {
        return false;
    };
    settle(
        before,
        shell::shell_parts_wheel(&layout, before, lines),
        false,
    );
    true
}

/// The wheel over the settings moves the page; false when the work area does
/// not show them under the pointer, which leaves the wheel to others.
pub fn settings_wheel(lines: i32, at: (i32, i32)) -> bool {
    let before = shell::shell_ui();
    if before.view != ShellViewV1::Settings || before.palette.is_some() {
        return false;
    }
    let Some(layout) = crate::ui::window::shell_shown_layout() else {
        return false;
    };
    let on_page = crate::ui::window::shell_surface_point(at.0, at.1)
        .is_some_and(|(x, y)| layout.main.contains(x, y));
    if on_page {
        settle(
            before,
            shell::shell_settings_wheel(&layout, before, lines),
            false,
        );
    }
    on_page
}

/// Every key while the settings view is shown and the palette is not: the
/// view finds, steps, types and saves with them (`shell_settings_key`). Keys
/// of the desktop pass. Returns false when the view is not shown.
fn settings_key(event: &KeyEvent) -> bool {
    use ShellSettingsKeyV1 as K;
    let ui = shell::shell_ui();
    if ui.view != ShellViewV1::Settings || ui.palette.is_some() || event.is_desktop() {
        return false;
    }
    let cfg = shell::shell_config();
    if let (KeyEvent::PageUp | KeyEvent::PageDown, Some(layout)) =
        (event, crate::ui::window::shell_shown_layout())
    {
        /// Most of a page, in lines of the wheel.
        const PAGE: i32 = 14;
        let lines = if matches!(event, KeyEvent::PageUp) {
            PAGE
        } else {
            -PAGE
        };
        settle(ui, shell::shell_settings_wheel(&layout, ui, lines), false);
        return true;
    }
    let mut outcome = ShellOutcomeV1::of(cfg, ui);
    let mut composer = SETTINGS_COMPOSER.lock();
    let shift = crate::ui::runtime::key_with_shift();
    let taken = crate::ui::text_target::feed(&mut composer, event, shift, |text| {
        for ch in text {
            let io = outcome.io;
            outcome = shell::shell_settings_key(outcome.cfg, outcome.ui, K::Char(*ch));
            outcome.io = outcome.io.or(io);
        }
    });
    let key = match event {
        _ if taken => None,
        KeyEvent::Char(ch) => Some(K::Char(*ch)),
        KeyEvent::Backspace => Some(K::Backspace),
        KeyEvent::Delete => Some(K::Delete),
        KeyEvent::Home => Some(K::Home),
        KeyEvent::End => Some(K::End),
        KeyEvent::Up | KeyEvent::CtrlUp => Some(K::Up),
        KeyEvent::Down | KeyEvent::CtrlDown => Some(K::Down),
        KeyEvent::Left | KeyEvent::WordLeft => Some(K::Left),
        KeyEvent::Right | KeyEvent::WordRight => Some(K::Right),
        KeyEvent::Enter => Some(K::Enter),
        KeyEvent::Esc | KeyEvent::CtrlC => Some(K::Esc),
        KeyEvent::Tab if shift => Some(K::BackTab),
        KeyEvent::Tab => Some(K::Tab),
        KeyEvent::CtrlS => Some(K::Save),
        KeyEvent::CtrlZ if shift => Some(K::Redo),
        KeyEvent::CtrlZ => Some(K::Undo),
        KeyEvent::CtrlShiftZ => Some(K::Redo),
        // Every other key is the view's too, and does nothing.
        _ => None,
    };
    if let Some(key) = key {
        let io = outcome.io;
        outcome = shell::shell_settings_key(outcome.cfg, outcome.ui, key);
        outcome.io = outcome.io.or(io);
    }
    outcome.ui.settings = outcome
        .ui
        .settings
        .map(|open| open.with_preedit(composer.preedit()));
    crate::ui::shell_feed::set_input(
        crate::ui::shell_feed::InputOwner::Palette,
        outcome
            .ui
            .settings
            .is_some()
            .then(|| crate::ui::shell_feed::composing(&composer)),
    );
    drop(composer);
    // The page follows the row the keyboard went to.
    if let Some(layout) = crate::ui::window::shell_shown_layout() {
        outcome.ui = shell::shell_settings_in_view(&layout, outcome.ui);
    }
    apply(outcome, cfg, ui);
    true
}

/// Brings the terminal back when a key meant for it arrives while another
/// view is shown: what is typed is never typed blind.
pub fn key_returns_to_terminal(event: &KeyEvent) {
    let typing = matches!(
        event,
        KeyEvent::Char(_)
            | KeyEvent::Enter
            | KeyEvent::Backspace
            | KeyEvent::Esc
            | KeyEvent::Tab
            | KeyEvent::Up
            | KeyEvent::Down
            | KeyEvent::CtrlUp
            | KeyEvent::CtrlDown
            | KeyEvent::Left
            | KeyEvent::Right
            | KeyEvent::WordLeft
            | KeyEvent::WordRight
            | KeyEvent::CtrlA
            | KeyEvent::CtrlE
            | KeyEvent::CtrlK
            | KeyEvent::CtrlW
            | KeyEvent::CtrlU
            | KeyEvent::CtrlZ
            | KeyEvent::CtrlShiftZ
            | KeyEvent::CtrlY
            | KeyEvent::AltB
            | KeyEvent::AltF
            | KeyEvent::AltD
            | KeyEvent::CtrlR
            | KeyEvent::CtrlC
            | KeyEvent::CtrlV
            | KeyEvent::Delete
            | KeyEvent::Home
            | KeyEvent::End
            | KeyEvent::CtrlD
            | KeyEvent::CtrlL
    );
    let view = shell::shell_ui().view;
    // A tile that is a terminal itself has what is typed.
    let tile_types = view == ShellViewV1::Tile
        && crate::ui::compositor::focused_id()
            .is_some_and(|id| crate::ui::terminal::session_of_window(id).is_some());
    // On a desk the terminal is a place of its own: a key comes this far
    // when it has the keyboard (`key`), or over the serial line, and then
    // the one at the desk keeps what they are looking at.
    if typing && view != ShellViewV1::Terminal && !tile_types && !shell::shell_ui().desk {
        // A tile gives way too: what is typed goes to the terminal.
        crate::ui::compositor::tiles_step_back();
        show(ShellViewV1::Terminal);
        // Nor does what came back over the terminal hide it.
        if crate::ui::compositor::focused_id() == Some(SHELL_WINDOW_ID) {
            crate::ui::compositor::floats_uncover_terminal();
        }
    }
}

/// Opens the copy of what the Mac recorded, or closes it when it is open.
/// Does nothing while the shell is not what Dawn shows.
pub fn toggle_mac() {
    if crate::ui::window::shell_shown_layout().is_none() {
        return;
    }
    let (cfg, ui) = (shell::shell_config(), shell::shell_ui());
    apply(shell::shell_mac_sheet(cfg, ui), cfg, ui);
}

/// True while the copy of what the Mac recorded is on the screen.
pub fn shows_mac() -> bool {
    shell::shell_ui()
        .palette
        .is_some_and(|open| open.sheet() == shell::ShellSheetV1::Mac)
}

/// A tty in the active session can still be running behind the city.
/// A second terminal in front of it keeps its own keyboard.
pub(crate) fn city_has_keyboard() -> bool {
    let ui = shell::shell_ui();
    ui.view == ShellViewV1::City
        && (ui.palette.is_some()
            || crate::ui::compositor::focused_id().is_none_or(|id| id == SHELL_WINDOW_ID))
}

/// After the menu and palette, only the foreground view owns these keys.
fn spatial_key(ui: ShellUiV1, event: &KeyEvent) -> bool {
    use shell::spatial::{Action as A, Navigation, World, turns::Browse};
    if ui.view != ShellViewV1::City {
        if !matches!(event, KeyEvent::F4)
            || ui.edit
            || (crate::ui::compositor::focused_id() != Some(SHELL_WINDOW_ID)
                && !crate::ui::input::own_window_has_keyboard())
        {
            return false;
        }
        show(ShellViewV1::City);
        return true;
    }
    // Pause on the actual guest camera. Punctuation steps a frame, and
    // the shifted pair seeks by a second. The desktop clock keeps running.
    if let KeyEvent::Char(c @ ('.' | ',' | '<' | '>')) = event {
        if !ui.edit {
            let mut next = ui;
            let frames = match c {
                '.' => 1,
                ',' => -1,
                '>' => 60,
                _ => -60,
            };
            next.spatial
                .seek(crate::orchestrator::monotonic_ms(), frames);
            settle(ui, next, false);
        }
        return true;
    }
    // While the scene owns the keys, never append an unhandled character
    // to the hidden command line. System shortcuts keep their normal route.
    let history = ui.spatial.history.open() && !ui.edit;
    let action = match event {
        KeyEvent::Char('p' | 'P') if ui.spatial.world == World::Nexus => A::Processes,
        KeyEvent::Char('u' | 'U') => A::Updates,
        KeyEvent::Esc if ui.spatial.orbiting() => A::Processes,
        KeyEvent::Char('r' | 'R') => A::History(Browse::Toggle),
        KeyEvent::Esc if history => A::History(Browse::Toggle),
        KeyEvent::Left if history => A::History(Browse::Older),
        KeyEvent::Right if history => A::History(Browse::Newer),
        KeyEvent::Esc if ui.spatial.cinema && !ui.edit => A::Cinema,
        KeyEvent::Char('h' | 'H') => A::Cinema,
        KeyEvent::F4 | KeyEvent::Esc => A::Back,
        KeyEvent::Char('1') => A::Scene(World::Nexus),
        KeyEvent::Char('2') => A::Scene(World::Corridor),
        KeyEvent::Char('3') => A::Scene(World::Ink),
        KeyEvent::Char('4') => A::Scene(World::Internet),
        KeyEvent::Char('5') => A::Scene(World::Daybreak),
        KeyEvent::Right | KeyEvent::Left | KeyEvent::Tab if ui.spatial.world == World::Daybreak => {
            if !ui.edit {
                let mut next = ui;
                next.spatial.seek(
                    crate::orchestrator::monotonic_ms(),
                    if matches!(event, KeyEvent::Left) {
                        -60
                    } else {
                        60
                    },
                );
                settle(ui, next, false);
            }
            return true;
        }
        KeyEvent::Backspace => A::Retrace,
        KeyEvent::Char(c @ ('[' | ']')) => {
            let Some(id) = ui.spatial.adjacent_page(*c == ']') else {
                return true;
            };
            A::Page(id)
        }
        KeyEvent::Char('j' | 'J') => A::Link(true),
        KeyEvent::Char('k' | 'K') => A::Link(false),
        KeyEvent::Char('l' | 'L') => {
            let Some(id) = ui.spatial.chosen_link() else {
                return true;
            };
            A::Page(id)
        }
        KeyEvent::Char('m' | 'M') if ui.spatial.pe_export => {
            let Some(id) = ui.spatial.page_id() else {
                return true;
            };
            A::Export(id)
        }
        KeyEvent::Enter if ui.spatial.world == World::Internet => {
            if ui.spatial.cinema {
                A::Cinema
            } else if ui.spatial.pe_export {
                ui.spatial.page_id().map_or(A::Focus(0), A::Export)
            } else {
                ui.spatial.page_id().map_or(A::Focus(0), A::Open)
            }
        }
        KeyEvent::Char('0') => A::Home,
        KeyEvent::Char('a' | 'A') => A::Turn(false),
        KeyEvent::Char('d' | 'D') => A::Turn(true),
        KeyEvent::Char('w' | 'W') => A::Tilt(true),
        KeyEvent::Char('s' | 'S') => A::Tilt(false),
        KeyEvent::Char('q' | 'Q') => A::Lift(false),
        KeyEvent::Char('e' | 'E') => A::Lift(true),
        KeyEvent::Char('+' | '=') | KeyEvent::Up => A::Zoom(true),
        KeyEvent::Char('-') | KeyEvent::Down => A::Zoom(false),
        KeyEvent::Right | KeyEvent::Tab => A::Next(true),
        KeyEvent::Left => A::Next(false),
        KeyEvent::Enter => A::Focus(ui.spatial.selected.unwrap_or(2)),
        KeyEvent::Char('t' | 'T' | ' ') => {
            if shell::shell_config().motion {
                A::Tour
            } else {
                A::Next(true)
            }
        }
        KeyEvent::AltTab
        | KeyEvent::AltShiftTab
        | KeyEvent::AltDigit(_)
        | KeyEvent::AltF4
        | KeyEvent::CtrlF5 => {
            return false;
        }
        _ => return true,
    };
    let mut next = ui;
    Navigation::apply(&mut next, action);
    next = shell::shell_parts_opened(shell::shell_settings_opened(&shell::shell_config(), next));
    settle(ui, next, false);
    true
}

/// Handles the palette shortcut and every key owned by the open palette.
/// On a desk no key goes on to a terminal that has not got the keyboard.
pub fn key(event: &KeyEvent) -> bool {
    if crate::ui::runtime::key_is_of_line() {
        return false;
    }
    let ui = shell::shell_ui();
    if crate::ui::window::shell_crossing_space() {
        if matches!(event, KeyEvent::F4)
            || matches!(event, KeyEvent::Esc) && ui.view == ShellViewV1::City
        {
            let _ = spatial_key(ui, event);
        }
        return true;
    }
    if shell::spatial::entry::task_owns_key(
        &ui,
        matches!(event, KeyEvent::F4),
        crate::ui::input::own_window_has_keyboard,
        || crate::ui::compositor::focused_id() == Some(SHELL_WINDOW_ID),
    ) {
        if matches!(event, KeyEvent::Esc) {
            if ui.task.drawer != Default::default() {
                let mut next = ui;
                next.task.drawer = Default::default();
                settle(ui, next, false);
            } else {
                show(ui.stage());
                if let Some(id) = ui.task.origin_window {
                    front(id);
                }
            }
        } else if matches!(event, KeyEvent::Tab | KeyEvent::Right | KeyEvent::Left) {
            let mut next = ui;
            next.task.next_tab(!matches!(event, KeyEvent::Left));
            settle(ui, next, false);
        } else if matches!(event, KeyEvent::Enter) && ui.task.tab == shell::TaskTab::Summary {
            let mut next = ui;
            next.task
                .select(shell::TaskAction::Tab(shell::TaskTab::Diff));
            settle(ui, next, false);
        } else if matches!(event, KeyEvent::CtrlP) {
            toggle();
        }
        return true;
    }
    if ui.palette.is_none() {
        // An open menu has the keys, then the first guide, then the sheet of
        // what is open, then a window being arranged; a card of the bar that
        // stays has Esc.
        if crate::ui::shell_menu::key(event)
            || crate::ui::shell_welcome::key(event)
            || crate::ui::shell_overview::key(event)
            || crate::ui::window_keys::key(event)
            || crate::ui::shell_bar::key(event)
        {
            return true;
        }
        if matches!(event, KeyEvent::CtrlP) {
            toggle();
            return true;
        }
        // Before the pages, of which the settings take every other key. On
        // the bench the other pages leave them to the terminal beside them.
        let reads = terminal_reads(&ui) || !ui.desk && ui.view != ShellViewV1::Settings;
        match crate::shell::program_keys::over_all(event, reads) {
            Some(OverAll::Keys) => return toggle_keys(),
            Some(OverAll::Windows) => {
                crate::ui::shell_overview::toggle();
                return true;
            }
            None => {}
        }
        if spatial_key(ui, event)
            || settings_key(event)
            || system_key(event)
            || updates_key(event)
            || parts_key(event)
        {
            return true;
        }
        // On a desk what is typed beside a window or the terminal finds
        // things, and Esc leads home.
        let own = ui.desk
            && ui.view != ShellViewV1::Terminal
            && ui.view != ShellViewV1::Tile
            && crate::ui::compositor::focused_id().is_none_or(|id| id == SHELL_WINDOW_ID);
        // The dock has the keys it was given, until one is not its. What
        // switches to Japanese there or on a page is for the search.
        if crate::ui::shell_dock::key(event) || own && switch_desk_input(event) {
            return true;
        }
        match event {
            KeyEvent::Tab | KeyEvent::Down
                if own && ui.view == ShellViewV1::Home && crate::ui::shell_dock::take_keys() =>
            {
                return true;
            }
            KeyEvent::Char(ch) if own && !ch.is_control() && *ch != ' ' => {
                toggle();
                return shell::shell_ui().palette.is_some() && key(event);
            }
            KeyEvent::Esc if own => {
                if ui.view != ShellViewV1::Home {
                    show(ShellViewV1::Home);
                } else {
                    let _ = crate::ui::shell_toast::fold_front();
                }
                return true;
            }
            _ => return desk_reads() && crate::shell::program_keys::ends_on_desk(event),
        }
    }
    if matches!(event, KeyEvent::AltTab | KeyEvent::AltShiftTab) {
        // It goes, as when a window is picked.
        toggle();
        return false;
    }
    let cfg = shell::shell_config();
    let mut outcome = ShellOutcomeV1::of(cfg, ui);
    let mut composer = COMPOSER.lock();
    let shift = crate::ui::runtime::key_with_shift();
    let taken = crate::ui::text_target::feed(&mut composer, event, shift, |text| {
        for ch in text {
            outcome = shell::shell_palette_key(cfg, outcome.ui, ShellPaletteKeyV1::Char(*ch));
        }
    });
    let key = match event {
        _ if taken => None,
        KeyEvent::Char(ch) => Some(ShellPaletteKeyV1::Char(*ch)),
        KeyEvent::Backspace => Some(ShellPaletteKeyV1::Backspace),
        KeyEvent::Up | KeyEvent::CtrlUp => Some(ShellPaletteKeyV1::Up),
        KeyEvent::Down | KeyEvent::CtrlDown | KeyEvent::Tab => Some(ShellPaletteKeyV1::Down),
        KeyEvent::Enter => Some(ShellPaletteKeyV1::Enter),
        KeyEvent::Esc | KeyEvent::CtrlC | KeyEvent::CtrlP => Some(ShellPaletteKeyV1::Esc),
        // Every other key is the palette's too, and does nothing.
        _ => None,
    };
    if let Some(key) = key {
        outcome = shell::shell_palette_key(cfg, outcome.ui, key);
    }
    outcome.ui.palette = outcome
        .ui
        .palette
        .map(|palette| palette.with_preedit(composer.preedit()));
    if outcome.ui.palette.is_some() {
        crate::ui::shell_feed::set_input(
            crate::ui::shell_feed::InputOwner::Palette,
            Some(crate::ui::shell_feed::composing(&composer)),
        );
    }
    // Carrying the outcome out may open or close windows and draw: without
    // the composer's lock.
    drop(composer);
    if let Some(layout) = crate::ui::window::shell_shown_layout() {
        let mac = crate::runtime::tasks::host_view::shell_view();
        outcome.ui.palette = outcome.ui.palette.map(|open| open.held(&layout, &mac));
    }
    apply(outcome, cfg, ui);
    true
}
