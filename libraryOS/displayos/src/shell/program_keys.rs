//! Keys for a program that draws on the terminal (`run --tty`).
//!
//! Every key goes to it as the bytes an xterm sends, in the modes it set
//! (`ui::terminal::key_bytes`); Ctrl+V pastes what was copied, put between
//! the marks of a paste when it asked for them. The system keeps no line
//! discipline for it, so Ctrl+C and Ctrl+D are bytes it reads; a program
//! that showed no sign of reading keys one by one (`draws_on_its_own`) is
//! one that takes lines, and for it they also stop it and end its input,
//! as a terminal would.

use crate::drivers::keyboard::KeyEvent;
use crate::runtime::run_job;
use crate::ui;

mod route;
pub(crate) use route::{OverAll, dispatch, ends_on_desk, over_all};

/// A key typed while the program draws in the active terminal.
pub(crate) fn key(event: &KeyEvent, now_ms: u64) {
    let modes = ui::terminal::program_modes().unwrap_or(ui::terminal::ProgramModes::START);
    let shift = crate::ui::runtime::key_with_shift();
    if matches!(event, KeyEvent::CtrlV) && !shift {
        paste(modes);
        return;
    }
    let Some(bytes) = ui::terminal::key_bytes(event, shift, modes) else {
        return;
    };
    if !run_job::keys(&bytes) {
        ui::shell_feed::notify(
            ui::shell::ShellNoticeKindV1::Attention,
            "プログラムがキーを受け取っていません",
        );
        return;
    }
    let takes_lines = !ui::terminal::draws_on_its_own(&modes, ui::terminal::program_alt_active());
    match event {
        KeyEvent::CtrlC if takes_lines => {
            let _ = run_job::interrupt(now_ms);
        }
        KeyEvent::CtrlD if takes_lines => {
            let _ = run_job::end_keys();
        }
        _ => {}
    }
}

/// What was copied, sent to the program as a paste.
fn paste(modes: ui::terminal::ProgramModes) {
    let copied = ui::clipboard::get_text();
    if copied.is_empty() {
        return;
    }
    let text = alloc::string::String::from_utf8_lossy(&copied);
    let bytes = ui::terminal::paste_bytes(&text, modes);
    if !run_job::keys(&bytes) {
        ui::shell_feed::notify(
            ui::shell::ShellNoticeKindV1::Attention,
            "貼り付けが大きすぎるか、プログラムが入力を受け取っていません",
        );
    }
}
