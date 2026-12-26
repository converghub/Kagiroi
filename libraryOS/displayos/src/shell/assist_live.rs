//! The state of what the shell offers while a line is typed (`assist`),
//! and the keys that act on it. The prompt's key handling asks here first
//! (`key`), opens the list with Tab (`tab`), and after each batch of keys
//! has the terminal draw what follows from the line (`after_keys`).
//!
//! - Tab with two words or more opens the list over the line. While it is
//!   open ↑↓, Tab and Shift+Tab choose, Enter or → puts the chosen word in,
//!   Esc closes it, and typing narrows it.
//! - The rest of the newest line of the history that starts with what is
//!   typed is shown faint behind the caret at the line's end: → or End
//!   takes it, Ctrl+→ or Alt+F one word of it. Lines kept out of the
//!   history are not there to show.
//! - A word that names no command gets its near name below the error; Tab
//!   at the empty prompt right after puts the line in again with that name
//!   (`offer_near`). Any other key lets the offer go.

use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

use crate::drivers::keyboard::KeyEvent;
use crate::shell::assist::{self, Menu};
use crate::shell::completion::{self, Completion, Names};
use crate::shell::line_edit::{EditKind, LineEdits, ensure_line_capacity, insert_text};
use crate::util::sync::Mutex;

struct Live {
    menu: Option<Menu>,
    /// The line Tab puts in after a word named no command, and where the
    /// near name stands in it.
    fix: Option<(Vec<char>, Range<usize>)>,
    /// The last line run whose first word names no command.
    unknown: Vec<char>,
    /// The terminal it all belongs to.
    session: usize,
    /// What the terminal was last told to show.
    shown: Option<crate::ui::terminal::MenuView>,
    /// What the next line run is part of: the whole line typed, when it is
    /// the first command of several (`chain_entered`), or an empty one for
    /// a command that follows another (`piece_follows`).
    whole: Option<Vec<char>>,
}

static LIVE: Mutex<Live> = Mutex::new(Live {
    menu: None,
    fix: None,
    unknown: Vec::new(),
    session: 0,
    shown: None,
    whole: None,
});

/// The next line run is the first command of `whole`, a line of several:
/// a fix of its first word puts in the whole line again.
pub(crate) fn chain_entered(whole: Vec<char>) {
    LIVE.lock().whole = Some(whole);
}

/// The next line run follows another command of its line: the line typed
/// did not start with it, so a word of it that names no command gets its
/// near name said but no fix.
pub(crate) fn piece_follows() {
    LIVE.lock().whole = Some(Vec::new());
}

/// What the line is typed for now.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Typing {
    /// Japanese is being composed at the caret.
    pub(crate) composing: bool,
    /// A program takes the line.
    pub(crate) program_reads: bool,
    /// Text of the line is selected.
    pub(crate) selecting: bool,
    /// The pager or the history search has the keys.
    pub(crate) overlay: bool,
}

impl Typing {
    /// Whether the history's rest may be shown.
    fn rests(self) -> bool {
        !(self.composing || self.program_reads || self.selecting || self.overlay)
    }
}

fn first_word(line: &[char]) -> &[char] {
    let start = line
        .iter()
        .take_while(|ch| matches!(ch, ' ' | '\t'))
        .count();
    let len = line[start..]
        .iter()
        .take_while(|ch| !matches!(ch, ' ' | '\t'))
        .count();
    &line[start..start + len]
}

/// A line is run: kept when its first word names no command, for the fix
/// its error may offer. Lines of known commands are not kept.
pub(crate) fn line_dispatched(line: &[char]) {
    let word = first_word(line);
    let mut live = LIVE.lock();
    live.unknown.clear();
    let whole = live.whole.take();
    if !word.is_empty() && completion::named(word).is_none() {
        // A whole line left from a line that never got here is not this
        // one's.
        let typed = match whole {
            Some(whole) if whole.is_empty() || first_word(&whole) == word => whole,
            _ => line.to_vec(),
        };
        live.unknown.extend_from_slice(&typed);
    }
}

/// What is said below the error of `word`, which names no command: its
/// near name, with Tab to fix the line when the line was the one run.
pub(crate) fn offer_near(word: &[char]) -> Option<String> {
    let name = completion::near_name(word)?;
    let mut live = LIVE.lock();
    let fixed = assist::fixed_line(&live.unknown, word, name);
    let fixable = fixed.is_some();
    live.fix = fixed;
    live.session = crate::ui::terminal::active_session();
    live.unknown.clear();
    Some(if fixable {
        assist::near_hint(name)
    } else {
        alloc::format!("もしかして {name}")
    })
}

/// The names Tab can offer besides the table's: documents from the index
/// the store last confirmed, and the files of `fs`. Nothing is asked for.
fn names() -> (Vec<String>, Vec<String>, Vec<String>) {
    let (notes, trashed) = crate::storage::documents::with_index(|index| {
        (
            index.live().map(|entry| entry.title.clone()).collect(),
            index.trash().map(|entry| entry.title.clone()).collect(),
        )
    })
    .unwrap_or_default();
    let files = crate::shell::fs::ramfs()
        .list()
        .iter()
        .map(|record| String::from(record.name.as_str()))
        .collect();
    (notes, trashed, files)
}

fn sub_about(command: &str, sub: &str) -> &'static str {
    if command == "shell" {
        crate::ui::shell::shell_word_about(sub)
    } else {
        ""
    }
}

/// Puts `text` in the line in place of all of it, the caret at `caret`.
fn set_line(
    line_buf: &mut Vec<char>,
    line_len: &mut usize,
    cursor: &mut usize,
    text: &[char],
    caret: usize,
) -> bool {
    if !ensure_line_capacity(line_buf, text.len()) {
        return false;
    }
    line_buf[..text.len()].copy_from_slice(text);
    *line_len = text.len();
    *cursor = caret.min(text.len());
    true
}

/// The rest of the history behind the caret of `line`, when it is shown.
fn history_rest(line: &[char], cursor: usize, typing: Typing) -> Vec<char> {
    if !typing.rests() || cursor != line.len() {
        return Vec::new();
    }
    let history = unsafe { &crate::runtime::tasks::display_state_ref().history };
    let entries = || history.iter().map(|entry| entry.as_slice());
    // Behind a `;`, `&&` or `||` the command typed there is looked for too,
    // as a line of its own.
    let piece = &line[crate::shell::chain::piece_start(line)..];
    let piece = &piece[piece
        .iter()
        .take_while(|ch| matches!(ch, ' ' | '\t'))
        .count()..];
    assist::history_rest(entries(), line)
        .or_else(|| {
            (piece.len() < line.len())
                .then(|| assist::history_rest(entries(), piece))
                .flatten()
        })
        .map(<[char]>::to_vec)
        .unwrap_or_default()
}

/// A key at the prompt, before the prompt's own handling: true when it
/// acted on the list, the faint rest or the offered fix, and is used.
pub(crate) fn key(
    event: &KeyEvent,
    shift: bool,
    line_buf: &mut Vec<char>,
    line_len: &mut usize,
    cursor: &mut usize,
    edits: &mut LineEdits,
    typing: Typing,
) -> bool {
    let mut live = LIVE.lock();
    let session = crate::ui::terminal::active_session();
    if live.session != session {
        live.menu = None;
        live.fix = None;
        live.session = session;
    }
    // The fix offered after a word that named no command: Tab at the empty
    // prompt takes it, any key lets it go.
    if let Some((fixed, range)) = live.fix.take()
        && matches!(event, KeyEvent::Tab)
        && *line_len == 0
        && !typing.composing
    {
        drop(live);
        edits.record(&line_buf[..*line_len], *cursor, EditKind::Other);
        if set_line(line_buf, line_len, cursor, &fixed, fixed.len()) {
            crate::ui::terminal::set_mend(Some((range, &fixed)));
        }
        return true;
    }
    let line = &line_buf[..*line_len];
    if let Some(menu) = live.menu.as_mut() {
        match event {
            KeyEvent::Tab => menu.step(shift),
            KeyEvent::Down => menu.step(false),
            KeyEvent::Up => menu.step(true),
            KeyEvent::Enter | KeyEvent::Right => {
                let (text, at) = menu.accept(line, *cursor);
                live.menu = None;
                drop(live);
                edits.record(&line_buf[..*line_len], *cursor, EditKind::Other);
                set_line(line_buf, line_len, cursor, &text, at);
            }
            KeyEvent::Esc => live.menu = None,
            _ => return false,
        }
        return true;
    }
    drop(live);
    // The faint rest: → and End take all of it, Ctrl+→ and Alt+F a word.
    let whole = matches!(event, KeyEvent::Right | KeyEvent::End);
    let word = matches!(event, KeyEvent::WordRight | KeyEvent::AltF);
    if (whole || word) && !shift && *cursor == *line_len {
        let rest = history_rest(line, *cursor, typing);
        if !rest.is_empty() {
            let take = if word {
                assist::one_word(&rest)
            } else {
                rest.len()
            };
            edits.record(&line_buf[..*line_len], *cursor, EditKind::Other);
            *cursor = *line_len;
            let _ = insert_text(line_buf, line_len, cursor, &rest[..take]);
            return true;
        }
    }
    false
}

/// Tab at the prompt with no list open: the word at the caret is completed
/// as far as all the words it can become agree, and with two or more of
/// them the list opens.
pub(crate) fn tab(
    line_buf: &mut Vec<char>,
    line_len: &mut usize,
    cursor: &mut usize,
    edits: &mut LineEdits,
) {
    let (notes, trashed, files) = names();
    let here = crate::runtime::run_job::names_here();
    let aliases: Vec<(String, String)> = crate::ui::shell::shell_config()
        .aliases()
        .map(|alias| {
            (
                String::from(alias.name.as_str()),
                String::from(alias.command.as_str()),
            )
        })
        .collect();
    let names = Names {
        notes: &notes,
        trashed: &trashed,
        files: &files,
        here: &here,
        sub_about,
        aliases: &aliases,
    };
    let line = line_buf[..*line_len].to_vec();
    let Some(offer) = completion::offer(&line, *cursor, &names) else {
        return;
    };
    if let Completion::Insert(missing) = completion::complete_with(&line, *cursor, &names) {
        edits.record(&line, *cursor, EditKind::Other);
        let _ = insert_text(line_buf, line_len, cursor, &missing);
    }
    if let Some(mut menu) = Menu::open(offer)
        && menu.follow(&line_buf[..*line_len], *cursor)
    {
        let mut live = LIVE.lock();
        live.menu = Some(menu);
        live.session = crate::ui::terminal::active_session();
    }
}

/// After a batch of keys: the list follows the line or closes, and the
/// terminal is told what to draw. Returns what the bottom bar says of how
/// to go on, and whether the line is to be drawn again for it.
pub(crate) fn after_keys(line: &[char], cursor: usize, typing: Typing) -> (&'static str, bool) {
    let mut live = LIVE.lock();
    let session = crate::ui::terminal::active_session();
    if live.session != session {
        live.session = session;
        live.unknown.clear();
        live.whole = None;
        live.menu = None;
        live.fix = None;
    }
    if typing.composing || typing.program_reads || typing.overlay {
        live.menu = None;
    }
    if live
        .menu
        .as_mut()
        .is_some_and(|menu| !menu.follow(line, cursor))
    {
        live.menu = None;
    }
    let update = match live.menu.as_mut() {
        Some(menu) => menu.take_view_changed(),
        None => live.shown.is_some(),
    };
    if update {
        let view = live.menu.as_ref().map(|menu| {
            let (first, total) = menu.window();
            crate::ui::terminal::MenuView {
                rows: menu
                    .rows()
                    .map(|choice| (choice.word.clone(), choice.about.clone()))
                    .collect(),
                chosen: menu.chosen_row(),
                first,
                total,
                word_chars: menu.word_chars(),
            }
        });
        if view != live.shown {
            live.shown = view.clone();
            crate::ui::terminal::set_menu(view);
        }
    }
    let rest = match live.menu.as_ref() {
        Some(menu) if !typing.composing => menu.rest(line, cursor),
        Some(_) => Vec::new(),
        None => {
            drop(live);
            let rest = history_rest(line, cursor, typing);
            live = LIVE.lock();
            rest
        }
    };
    let fix = live.fix.is_some() && line.is_empty();
    let hint = assist::hint(live.menu.is_some(), !rest.is_empty(), fix);
    drop(live);
    let redraw = crate::ui::terminal::set_rest(line, &rest)
        | crate::ui::terminal::set_busy(typing.program_reads);
    (hint, redraw)
}
