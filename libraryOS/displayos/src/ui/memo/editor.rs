//! What the Memo window does with keys, presses and the answers of the
//! document store. Pure: it asks for things (`Effect`) instead of doing
//! them, and draws into the pixels it is given.

use super::buffer::{Buffer, Field};
use super::view::{self, Geometry, Hit, Look, Scene, SheetRow, State};
use super::wrap::{self, Row};
use crate::storage::documents::index::{Index, MAX_TEXT, MAX_TITLE};
use crate::storage::documents::{Asker, Job, News, Which, Why};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

/// Documents held at once, with what was typed into each of them.
const MAX_DOCS: usize = 8;
const CPP_LIMIT: usize = if MAX_TEXT < 65536 { MAX_TEXT } else { 65536 };
/// Typing has paused: what is unsaved is kept.
const QUIET_MS: u64 = 3_000;
/// It is kept at least this often while typing goes on.
const KEEP_MS: u64 = 20_000;
/// How long a short answer stays in the status row.
const SAID_MS: u64 = 6_000;
/// A drag beyond the page's edge moves it a row this often.
const DRAG_SCROLL_MS: u64 = 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    WordLeft,
    WordRight,
    Home,
    End,
    PageUp,
    PageDown,
    SelectAll,
    Copy,
    Cut,
    Paste(String),
    Undo,
    Redo,
    Save,
    New,
    Find,
    Counts,
    RunCpp,
    NextTask,
    ToggleTask,
    List,
    Rename,
    /// From the caret to the end of its line.
    KillLine,
    /// From the start of the line to the caret.
    KillStart,
    KillWord,
}

/// Something for the caller to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Ask(Job),
    Copy(String),
    RunCpp {
        source: String,
        input: Option<String>,
    },
}

/// One document in the window's memory.
#[derive(Clone)]
struct Doc {
    // Stable across the first draft write, unique even when slots are reused.
    buffer_id: u64,
    id: Option<u16>,
    title: String,
    /// Name requested while the first disk ID is still outstanding.
    pending_title: Option<String>,
    version: u32,
    buffer: Buffer,
    /// The buffer's revision that is on the disk as `version`.
    saved: u64,
    /// The buffer's revision that is kept on the disk without being saved.
    kept: u64,
    /// Revision the user explicitly chose to replace with the saved text.
    discard_revision: Option<u64>,
    saving: Option<u64>,
    /// It was to be saved once more while a save was under way.
    again: bool,
    keeping: Option<u64>,
    /// Something was saved into it elsewhere since.
    stale: bool,
    trouble: Option<Why>,
    changed_ms: u64,
    /// When it first differed from what is kept.
    since_ms: Option<u64>,
    first: usize,
    goal: Option<i32>,
}

impl Doc {
    fn new(title: String, next_buffer: &mut u64) -> Self {
        let buffer_id = *next_buffer;
        *next_buffer += 1;
        let buffer = Buffer::new("", MAX_TEXT);
        let revision = buffer.revision();
        Self {
            buffer_id,
            id: None,
            title,
            pending_title: None,
            version: 0,
            buffer,
            saved: revision,
            kept: revision,
            discard_revision: None,
            saving: None,
            again: false,
            keeping: None,
            stale: false,
            trouble: None,
            changed_ms: 0,
            since_ms: None,
            first: 0,
            goal: None,
        }
    }

    fn unsaved(&self) -> bool {
        self.buffer.revision() != self.saved
    }

    fn which(&self) -> Which {
        match self.id {
            Some(id) => Which::Id(id),
            None => Which::New(self.title.clone()),
        }
    }

    fn state(&self) -> State {
        if self.saving.is_some() {
            State::Saving
        } else if let Some(why) = self.trouble {
            State::NotSaved(why.words())
        } else if !self.unsaved() {
            match self.version {
                0 => State::Empty,
                version => State::Saved(version),
            }
        } else if self.buffer.revision() == self.kept {
            State::DraftKept
        } else {
            State::Unsaved
        }
    }
}

/// One row of the list: a document, or one that was never on the disk.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Item {
    id: Option<u16>,
    title: String,
    detail: String,
    draft: bool,
    trashed: bool,
    /// Some version of it was saved.
    saved: bool,
}

#[derive(Clone)]
struct List {
    selected: usize,
    first: usize,
    focused: bool,
    naming: Option<(Which, Field)>,
}

/// A second, explicitly selected note, including unsaved edits. Only its
/// bytes are passed to the program. Disk IDs can change on autosave.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CppInput {
    buffer_id: u64,
    revision: u64,
    title: String,
    text: String,
}

impl CppInput {
    fn capture(doc: &Doc) -> Option<Self> {
        if doc.stale
            || !(1..=CPP_LIMIT).contains(&doc.buffer.bytes())
            || doc.buffer.chars().contains(&'\0')
        {
            return None;
        }
        Some(Self {
            buffer_id: doc.buffer_id,
            revision: doc.buffer.revision(),
            title: doc.pending_title.as_ref().unwrap_or(&doc.title).clone(),
            text: doc.buffer.text(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Ask {
    /// Exact source the person asked to build, including an unsaved selection.
    RunCpp {
        scope: TextScope,
        source: String,
        input: Option<CppInput>,
    },
    /// Text that was not saved last time is shown: keep it, or go back.
    Recovered {
        id: u16,
        version: u32,
    },
    /// The document was saved elsewhere since it was opened.
    Conflict {
        id: u16,
    },
    Remove {
        id: u16,
        title: String,
    },
}

#[derive(Clone)]
struct Search {
    query: Field,
    /// For which text (revision and query) `hits` was looked up.
    hits: Vec<usize>,
}

/// Japanese being composed at the caret, and what it may become.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Composing {
    pub preedit: Vec<char>,
    /// Where the caret is in it.
    pub caret: usize,
    /// The part of it the keys act on.
    pub phrase: Range<usize>,
    /// The candidates in view, the chosen one among them, how many come
    /// before them and how many there are in all.
    pub candidates: Vec<String>,
    pub selected: usize,
    pub first: usize,
    pub total: usize,
}

/// What a press in the page does until it is released.
#[derive(Clone, Copy)]
struct Drag {
    /// What the press itself took: the selection grows around it.
    from: usize,
    to: usize,
    clicks: u8,
    scrolled_ms: u64,
}

#[derive(Clone)]
pub struct Editor {
    docs: Vec<Doc>,
    next_buffer: u64,
    current: usize,
    items: Vec<Item>,
    /// The index was read at least once.
    listed: bool,
    /// What is to be shown once the store answers.
    opening: Option<Which>,
    /// Wait for the list, then show the document used last.
    opening_last: bool,
    list: Option<List>,
    search: Option<Search>,
    ask: Option<Ask>,
    said: Option<(String, u64)>,
    counted: Option<(TextScope, bool)>,
    cpp_available: bool,
    trashed: Option<u16>,
    composing: Composing,
    kana: bool,
    drag: Option<Drag>,
    effects: Vec<Effect>,
    look: Look,
    size: (i32, i32),
    caret_shown: bool,
    focused: bool,
    moved_ms: u64,
    drawn: view::Drawn,
    layout: Option<Layout>,
}

/// The shown text in rows, and what it was laid out for.
#[derive(Clone)]
struct Layout {
    key: (u64, u64, i32, Look, Vec<char>),
    compose_at: usize,
    text: Vec<char>,
    rows: Vec<Row>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TextScope {
    slot: usize,
    buffer_id: u64,
    revision: u64,
    selection: Option<(usize, usize)>,
    caret: usize,
    composing: bool,
}

impl Editor {
    fn text_scope(&self) -> Option<TextScope> {
        self.doc().map(|doc| TextScope {
            slot: self.current,
            buffer_id: doc.buffer_id,
            revision: doc.buffer.revision(),
            selection: doc.buffer.selection(),
            caret: doc.buffer.caret(),
            composing: !self.composing.preedit.is_empty(),
        })
    }

    fn clear_count(&mut self) {
        if self.counted.take().is_some() {
            self.said = None;
        }
    }

    /// Current page payload for the placement policy. No title or text leaves the editor.
    pub fn active_bytes(&self) -> usize {
        self.doc().map_or(0, |doc| doc.buffer.bytes())
    }

    pub fn active_position(&self) -> (u64, u64) {
        self.doc().map_or((0, 0), |doc| {
            (doc.buffer.revision(), doc.buffer.caret() as u64)
        })
    }

    /// Observe the confirmed autosave and its exact buffer revision in editor tests.
    #[cfg(test)]
    pub(crate) fn observable_draft(&self) -> Option<(u64, u64)> {
        // A tab can still show its previous draft while a replacement is
        // queued. Reopening the tab clears opening but not discard_revision.
        let revision = self.command_target()?.revision();
        let doc = self.doc()?;
        (doc.unsaved()
            && doc.kept == revision
            && !doc.buffer.chars().is_empty()
            && doc.keeping.is_none()
            && doc.saving.is_none()
            && !doc.stale
            && doc.trouble.is_none()
            && doc.discard_revision.is_none()
            && self.effects.is_empty())
        .then_some((doc.buffer_id, revision))
    }

    #[cfg(feature = "live-sentence-trial")]
    pub(super) fn trial_parts(&self) -> (Option<&Buffer>, &Composing) {
        (self.doc().map(|doc| &doc.buffer), &self.composing)
    }

    pub fn has_unsaved(&self) -> bool {
        self.docs.iter().any(Doc::unsaved)
    }

    pub fn new(look: Look) -> Self {
        Self {
            docs: Vec::new(),
            next_buffer: 1,
            current: 0,
            items: Vec::new(),
            listed: false,
            opening: None,
            opening_last: false,
            list: None,
            search: None,
            ask: None,
            said: None,
            counted: None,
            cpp_available: false,
            trashed: None,
            composing: Composing::default(),
            kana: false,
            drag: None,
            effects: Vec::new(),
            look,
            size: (0, 0),
            caret_shown: true,
            focused: true,
            moved_ms: 0,
            drawn: view::Drawn::default(),
            layout: None,
        }
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        core::mem::take(&mut self.effects)
    }

    fn ask_for(&mut self, job: Job) {
        self.effects.push(Effect::Ask(job));
    }

    fn say(&mut self, text: String, now: u64) {
        self.counted = None;
        self.said = Some((text, now + SAID_MS));
    }

    fn doc(&self) -> Option<&Doc> {
        self.docs.get(self.current)
    }

    fn doc_mut(&mut self) -> Option<&mut Doc> {
        self.docs.get_mut(self.current)
    }

    /// When the caret last moved: it blinks from then on.
    pub fn moved_ms(&self) -> u64 {
        self.moved_ms
    }

    /// Whether a key is text for a name or the search field, or goes to the
    /// page or the list.
    pub fn takes_text(&self) -> bool {
        self.ask.is_none()
            && self
                .list
                .as_ref()
                .is_none_or(|list| !list.focused || list.naming.is_some())
    }

    /// What is being composed, for drawing. The text only gets what is
    /// committed (`commit`).
    pub fn set_composing(&mut self, composing: Composing, kana: bool, now: u64) {
        self.composing = composing;
        self.kana = kana;
        self.moved_ms = now;
        self.show_caret();
    }

    /// Text that was composed goes where typed text goes.
    pub fn commit(&mut self, text: &str, now: u64) {
        self.composing = Composing::default();
        self.put(text, now);
    }

    // ---- opening -----------------------------------------------------------

    /// Shows the document titled `title`, or without one the one used last.
    pub fn open(&mut self, title: Option<&str>, now: u64) {
        match title {
            Some(title) => self.open_which(Which::Titled(String::from(title)), now),
            None if self.docs.is_empty() => {
                self.opening_last = true;
                self.ask_for(Job::List);
            }
            None => {}
        }
    }

    pub fn open_id(&mut self, id: u16, now: u64) {
        self.open_which(Which::Id(id), now);
    }

    fn cancel_cpp_on_navigation(&mut self, now: u64) {
        if matches!(self.ask, Some(Ask::RunCpp { .. })) {
            self.ask = None;
            self.say(
                "メモを切り替えたため C++ の実行を取り消しました".into(),
                now,
            );
        }
    }

    fn open_which(&mut self, which: Which, now: u64) {
        self.cancel_cpp_on_navigation(now);
        let held = self.docs.iter().position(|doc| match &which {
            Which::Id(id) => doc.id == Some(*id),
            Which::Titled(title) | Which::New(title) => doc.title == *title,
        });
        if let Some(at) = held {
            // What was saved elsewhere meanwhile is read again, unless that
            // would drop what was typed here.
            if !self.docs[at].stale || self.docs[at].unsaved() {
                self.show(at, now);
                return;
            }
        }
        if held.is_none() && !self.make_room() {
            self.say(
                String::from("未保存のノートが多すぎます。先にどれかを保存してください"),
                now,
            );
            return;
        }
        self.opening = Some(which.clone());
        self.ask_for(Job::Read {
            doc: which,
            draft: true,
        });
    }

    fn show(&mut self, at: usize, now: u64) {
        self.cancel_cpp_on_navigation(now);
        self.current = at;
        self.opening = None;
        self.drag = None;
        self.moved_ms = now;
        self.list_unstored();
        self.settle_question();
        self.ask_conflict();
        self.look_up();
        self.show_caret();
    }

    /// A question about the text of a note goes with that note, and one about
    /// the trash with what lies in it: an answer given later must not reach a
    /// note that is out of sight. Leaving the question loses nothing.
    fn settle_question(&mut self) {
        let shown = self.doc().and_then(|doc| doc.id);
        let stands = match &self.ask {
            None | Some(Ask::RunCpp { .. }) => true,
            Some(Ask::Recovered { id, .. } | Ask::Conflict { id }) => shown == Some(*id),
            Some(Ask::Remove { id, .. }) => self
                .items
                .iter()
                .any(|item| item.trashed && item.id == Some(*id)),
        };
        if !stands {
            self.ask = None;
        }
    }

    /// Asks what to do with the shown note when saving it found that it was
    /// saved elsewhere meanwhile: at once, or when it is shown again.
    fn ask_conflict(&mut self) {
        if let Some(doc) = self.doc()
            && doc.trouble == Some(Why::Changed)
            && let Some(id) = doc.id
        {
            self.ask = Some(Ask::Conflict { id });
        }
    }

    /// The list's choice follows what is shown, unless the keyboard is on
    /// the list.
    fn choose_shown(&mut self) {
        let at = self
            .doc()
            .and_then(|doc| self.items.iter().position(|item| item.id == doc.id));
        if let (Some(list), Some(at)) = (&mut self.list, at)
            && !list.focused
        {
            list.selected = at;
        }
        self.keep_choice();
    }

    /// The shown note's row while the note is not on the disk, where the
    /// others come from.
    fn unstored(&self) -> Option<Item> {
        let doc = self.doc().filter(|doc| doc.id.is_none())?;
        Some(Item {
            id: None,
            title: doc.title.clone(),
            detail: String::from("まだ保存していません"),
            draft: false,
            trashed: false,
            saved: false,
        })
    }

    /// Puts that row at the top of the list, or takes it away. The buttons
    /// under the list act on the marked row: without it the mark would stay
    /// on another note.
    fn list_unstored(&mut self) {
        let marked = self.chosen().map(|item| (item.id, item.title.clone()));
        self.items.retain(|item| item.id.is_some());
        if let Some(item) = self.unstored() {
            self.items.insert(0, item);
        }
        self.mark(marked);
        self.choose_shown();
    }

    /// Marks the row that was marked before the rows changed. A note that got
    /// its place on the disk meanwhile is the row with its name.
    fn mark(&mut self, marked: Option<(Option<u16>, String)>) {
        let Some((id, title)) = marked else {
            return;
        };
        let at = match id {
            Some(_) => self.items.iter().position(|item| item.id == id),
            None => self.items.iter().position(|item| item.title == title),
        };
        if let (Some(list), Some(at)) = (&mut self.list, at) {
            list.selected = at;
        }
    }

    /// Lets go of the document shown longest ago that has nothing unsaved,
    /// when there are too many.
    fn make_room(&mut self) -> bool {
        if self.docs.len() < MAX_DOCS {
            return true;
        }
        let free = (0..self.docs.len()).find(|at| {
            let doc = &self.docs[*at];
            *at != self.current && !doc.unsaved() && doc.saving.is_none()
        });
        let Some(at) = free else {
            return false;
        };
        self.docs.remove(at);
        if self.current > at {
            self.current -= 1;
        }
        true
    }

    fn new_doc(&mut self, now: u64) {
        if !self.make_room() {
            self.say(
                String::from("未保存のノートが多すぎます。先にどれかを保存してください"),
                now,
            );
            return;
        }
        let taken = |title: &str| {
            self.items.iter().any(|item| item.title == title)
                || self
                    .docs
                    .iter()
                    .any(|doc| doc.title == title || doc.pending_title.as_deref() == Some(title))
        };
        let mut title = String::from("Memo");
        let mut n = 2;
        while taken(&title) {
            title = format!("Memo {n}");
            n += 1;
        }
        self.docs.push(Doc::new(title, &mut self.next_buffer));
        // Before it is shown: the mark goes to it only when the keyboard is
        // not on the list.
        if let Some(list) = &mut self.list {
            list.focused = false;
        }
        self.show(self.docs.len() - 1, now);
    }

    // ---- the store's answers -------------------------------------------------

    /// Takes over the list of documents.
    pub fn list(&mut self, index: &Index) {
        self.listed = true;
        let marked = self.chosen().map(|item| (item.id, item.title.clone()));
        let stored = index.live().chain(index.trash()).map(|entry| Item {
            id: Some(entry.id),
            title: entry.title.clone(),
            detail: match (entry.version, entry.trashed) {
                (_, true) => String::from("ゴミ箱の中"),
                (0, _) => String::from("まだ保存していません"),
                (version, _) => format!(
                    "v{version}  {}",
                    size_words(entry.saved.as_ref().map_or(0, |kept| kept.bytes))
                ),
            },
            draft: entry.draft.is_some(),
            trashed: entry.trashed,
            saved: entry.version > 0,
        });
        self.items = self.unstored().into_iter().chain(stored).collect();
        // A document held here may have been renamed or saved elsewhere.
        for doc in &mut self.docs {
            if let Some(entry) = doc.id.and_then(|id| index.get(id)) {
                if doc.saving.is_none() && entry.version != doc.version {
                    doc.stale = true;
                }
                doc.title = entry.title.clone();
            }
        }
        self.mark(marked);
        self.choose_shown();
        self.settle_question();
    }

    /// Something else changed the documents: what is shown follows, as far
    /// as nothing typed here would be lost.
    pub fn follow(&mut self, index: &Index, now: u64) {
        self.list(index);
        let mut at = 0;
        while at < self.docs.len() {
            let doc = &mut self.docs[at];
            let gone = doc
                .id
                .is_some_and(|id| index.get(id).is_none_or(|entry| entry.trashed));
            if gone && doc.unsaved() {
                // What was typed stays, as a note that was never saved.
                doc.id = None;
                doc.version = 0;
                doc.kept = 0;
                doc.keeping = None;
                doc.saving = None;
            } else if gone {
                self.drop_doc(at, now);
                continue;
            }
            at += 1;
        }
        self.list_unstored();
        self.settle_question();
        if let Some(doc) = self.doc()
            && let Some(id) = doc.id
            && doc.stale
            && !doc.unsaved()
        {
            self.opening = Some(Which::Id(id));
            self.ask_for(Job::Read {
                doc: Which::Id(id),
                draft: false,
            });
        }
        self.show_caret();
    }

    pub fn told(&mut self, news: News, now: u64) {
        // A reload can replace the entire buffer with revision zero.
        if matches!(news, News::Text { .. }) {
            self.clear_count();
        }
        match news {
            News::Listed { .. } => {
                if core::mem::take(&mut self.opening_last) && self.docs.is_empty() {
                    match self.latest(None) {
                        Some(id) => self.open_id(id, now),
                        None => self.new_doc(now),
                    }
                }
            }
            News::Text {
                id,
                title,
                version,
                draft,
                text,
                ..
            } => self.text_came(id, title, version, draft, &text, now),
            News::Saved {
                id, title, version, ..
            } => {
                let held = self.docs.iter().position(|doc| {
                    doc.saving.is_some()
                        && (doc.id == Some(id) || doc.id.is_none() && doc.title == title)
                });
                if let Some(at) = held {
                    self.first_id(at, id);
                    let doc = &mut self.docs[at];
                    doc.version = version;
                    doc.saved = doc.saving.take().unwrap_or(doc.saved);
                    doc.kept = doc.saved;
                    doc.since_ms = None;
                    doc.stale = false;
                    doc.trouble = None;
                    let again = core::mem::take(&mut doc.again) && doc.unsaved();
                    if again {
                        self.save(at, false, now);
                    }
                }
            }
            News::Kept { id, doc, .. } => {
                if let Some(at) = self.keeping(&doc) {
                    self.first_id(at, id);
                    let doc = &mut self.docs[at];
                    doc.kept = doc.keeping.take().unwrap_or(doc.kept);
                    doc.since_ms = (doc.buffer.revision() != doc.kept).then_some(now);
                    self.save_after_keep(at, now);
                }
            }
            News::Deferred { doc, .. } => self.keep_interrupted(&doc, None, now),
            News::Forgotten { .. } => {}
            News::Renamed { id, title, .. } => {
                for doc in self.docs.iter_mut().filter(|doc| doc.id == Some(id)) {
                    doc.title = title.clone();
                }
                self.say(format!("名前を「{title}」に変えました"), now);
            }
            News::Trashed { id, title, .. } => {
                self.trashed = Some(id);
                if let Some(at) = self.docs.iter().position(|doc| doc.id == Some(id)) {
                    self.drop_doc(at, now);
                }
                self.say(
                    format!("「{title}」をゴミ箱に入れました。Ctrl+Z で戻せます"),
                    now,
                );
                if let Some(list) = &mut self.list {
                    list.focused = true;
                }
            }
            News::Restored { id, title, .. } => {
                self.trashed = None;
                self.say(format!("「{title}」を元に戻しました"), now);
                self.open_id(id, now);
                // It is the shown note now: the buttons under the list are
                // about it, also while the keyboard is on the list.
                self.mark(Some((Some(id), title)));
            }
            News::Removed { .. } => {
                self.say(String::from("完全に消しました"), now);
            }
            News::Failed { job, why, .. } => self.failed(job, why, now),
        }
    }

    fn drop_doc(&mut self, at: usize, now: u64) {
        self.cancel_cpp_on_navigation(now);
        self.docs.remove(at);
        if self.current > at {
            self.current -= 1;
        } else if self.current == at {
            self.current = self.current.min(self.docs.len().saturating_sub(1));
            self.layout = None;
        }
        if self.docs.is_empty() {
            // The document used before it, or an empty page.
            match self.latest(self.trashed) {
                Some(id) => self.open_id(id, now),
                None => self.new_doc(now),
            }
        }
        self.list_unstored();
        self.settle_question();
        self.look_up();
    }

    /// The note on the disk that was used last, other than `gone`.
    fn latest(&self, gone: Option<u16>) -> Option<u16> {
        self.items
            .iter()
            .filter(|item| !item.trashed && item.id != gone)
            .find_map(|item| item.id)
    }

    fn text_came(
        &mut self,
        id: u16,
        title: String,
        version: u32,
        draft: Option<u32>,
        text: &str,
        now: u64,
    ) {
        let held = self.docs.iter().position(|doc| doc.id == Some(id));
        let wanted = self.opening.as_ref().is_some_and(|which| match which {
            Which::Id(wanted) => *wanted == id,
            Which::Titled(wanted) | Which::New(wanted) => *wanted == title,
        });
        match held {
            // Asked for over what is shown: the saved text takes its place,
            // as a change that can be taken back.
            Some(at) if draft.is_none() => {
                let doc = &mut self.docs[at];
                let discard = doc.discard_revision.take() == Some(doc.buffer.revision());
                if !discard && (doc.unsaved() || version < doc.version) {
                    if wanted {
                        self.show(at, now);
                    }
                    return;
                }
                doc.buffer.select_all();
                let _ = doc.buffer.insert(text);
                doc.buffer.place(0, false);
                doc.version = version;
                doc.saved = doc.buffer.revision();
                doc.kept = doc.saved;
                doc.since_ms = None;
                doc.stale = false;
                doc.trouble = None;
                doc.first = 0;
                self.layout = None;
                if wanted {
                    self.show(at, now);
                }
                self.look_up();
                if discard {
                    self.ask_for(Job::Forget { id });
                }
            }
            Some(at) if wanted => self.show(at, now),
            Some(_) => {}
            None if wanted => {
                let mut doc = Doc::new(title, &mut self.next_buffer);
                doc.id = Some(id);
                doc.version = draft.unwrap_or(version);
                // The index is delivered before the text. The first list
                // update could not mark a tab that did not exist yet.
                doc.stale = doc.version != version;
                doc.buffer = Buffer::new(text, MAX_TEXT);
                doc.kept = doc.buffer.revision();
                // Text that was kept without being saved is still unsaved.
                doc.saved = if draft.is_some() { 0 } else { doc.kept };
                // It was being written: it goes on at its end.
                if draft.is_some() {
                    doc.buffer.place(doc.buffer.chars().len(), false);
                }
                self.docs.push(doc);
                self.show(self.docs.len() - 1, now);
                if draft.is_some() {
                    self.ask = Some(Ask::Recovered { id, version });
                }
            }
            None => {}
        }
    }

    fn failed(&mut self, job: Job, why: Why, now: u64) {
        match job {
            Job::Write { doc, .. } => {
                let held = self.docs.iter_mut().find(|held| {
                    held.saving.is_some()
                        && match &doc {
                            Which::Id(id) => held.id == Some(*id),
                            Which::Titled(title) | Which::New(title) => held.title == *title,
                        }
                });
                if let Some(held) = held {
                    held.saving = None;
                    if let Some(title) = held.pending_title.take() {
                        held.title = title;
                    }
                    held.again = false;
                    held.trouble = Some(why);
                    self.ask_conflict();
                }
            }
            Job::Keep { doc, .. } => self.keep_interrupted(&doc, Some(why), now),
            Job::List => {
                self.opening_last = false;
                if self.docs.is_empty() {
                    self.new_doc(now);
                }
                self.say(
                    format!("ディスクのノートを一覧できません: {}", why.words()),
                    now,
                );
            }
            Job::Read { doc, .. } => {
                if let Which::Id(id) = &doc
                    && let Some(held) = self.docs.iter_mut().find(|held| held.id == Some(*id))
                {
                    held.discard_revision = None;
                }
                self.opening = None;
                match doc {
                    // Asked for by a name nothing has: a new one with it.
                    Which::Titled(title) if why == Why::NotFound => {
                        self.docs.push(Doc::new(title, &mut self.next_buffer));
                        self.show(self.docs.len() - 1, now);
                    }
                    _ => {
                        if self.docs.is_empty() {
                            self.new_doc(now);
                        }
                        self.say(format!("開けません: {}", why.words()), now);
                    }
                }
            }
            Job::Rename { .. } => self.say(format!("名前を変えられません: {}", why.words()), now),
            Job::Trash { .. } => self.say(format!("ゴミ箱に入れられません: {}", why.words()), now),
            Job::Restore { .. } => self.say(format!("元に戻せません: {}", why.words()), now),
            Job::Remove { .. } => self.say(format!("完全に消せません: {}", why.words()), now),
            Job::Add { .. } | Job::Forget { .. } => {}
        }
    }

    /// What could not even be queued.
    pub fn refused(&mut self, job: Job, why: Why, now: u64) {
        self.failed(job, why, now);
    }

    // ---- saving --------------------------------------------------------------

    fn first_id(&mut self, at: usize, id: u16) {
        let doc = &mut self.docs[at];
        if doc.id.replace(id).is_some() {
            return;
        }
        if let Some((target, _)) = self.list.as_mut().and_then(|list| list.naming.as_mut())
            && matches!(target, Which::New(old) if *old == doc.title)
        {
            *target = Which::Id(id);
        }
        if let Some(title) = doc.pending_title.take() {
            self.ask_for(Job::Rename {
                doc: Which::Id(id),
                title,
            });
        }
        // The list came before the id: only now does it know the row.
        self.list_unstored();
    }

    fn save_after_keep(&mut self, at: usize, now: u64) {
        if self.docs[at].saving.is_none() && core::mem::take(&mut self.docs[at].again) {
            self.save(at, false, now);
        }
    }

    fn keeping(&self, which: &Which) -> Option<usize> {
        self.docs.iter().position(|doc| {
            doc.keeping.is_some()
                && match which {
                    Which::Id(id) => doc.id == Some(*id),
                    Which::New(title) => doc.id.is_none() && &doc.title == title,
                    Which::Titled(title) => &doc.title == title,
                }
        })
    }

    fn keep_interrupted(&mut self, which: &Which, failure: Option<Why>, now: u64) {
        let at = self.keeping(which);
        if let Some(at) = at {
            let doc = &mut self.docs[at];
            let revision = doc.keeping.take();
            if let Some(title) = doc.pending_title.take() {
                doc.title = title;
            }
            if let Some(why) = failure {
                doc.kept = revision.unwrap_or(doc.kept);
                doc.since_ms = None;
                doc.trouble = Some(why);
            }
            self.save_after_keep(at, now);
        }
    }

    fn save(&mut self, at: usize, over: bool, now: u64) {
        let Some(doc) = self.docs.get_mut(at) else {
            return;
        };
        if doc.saving.is_some() || (doc.id.is_none() && doc.keeping.is_some()) {
            doc.again = true;
            return;
        }
        if !doc.unsaved() && doc.version > 0 && doc.trouble.is_none() {
            let version = doc.version;
            self.say(format!("変更はありません（保存済み v{version}）"), now);
            return;
        }
        doc.saving = Some(doc.buffer.revision());
        doc.trouble = None;
        let job = Job::Write {
            doc: doc.which(),
            text: doc.buffer.text(),
            base: (doc.id.is_some() && !over).then_some(doc.version),
        };
        self.ask_for(job);
    }

    /// Keeps what is unsaved, of documents whose typing paused or that went
    /// without for long; with `all`, of every one that has something new.
    pub fn keep_unsaved(&mut self, all: bool, now: u64) {
        let mut nameless = self
            .docs
            .iter()
            .any(|doc| doc.keeping.is_some() && doc.id.is_none());
        let mut jobs = Vec::new();
        for doc in &mut self.docs {
            let revision = doc.buffer.revision();
            let empty = doc.id.is_none() && doc.buffer.chars().is_empty();
            if !doc.unsaved()
                || revision == doc.kept
                || doc.keeping.is_some()
                || doc.saving.is_some()
                || empty
                || (doc.id.is_none() && nameless)
            {
                continue;
            }
            let quiet = now.saturating_sub(doc.changed_ms) >= QUIET_MS;
            let long = doc
                .since_ms
                .is_some_and(|since| now.saturating_sub(since) >= KEEP_MS);
            if !(all || quiet || long) {
                continue;
            }
            nameless |= doc.id.is_none();
            doc.keeping = Some(revision);
            jobs.push(Job::Keep {
                doc: doc.which(),
                text: doc.buffer.text(),
                base: doc.version,
            });
        }
        for job in jobs {
            self.ask_for(job);
        }
    }

    /// Once per step. Returns when something is due next.
    pub fn tick(&mut self, now: u64) -> Option<u64> {
        self.keep_unsaved(false, now);
        if self.said.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.said = None;
            self.counted = None;
        }
        let keep = self
            .docs
            .iter()
            .filter(|doc| {
                doc.unsaved()
                    && doc.buffer.revision() != doc.kept
                    && doc.keeping.is_none()
                    && doc.saving.is_none()
                    && !(doc.id.is_none() && doc.buffer.chars().is_empty())
            })
            .map(|doc| {
                let long = doc.since_ms.map_or(u64::MAX, |since| since + KEEP_MS);
                (doc.changed_ms + QUIET_MS).min(long).max(now + 1)
            })
            .min();
        let said = self.said.as_ref().map(|(_, until)| *until);
        let drag = self.drag.map(|_| now + DRAG_SCROLL_MS);
        [keep, said, drag].into_iter().flatten().min()
    }

    // ---- keys ----------------------------------------------------------------

    fn count_text(&mut self, now: u64) {
        if self.ask.is_some() {
            return;
        }
        if let Some(doc) = self.doc() {
            let selection = doc.buffer.selected();
            let scope = if selection.is_some() {
                "選択"
            } else if self.composing.preedit.is_empty() {
                "全文"
            } else {
                "確定分"
            };
            let text = selection.unwrap_or_else(|| doc.buffer.text());
            let value = super::counts::summarize(&text);
            self.say(
                format!(
                    "{scope}  {} 行  {} 文字    未完了 {}   完了 {}",
                    value.lines, value.characters, value.pending, value.done
                ),
                now,
            );
            self.counted = self.text_scope().map(|scope| (scope, value.pending > 0));
        }
    }

    pub fn set_cpp_available(&mut self, available: bool) {
        self.cpp_available = available;
    }

    fn command_target(&self) -> Option<&Buffer> {
        if self.ask.is_some()
            || self.opening_last
            || self.search.is_some()
            || self.opening.is_some()
            || !self.composing.preedit.is_empty()
            || self
                .list
                .as_ref()
                .is_some_and(|list| list.focused || list.naming.is_some())
        {
            return None;
        }
        Some(&self.doc()?.buffer)
    }

    fn cpp_source(&self) -> Option<String> {
        let buffer = self.command_target()?;
        Some(buffer.selected().unwrap_or_else(|| buffer.text()))
    }

    fn confirm_cpp(&mut self, now: u64) {
        if !self.cpp_available {
            return;
        }
        let (Some(scope), Some(source)) = (self.text_scope(), self.cpp_source()) else {
            return;
        };
        if source.trim().is_empty() || source.len() > CPP_LIMIT || source.contains('\0') {
            self.say(
                format!("実行できる C++ コードを 1～{CPP_LIMIT} バイトで選択してください"),
                now,
            );
            return;
        }
        self.clear_count();
        self.drag = None;
        self.ask = Some(Ask::RunCpp {
            scope,
            source,
            input: None,
        });
        self.show_caret();
    }

    // Include “no input” in the rotation. Never substitute another document
    // on a stale confirmation, even if it occupies the same window slot.
    fn cycle_cpp_input(&mut self, backwards: bool) {
        let Some(Ask::RunCpp { scope, input, .. }) = &mut self.ask else {
            return;
        };
        let n = self.docs.len() + 1;
        let from = input
            .as_ref()
            .and_then(|saved| {
                self.docs
                    .iter()
                    .position(|d| d.buffer_id == saved.buffer_id)
            })
            .unwrap_or(n - 1);
        for step in 1..=n {
            let at = if backwards {
                from + n - step
            } else {
                from + step
            } % n;
            if at == n - 1 {
                *input = None;
                break;
            }
            if self.docs[at].buffer_id != scope.buffer_id
                && let Some(next) = CppInput::capture(&self.docs[at])
            {
                *input = Some(next);
                break;
            }
        }
    }

    fn task_target(&self) -> Option<&Buffer> {
        let buffer = self.command_target()?;
        buffer.selection().is_none().then_some(buffer)
    }

    fn task(&mut self, toggle: bool, now: u64) {
        let Some(buffer) = self.task_target() else {
            return;
        };
        if toggle {
            if buffer.task_done().is_none() {
                self.say(String::from("項目の行で Ctrl+D    未完了へ Ctrl+G"), now);
                return;
            }
            self.edit(now, Buffer::toggle_task);
        } else if let Some(mark) = buffer.next_task() {
            self.caret(false, |buffer, _| buffer.place(mark, false));
        } else {
            self.say(String::from("未完了の項目はありません"), now);
            return;
        }
        self.count_text(now);
    }

    pub fn key(&mut self, key: Key, shift: bool, now: u64) {
        self.moved_ms = now;
        if key == Key::RunCpp {
            return self.confirm_cpp(now);
        }
        if matches!(key, Key::NextTask | Key::ToggleTask) {
            return self.task(key == Key::ToggleTask, now);
        }
        if self.ask.is_some() {
            match key {
                Key::Tab if matches!(self.ask, Some(Ask::RunCpp { .. })) => {
                    return self.cycle_cpp_input(shift);
                }
                Key::Enter => return self.answer(true, now),
                Key::Escape => return self.answer(false, now),
                // Anything typed meanwhile is meant for the text: the shown
                // text stays, which loses nothing.
                _ if matches!(self.ask, Some(Ask::Recovered { .. })) => self.ask = None,
                _ => return,
            }
        }
        match key {
            Key::Save => return self.save(self.current, false, now),
            Key::New => return self.new_doc(now),
            Key::List => return self.toggle_list(),
            Key::Find => return self.toggle_search(),
            Key::Counts => return self.count_text(now),
            Key::Rename => return self.name_shown(),
            _ => {}
        }
        if self.list.as_ref().is_some_and(|list| list.focused) {
            return self.list_key(key, now);
        }
        if self.search.is_some() && self.search_key(&key, shift) {
            return;
        }
        self.page_key(key, shift, now);
    }

    /// Text for where typing goes: a name, what is looked for, the page.
    fn put(&mut self, text: &str, now: u64) {
        self.moved_ms = now;
        if let Some(list) = &mut self.list
            && list.focused
        {
            if let Some((_, name)) = &mut list.naming {
                for ch in text.chars() {
                    name.push(ch, MAX_TITLE);
                }
            }
            return;
        }
        if let Some(search) = &mut self.search {
            for ch in text.chars() {
                search.query.push(ch, 120);
            }
            self.look_up();
            self.step_search(0);
            return;
        }
        self.edit(now, |buffer| buffer.insert(text));
    }

    /// Changes the shown text. `change` says whether it fitted.
    fn edit(&mut self, now: u64, change: impl FnOnce(&mut Buffer) -> bool) {
        let Some(doc) = self.docs.get_mut(self.current) else {
            return;
        };
        let before = doc.buffer.revision();
        let fitted = change(&mut doc.buffer);
        if doc.buffer.revision() != before {
            doc.changed_ms = now;
            doc.since_ms.get_or_insert(now);
            doc.trouble = None;
        }
        doc.goal = None;
        if !fitted {
            self.say(String::from(Why::TooLong.words()), now);
        }
        self.moved_ms = now;
        self.look_up();
        self.show_caret();
    }

    /// Moves the caret. The place the column is held at for moves up and
    /// down is let go.
    fn caret(&mut self, shift: bool, to: impl FnOnce(&mut Buffer, bool)) {
        if let Some(doc) = self.doc_mut() {
            to(&mut doc.buffer, shift);
            doc.goal = None;
        }
        self.show_caret();
    }

    fn page_key(&mut self, key: Key, shift: bool, now: u64) {
        let rows = self.geometry().rows;
        match key {
            Key::Char(ch) => {
                let mut bytes = [0; 4];
                self.put(ch.encode_utf8(&mut bytes), now);
            }
            Key::Enter => self.edit(now, |buffer| buffer.insert("\n")),
            Key::Tab => self.edit(now, |buffer| buffer.insert("\t")),
            Key::Paste(text) => self.put(&text, now),
            Key::Backspace => self.edit(now, |buffer| {
                buffer.backspace();
                true
            }),
            Key::Delete => self.edit(now, |buffer| {
                buffer.delete();
                true
            }),
            Key::KillLine => self.edit(now, |buffer| {
                let (from, (_, end)) = (buffer.caret(), buffer.line_at(buffer.caret()));
                // At the end of a line, its line break.
                let to = if from == end {
                    (end + 1).min(buffer.chars().len())
                } else {
                    end
                };
                buffer.remove(from, to);
                true
            }),
            Key::KillStart => self.edit(now, |buffer| {
                buffer.remove(buffer.line_at(buffer.caret()).0, buffer.caret());
                true
            }),
            Key::KillWord => self.edit(now, |buffer| {
                buffer.remove(buffer.word_left(buffer.caret()), buffer.caret());
                true
            }),
            Key::Undo => self.undo(true, now),
            Key::Redo => self.undo(false, now),
            Key::Left => self.caret(shift, Buffer::left),
            Key::Right => self.caret(shift, Buffer::right),
            Key::WordLeft => self.caret(shift, |buffer, shift| {
                buffer.place(buffer.word_left(buffer.caret()), shift);
            }),
            Key::WordRight => self.caret(shift, |buffer, shift| {
                buffer.place(buffer.word_right(buffer.caret()), shift);
            }),
            Key::SelectAll => {
                if let Some(doc) = self.doc_mut() {
                    doc.buffer.select_all();
                }
            }
            Key::Home | Key::End => {
                self.lay_out();
                if let (Some(layout), Some(doc)) = (&self.layout, self.docs.get_mut(self.current)) {
                    let row = layout.rows[wrap::row_of(&layout.rows, doc.buffer.caret())];
                    let at = if key == Key::Home || row.from == row.to {
                        row.from
                    } else if row.ends {
                        row.to
                    } else {
                        row.to - 1
                    };
                    doc.buffer.place(at, shift);
                    doc.goal = None;
                }
                self.show_caret();
            }
            Key::Up => self.move_rows(-1, shift),
            Key::Down => self.move_rows(1, shift),
            Key::PageUp => self.move_rows(1 - rows as i32, shift),
            Key::PageDown => self.move_rows(rows as i32 - 1, shift),
            Key::Copy | Key::Cut => {
                if let Some(text) = self.doc().and_then(|doc| doc.buffer.selected()) {
                    self.effects.push(Effect::Copy(text));
                    if key == Key::Cut {
                        self.edit(now, |buffer| {
                            buffer.delete();
                            true
                        });
                    }
                }
            }
            Key::Escape => {
                if let Some(doc) = self.doc_mut() {
                    doc.buffer.place(doc.buffer.caret(), false);
                }
            }
            Key::Save
            | Key::New
            | Key::Find
            | Key::Counts
            | Key::RunCpp
            | Key::NextTask
            | Key::ToggleTask
            | Key::List
            | Key::Rename => {}
        }
    }

    fn undo(&mut self, back: bool, now: u64) {
        self.edit(now, |buffer| {
            if back {
                buffer.undo();
            } else {
                buffer.redo();
            }
            true
        });
    }

    /// The caret some rows up or down, in the column it started from.
    fn move_rows(&mut self, by: i32, shift: bool) {
        self.lay_out();
        let (Some(layout), Some(doc)) = (&self.layout, self.docs.get_mut(self.current)) else {
            return;
        };
        let look = self.look;
        let caret = doc.buffer.caret();
        let at = wrap::row_of(&layout.rows, caret) as i32;
        let to = at + by;
        if to < 0 {
            doc.buffer.place(0, shift);
        } else if to as usize >= layout.rows.len() && at as usize + 1 == layout.rows.len() {
            doc.buffer.place(doc.buffer.chars().len(), shift);
        } else {
            let to = (to as usize).min(layout.rows.len() - 1);
            let x = doc.goal.unwrap_or_else(|| {
                wrap::x_of(&layout.text, layout.rows[at as usize], caret, |ch| {
                    look.advance(ch)
                })
            });
            let place = wrap::at_x(&layout.text, layout.rows[to], x, |ch| look.advance(ch));
            doc.buffer.place(place, shift);
            doc.goal = Some(x);
        }
        self.show_caret();
    }

    // ---- looking for text ------------------------------------------------------

    fn toggle_search(&mut self) {
        if let Some(list) = &mut self.list {
            list.focused = false;
        }
        match &mut self.search {
            Some(_) => self.search = None,
            None => {
                // What is selected, on one line, is what is looked for.
                let query = self
                    .doc()
                    .and_then(|doc| doc.buffer.selected())
                    .filter(|text| !text.contains('\n') && text.len() <= 120)
                    .unwrap_or_default();
                self.search = Some(Search {
                    query: Field::with(&query),
                    hits: Vec::new(),
                });
                self.look_up();
            }
        }
        self.show_caret();
    }

    fn look_up(&mut self) {
        let Some(doc) = self.docs.get(self.current) else {
            return;
        };
        if let Some(search) = &mut self.search {
            search.hits = doc.buffer.find(search.query.chars());
        }
    }

    /// The place found next (`1`), before (`-1`), or at the caret on (`0`).
    fn step_search(&mut self, by: i32) {
        let (Some(search), Some(doc)) = (&self.search, self.docs.get_mut(self.current)) else {
            return;
        };
        let (from, to) = doc
            .buffer
            .selection()
            .unwrap_or((doc.buffer.caret(), doc.buffer.caret()));
        let next = match by {
            -1 => search
                .hits
                .iter()
                .rev()
                .find(|at| **at < from)
                .or(search.hits.last()),
            0 => search
                .hits
                .iter()
                .find(|at| **at >= from)
                .or(search.hits.first()),
            _ => search
                .hits
                .iter()
                .find(|at| **at >= to && (**at, **at + search.query.chars().len()) != (from, to))
                .or(search.hits.first()),
        };
        if let Some(at) = next.copied() {
            let len = search.query.chars().len();
            doc.buffer.select(at, at + len);
            doc.goal = None;
        }
        self.show_caret();
    }

    /// A key while the search field is open. False when it is the page's.
    fn search_key(&mut self, key: &Key, shift: bool) -> bool {
        let Some(search) = &mut self.search else {
            return false;
        };
        match key {
            Key::Escape => self.search = None,
            Key::Enter => self.step_search(if shift { -1 } else { 1 }),
            Key::Down => self.step_search(1),
            Key::Up => self.step_search(-1),
            Key::Backspace => {
                search.query.pop();
                self.look_up();
                self.step_search(0);
            }
            Key::KillStart => {
                search.query.clear();
                self.look_up();
            }
            Key::Char(_) | Key::Paste(_) => return false,
            // Every other key goes on in the text with what was found.
            _ => return false,
        }
        true
    }

    // ---- the list of documents -------------------------------------------------

    fn toggle_list(&mut self) {
        match &self.list {
            Some(list) if list.focused => self.list = None,
            Some(_) => {
                if let Some(list) = &mut self.list {
                    list.focused = true;
                }
            }
            None => {
                let selected = self
                    .doc()
                    .and_then(|doc| self.items.iter().position(|item| item.id == doc.id))
                    .unwrap_or(0);
                self.list = Some(List {
                    selected,
                    first: 0,
                    focused: true,
                    naming: None,
                });
                self.ask_for(Job::List);
                self.keep_choice();
            }
        }
        self.show_caret();
    }

    /// Keeps the chosen row inside the list and in view.
    fn keep_choice(&mut self) {
        let fitting = self
            .geometry()
            .sheet
            .map_or(1, |sheet| view::sheet_rows_fitting(sheet, &self.look));
        if let Some(list) = &mut self.list {
            list.selected = list.selected.min(self.items.len().saturating_sub(1));
            if list.selected < list.first {
                list.first = list.selected;
            }
            if list.selected >= list.first + fitting {
                list.first = list.selected + 1 - fitting;
            }
        }
    }

    fn chosen(&self) -> Option<&Item> {
        self.items.get(self.list.as_ref()?.selected)
    }

    fn list_key(&mut self, key: Key, now: u64) {
        if let Some(list) = &mut self.list
            && let Some((which, name)) = &mut list.naming
        {
            match key {
                Key::Char(ch) => name.push(ch, MAX_TITLE),
                Key::Paste(text) => text.chars().for_each(|ch| name.push(ch, MAX_TITLE)),
                Key::Backspace => name.pop(),
                Key::KillStart => name.clear(),
                Key::Escape => list.naming = None,
                Key::Enter => {
                    let which = which.clone();
                    let title = name.text();
                    list.naming = None;
                    self.rename(which, title, now);
                }
                _ => {}
            }
            return;
        }
        let Some(list) = &mut self.list else {
            return;
        };
        match key {
            Key::Up => list.selected = list.selected.saturating_sub(1),
            Key::Down => list.selected += 1,
            Key::Home => list.selected = 0,
            Key::End => list.selected = usize::MAX,
            Key::Escape => {
                self.list = None;
                self.show_caret();
                return;
            }
            Key::Tab => list.focused = false,
            Key::Enter | Key::Right => self.open_chosen(now),
            Key::Delete | Key::Backspace => self.delete_chosen(now),
            Key::Undo => {
                if let Some(id) = self.trashed {
                    self.ask_for(Job::Restore { doc: Which::Id(id) });
                }
            }
            Key::Char('n') | Key::Char('N') => self.new_doc(now),
            Key::Char('r') | Key::Char('R') => self.name_chosen(),
            _ => {}
        }
        self.keep_choice();
    }

    fn open_chosen(&mut self, now: u64) {
        let Some(item) = self.chosen().cloned() else {
            return;
        };
        match (item.trashed, item.id) {
            (true, _) => self.say(
                String::from("ゴミ箱の中です。開くには「元に戻す」を押してください"),
                now,
            ),
            (false, Some(id)) => {
                self.open_id(id, now);
                if let Some(list) = &mut self.list {
                    list.focused = false;
                }
            }
            (false, None) => {}
        }
    }

    fn delete_chosen(&mut self, now: u64) {
        let Some(item) = self.chosen().cloned() else {
            return;
        };
        let Some(id) = item.id else {
            return self.delete_unstored(now);
        };
        if item.trashed {
            self.ask = Some(Ask::Remove {
                id,
                title: item.title,
            });
            return;
        }
        // What was typed and not saved goes to the trash with it.
        let unsaved = self
            .docs
            .iter()
            .find(|doc| doc.id == Some(id) && doc.unsaved() && doc.buffer.revision() != doc.kept)
            .map(|doc| Job::Keep {
                doc: Which::Id(id),
                text: doc.buffer.text(),
                base: doc.version,
            });
        self.ask_for(Job::Trash { doc: Which::Id(id) });
        if let Some(job) = unsaved {
            self.ask_for(job);
        }
    }

    /// The shown note is not on the disk, and so has no way to the trash: an
    /// empty one goes, and one with text in it is not thrown away.
    fn delete_unstored(&mut self, now: u64) {
        let Some(doc) = self.doc().filter(|doc| doc.id.is_none()) else {
            return;
        };
        if doc.buffer.chars().is_empty() && doc.saving.is_none() && doc.keeping.is_none() {
            self.drop_doc(self.current, now);
            self.say(String::from("空のノートを消しました"), now);
        } else {
            self.say(
                String::from("保存前のノートです。保存すると削除できます（Ctrl+S）"),
                now,
            );
        }
    }

    fn name_chosen(&mut self) {
        let name = match self.chosen() {
            Some(item) if !item.trashed => (
                item.id
                    .map_or_else(|| Which::New(item.title.clone()), Which::Id),
                Field::with(&item.title),
            ),
            _ => return,
        };
        if let Some(list) = &mut self.list {
            list.focused = true;
            list.naming = Some(name);
        }
    }

    /// Names the shown document, in the list.
    fn name_shown(&mut self) {
        let Some((id, title)) = self.doc().map(|doc| (doc.id, doc.title.clone())) else {
            return;
        };
        if self.list.is_none() {
            self.toggle_list();
        }
        let at = self.items.iter().position(|item| item.id == id);
        if let (Some(list), Some(at)) = (&mut self.list, at) {
            list.focused = true;
            list.selected = at;
            list.naming = Some((
                id.map_or_else(|| Which::New(title.clone()), Which::Id),
                Field::with(&title),
            ));
        }
        self.keep_choice();
    }

    fn rename(&mut self, which: Which, title: String, now: u64) {
        let Some(title) = crate::storage::documents::index::title_of(&title).map(String::from)
        else {
            return self.say(String::from(Why::BadTitle.words()), now);
        };
        match which {
            Which::Id(id) => self.ask_for(Job::Rename {
                doc: Which::Id(id),
                title,
            }),
            Which::New(old) | Which::Titled(old) => {
                let Some(at) = self
                    .docs
                    .iter()
                    .position(|doc| doc.id.is_none() && doc.title == old)
                else {
                    return;
                };
                if self
                    .items
                    .iter()
                    .any(|item| item.id.is_some() && item.title == title)
                    || self.docs.iter().enumerate().any(|(i, doc)| {
                        i != at
                            && (doc.title == title || doc.pending_title.as_ref() == Some(&title))
                    })
                {
                    return self.say(String::from(Why::Exists.words()), now);
                }
                let doc = &mut self.docs[at];
                if doc.saving.is_some() || doc.keeping.is_some() {
                    doc.pending_title = Some(title);
                } else {
                    doc.title = title.clone();
                    for item in self
                        .items
                        .iter_mut()
                        .filter(|item| item.id.is_none() && item.title == old)
                    {
                        item.title = title.clone();
                    }
                }
            }
        }
        if let Some(list) = &mut self.list {
            list.focused = false;
        }
    }

    fn answer(&mut self, yes: bool, now: u64) {
        let Some(ask) = self.ask.take() else {
            return;
        };
        match (ask, yes) {
            (
                Ask::RunCpp {
                    scope,
                    source,
                    input,
                },
                true,
            ) => {
                if self.cpp_available
                    && self.text_scope().as_ref() == Some(&scope)
                    && self.cpp_source().as_ref() == Some(&source)
                    && input.as_ref().is_none_or(|saved| {
                        saved.buffer_id != scope.buffer_id
                            && self
                                .docs
                                .iter()
                                .find(|d| d.buffer_id == saved.buffer_id)
                                .and_then(CppInput::capture)
                                .as_ref()
                                == Some(saved)
                    })
                {
                    self.effects.push(Effect::RunCpp {
                        source,
                        input: input.map(|saved| saved.text),
                    });
                } else {
                    self.say(
                        "コードまたは入力が変わりました。もう一度確認してください".into(),
                        now,
                    );
                }
            }
            (Ask::RunCpp { .. }, false) => {}
            // The text is there already and stays unsaved.
            (Ask::Recovered { .. }, true) => {}
            (Ask::Recovered { id, version: 0 }, false) => {
                if let Some(at) = self.docs.iter().position(|doc| doc.id == Some(id)) {
                    let doc = &mut self.docs[at];
                    // Taken back with Ctrl+Z, and then unsaved again.
                    doc.buffer.select_all();
                    doc.buffer.delete();
                    doc.id = None;
                    doc.saved = doc.buffer.revision();
                    doc.kept = doc.saved;
                    doc.since_ms = None;
                }
                self.ask_for(Job::Forget { id });
            }
            (Ask::Recovered { id, .. } | Ask::Conflict { id }, false) => {
                // The saved text takes the place of what is shown, which
                // Ctrl+Z brings back.
                if let Some(doc) = self.docs.iter_mut().find(|doc| doc.id == Some(id)) {
                    doc.discard_revision = Some(doc.buffer.revision());
                }
                self.opening = Some(Which::Id(id));
                self.ask_for(Job::Read {
                    doc: Which::Id(id),
                    draft: false,
                });
            }
            (Ask::Conflict { id }, true) => {
                if let Some(at) = self.docs.iter().position(|doc| doc.id == Some(id)) {
                    self.save(at, true, now);
                }
            }
            (Ask::Remove { id, .. }, true) => {
                self.docs.retain(|doc| doc.id != Some(id));
                self.current = self.current.min(self.docs.len().saturating_sub(1));
                self.layout = None;
                self.ask_for(Job::Remove { id: Some(id) });
                if self.docs.is_empty() {
                    self.new_doc(now);
                }
            }
            (Ask::Remove { .. }, false) => {}
        }
        self.show_caret();
    }

    // ---- pointer ---------------------------------------------------------------

    /// What lies at a place of the client area.
    pub fn over_counts(&mut self, x: i32, y: i32) -> bool {
        matches!(
            self.hit(x, y),
            Hit::Counts | Hit::RunCpp | Hit::CppInput | Hit::NextTask | Hit::ToggleTask
        )
    }

    pub fn over_text(&mut self, x: i32, y: i32) -> bool {
        self.hit(x, y) == Hit::Page
    }

    fn hit(&mut self, x: i32, y: i32) -> Hit {
        let (g, look) = (self.geometry(), self.look);
        self.with_scene(|scene| view::hit(&g, &look, scene, x, y))
    }

    fn place(&mut self, x: i32, y: i32) -> usize {
        let (g, look) = (self.geometry(), self.look);
        // While something is composed the shown text has it inside.
        let (caret, composing) = (
            self.doc().map_or(0, |doc| doc.buffer.caret()),
            self.composing.preedit.len(),
        );
        let at = self.with_scene(|scene| view::place_at(&g, &look, scene, x, y));
        if at > caret {
            at.saturating_sub(composing).max(caret)
        } else {
            at
        }
    }

    pub fn press(&mut self, x: i32, y: i32, clicks: u8, shift: bool, now: u64) {
        self.moved_ms = now;
        match self.hit(x, y) {
            Hit::Page => {
                if let Some(list) = &mut self.list {
                    list.focused = false;
                    list.naming = None;
                }
                let at = self.place(x, y);
                let Some(doc) = self.docs.get_mut(self.current) else {
                    return;
                };
                let (from, to) = match clicks {
                    2 => doc.buffer.word_at(at),
                    3 => doc.buffer.line_at(at),
                    _ => (at, at),
                };
                if clicks > 1 {
                    doc.buffer.select(from, to);
                } else {
                    doc.buffer.place(at, shift);
                }
                doc.goal = None;
                self.drag = Some(Drag {
                    from,
                    to,
                    clicks,
                    scrolled_ms: now,
                });
            }
            Hit::Counts => self.count_text(now),
            Hit::RunCpp => {
                if clicks == 1 {
                    self.confirm_cpp(now);
                }
            }
            Hit::CppInput => {
                if clicks == 1 {
                    self.cycle_cpp_input(shift);
                }
            }
            hit @ (Hit::NextTask | Hit::ToggleTask) => {
                if clicks == 1 {
                    self.task(hit == Hit::ToggleTask, now);
                }
            }
            Hit::Toggle => {
                // The button shows and hides it, whoever has the keyboard.
                if self.list.is_some() {
                    self.list = None;
                } else {
                    self.toggle_list();
                    if let Some(list) = &mut self.list {
                        list.focused = false;
                    }
                }
            }
            Hit::New => self.new_doc(now),
            Hit::Row(at) => {
                if let Some(list) = &mut self.list {
                    list.selected = at;
                    list.naming = None;
                    list.focused = true;
                }
                self.open_chosen(now);
            }
            Hit::First => match self.chosen().map(|item| (item.trashed, item.id)) {
                Some((true, Some(id))) => self.ask_for(Job::Restore { doc: Which::Id(id) }),
                Some((false, _)) => self.name_chosen(),
                _ => {}
            },
            Hit::Second => self.delete_chosen(now),
            Hit::Yes => self.answer(true, now),
            Hit::No => self.answer(false, now),
            Hit::FindNext => self.step_search(1),
            Hit::FindClose => self.search = None,
            Hit::Nothing => {}
        }
    }

    /// The pointer moved with the button held.
    pub fn drag(&mut self, x: i32, y: i32, now: u64) {
        let Some(mut drag) = self.drag else {
            return;
        };
        let g = self.geometry();
        let beyond = if y < g.column.y {
            -1
        } else if y >= g.column.y + g.rows as i32 * g.leading {
            1
        } else {
            0
        };
        if beyond != 0 && now.saturating_sub(drag.scrolled_ms) >= DRAG_SCROLL_MS {
            drag.scrolled_ms = now;
            self.drag = Some(drag);
            self.scroll(beyond);
        }
        let at = self.place(x, y);
        let Some(doc) = self.docs.get_mut(self.current) else {
            return;
        };
        let (lo, hi) = match drag.clicks {
            2 => doc.buffer.word_at(at),
            3 => doc.buffer.line_at(at),
            _ => (at, at),
        };
        let want = if drag.clicks > 1 && lo >= drag.from {
            (drag.from, hi.max(drag.to))
        } else if drag.clicks > 1 {
            (drag.to, lo)
        } else {
            (drag.from, at)
        };
        if doc.buffer.selection().is_some() || want.0 != want.1 {
            let now_at = (want.0.min(want.1), want.0.max(want.1));
            if doc.buffer.selection() != Some(now_at) || doc.buffer.caret() != want.1 {
                doc.buffer.select(want.0, want.1);
                self.moved_ms = now;
            }
        }
    }

    pub fn release(&mut self) {
        self.drag = None;
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// The wheel at a place of the window: over the list it moves the list.
    pub fn wheel(&mut self, x: i32, y: i32, rows: i32) {
        let g = self.geometry();
        if let Some(sheet) = g.sheet
            && sheet.holds(x, y)
        {
            let fitting = view::sheet_rows_fitting(sheet, &self.look);
            let last = self.items.len().saturating_sub(fitting) as i32;
            if let Some(list) = &mut self.list {
                list.first = (list.first as i32 + rows).clamp(0, last.max(0)) as usize;
            }
            return;
        }
        self.scroll(rows);
    }

    fn scroll(&mut self, rows: i32) {
        self.lay_out();
        let fitting = self.geometry().rows as i32;
        if let (Some(layout), Some(doc)) = (&self.layout, self.docs.get_mut(self.current)) {
            let last = (layout.rows.len() as i32 - fitting).max(0);
            doc.first = (doc.first as i32 + rows).clamp(0, last) as usize;
        }
    }

    // ---- layout and drawing ------------------------------------------------------

    fn geometry(&self) -> Geometry {
        view::geometry(
            self.size.0,
            self.size.1,
            &self.look,
            self.list.is_some(),
            self.search.is_some(),
            self.ask.is_some(),
        )
    }

    /// Lays the shown text out, with what is being composed in it, when
    /// that changed since the last time.
    fn lay_out(&mut self) {
        let width = self.geometry().column.w;
        let Some(doc) = self.docs.get(self.current) else {
            self.layout = None;
            return;
        };
        let in_page = self.search.is_none() && !self.list.as_ref().is_some_and(|list| list.focused);
        let preedit: &[char] = if in_page {
            &self.composing.preedit
        } else {
            &[]
        };
        let key = (doc.buffer_id, doc.buffer.revision(), width, self.look);
        let compose_at = if preedit.is_empty() {
            0
        } else {
            doc.buffer.caret()
        };
        if let Some(layout) = &self.layout
            && (layout.key.0, layout.key.1, layout.key.2, layout.key.3) == key
            && layout.compose_at == compose_at
            && layout.key.4 == preedit
            && layout.text.len() == doc.buffer.chars().len() + preedit.len()
        {
            return;
        }
        let mut text = doc.buffer.chars().to_vec();
        let at = doc.buffer.caret();
        text.splice(at..at, preedit.iter().copied());
        // Asking the typeface for a width takes a lock and a search: once
        // per character used is enough.
        let look = self.look;
        let mut latin = [None; 128];
        let mut other = alloc::collections::BTreeMap::new();
        let advance = |ch: char| match latin.get_mut(ch as usize) {
            Some(known) => *known.get_or_insert_with(|| look.advance(ch)),
            None => *other.entry(ch).or_insert_with(|| look.advance(ch)),
        };
        let rows = match self.layout.take() {
            Some(mut old) if old.key.0 == key.0 && old.key.2 == width && old.key.3 == look => {
                wrap::rewrap(&old.text, &text, &mut old.rows, width * 64, advance);
                old.rows
            }
            _ => wrap::rows(&text, width * 64, advance),
        };
        self.layout = Some(Layout {
            key: (key.0, key.1, key.2, key.3, preedit.to_vec()),
            compose_at,
            text,
            rows,
        });
    }

    /// Scrolls so that the caret's row is in view.
    fn show_caret(&mut self) {
        self.lay_out();
        let fitting = self.geometry().rows;
        if let (Some(layout), Some(doc)) = (&self.layout, self.docs.get_mut(self.current)) {
            let caret = doc.buffer.caret() + self.composing.caret.min(layout.key.4.len());
            let row = wrap::row_of(&layout.rows, caret);
            if row < doc.first {
                doc.first = row;
            }
            if row >= doc.first + fitting {
                doc.first = row + 1 - fitting;
            }
            let last = layout.rows.len().saturating_sub(fitting);
            doc.first = doc.first.min(last);
        }
    }

    /// The size of the client area and the look changed. Returns whether
    /// they did.
    pub fn fit(&mut self, w: i32, h: i32, look: Look) -> bool {
        if (self.size, self.look) == ((w, h), look) {
            return false;
        }
        (self.size, self.look) = ((w, h), look);
        self.layout = None;
        self.drawn.forget();
        self.show_caret();
        self.keep_choice();
        true
    }

    /// The surface holds none of what was drawn.
    pub fn forget_drawn(&mut self) {
        self.drawn.forget();
    }

    /// Whether the caret is blinked in, and whether the window has the
    /// keyboard. Returns whether that changed.
    pub fn set_caret(&mut self, shown: bool, focused: bool) -> bool {
        let before = (self.caret_shown, self.focused);
        (self.caret_shown, self.focused) = (shown, focused);
        before != (shown, focused)
    }

    /// What the window shows now.
    pub fn with_scene<T>(&mut self, f: impl FnOnce(&Scene<'_>) -> T) -> T {
        if let Some((old, _)) = &self.counted
            && Some(old) != self.text_scope().as_ref()
        {
            self.clear_count();
        }
        self.lay_out();
        let empty = [Row {
            from: 0,
            to: 0,
            ends: true,
        }];
        let (text, rows): (&[char], &[Row]) = match &self.layout {
            Some(layout) => (&layout.text, &layout.rows),
            None => (&[], &empty),
        };
        let doc = self.docs.get(self.current);
        let list_focused = self.list.as_ref().is_some_and(|list| list.focused);
        let preedit = self.layout.as_ref().map_or(0, |layout| layout.key.4.len());
        let caret = doc.map_or(0, |doc| doc.buffer.caret());
        let (line, column) = doc.map_or((1, 1), |doc| doc.buffer.line_column());
        let items: Vec<SheetRow> = match &self.list {
            None => Vec::new(),
            Some(_) => self
                .items
                .iter()
                .map(|item| {
                    let held = self.docs.iter().find(|doc| {
                        doc.id == item.id && (doc.id.is_some() || doc.title == item.title)
                    });
                    let unsaved = match held {
                        Some(doc) => doc.unsaved(),
                        None => item.draft,
                    };
                    SheetRow {
                        title: item.title.clone(),
                        detail: if unsaved && !item.trashed && item.saved {
                            format!("未保存あり  {}", item.detail)
                        } else {
                            item.detail.clone()
                        },
                        unsaved: unsaved && !item.trashed,
                        trashed: item.trashed,
                        shown: doc.is_some_and(|doc| doc.id == item.id),
                    }
                })
                .collect(),
        };
        // A name or a search being typed shows what is being composed at
        // its end.
        let with_preedit = |field: &Field, here: bool| {
            let mut text = field.text();
            if here {
                text.extend(&self.composing.preedit);
            }
            text
        };
        let naming = self
            .list
            .as_ref()
            .and_then(|list| list.naming.as_ref())
            .map(|(_, field)| with_preedit(field, list_focused));
        let query = self
            .search
            .as_ref()
            .map(|search| with_preedit(&search.query, !list_focused));
        let hits: &[usize] = match &self.search {
            Some(search) if preedit == 0 => &search.hits,
            _ => &[],
        };
        let selection = doc.and_then(|doc| doc.buffer.selection());
        let find = query.as_ref().map(|query| view::Find {
            query,
            at: selection.and_then(|(from, _)| hits.iter().position(|at| *at == from)),
            count: hits.len(),
        });
        let cpp_input = match &self.ask {
            Some(Ask::RunCpp {
                input: Some(input), ..
            }) => Some(format!(
                "標準入力  {} B    {}",
                input.text.len(),
                input.title
            )),
            Some(Ask::RunCpp { input: None, .. }) => Some(format!(
                "入力なし    開いている別のメモから選べます（最大 {CPP_LIMIT} B）",
            )),
            _ => None,
        };
        let cpp_detail = match &self.ask {
            Some(Ask::RunCpp {
                input: Some(input), ..
            }) => Some(
                match self
                    .docs
                    .iter()
                    .enumerate()
                    .find(|(_, d)| d.buffer_id == input.buffer_id)
                {
                    Some((slot, d))
                        if !d.stale
                            && d.buffer.revision() == input.revision
                            && d.pending_title.as_ref().unwrap_or(&d.title) == &input.title =>
                    {
                        format!(
                            "#{}  {}",
                            slot + 1,
                            if d.unsaved() {
                                "入力は全文（未保存）"
                            } else {
                                "入力は全文（保存済み）"
                            }
                        )
                    }
                    _ => String::from("入力を再確認してください"),
                },
            ),
            _ => None,
        };
        let (banner, yes, no) = match &self.ask {
            None => (String::new(), String::new(), String::new()),
            Some(Ask::RunCpp { scope, source, .. }) => (
                format!(
                    "{}  {} B を C++20 で実行しますか？",
                    if scope.selection.is_some() {
                        "選択範囲"
                    } else {
                        "全文"
                    },
                    source.len()
                ),
                String::from("実行 (Enter)"),
                String::from("戻る (Esc)"),
            ),
            Some(Ask::Recovered { version: 0, .. }) => (
                String::from("未保存の文が残っています"),
                String::from("残す (Enter)"),
                String::from("捨てる (Esc)"),
            ),
            Some(Ask::Recovered { version, .. }) => (
                String::from("未保存の変更が残っています"),
                String::from("残す (Enter)"),
                format!("v{version} に戻す (Esc)"),
            ),
            Some(Ask::Conflict { .. }) => (
                String::from("このノートは別の所でも変更されました"),
                String::from("自分の文を保存 (Enter)"),
                String::from("別の版を開く (Esc)"),
            ),
            Some(Ask::Remove { title, .. }) => (
                format!("「{title}」を完全に消しますか？"),
                String::from("消す (Enter)"),
                String::from("やめる (Esc)"),
            ),
        };
        let scene = Scene {
            text,
            rows,
            first: doc.map_or(0, |doc| doc.first),
            caret: caret + self.composing.caret.min(preedit),
            caret_shown: self.caret_shown
                && self.focused
                && doc.is_some()
                && !list_focused
                && self.search.is_none(),
            selection: selection.filter(|_| preedit == 0),
            matches: hits,
            match_len: self
                .search
                .as_ref()
                .map_or(0, |search| search.query.chars().len()),
            compose: (preedit > 0).then(|| view::Compose {
                from: caret,
                to: caret + preedit,
                phrase: (
                    caret + self.composing.phrase.start.min(preedit),
                    caret + self.composing.phrase.end.min(preedit),
                ),
                candidates: &self.composing.candidates,
                selected: self.composing.selected,
                before: self.composing.first,
                total: self.composing.total,
            }),
            title: doc.map_or("", |doc| doc.title.as_str()),
            state: doc.map_or(State::Opening, Doc::state),
            line,
            column,
            chars: doc.map_or(0, |doc| doc.buffer.chars().len()),
            kana: self.kana,
            said: self.said.as_ref().map(|(text, _)| text.as_str()),
            cpp: self.cpp_available && self.command_target().is_some(),
            cpp_input: cpp_input.as_deref(),
            cpp_detail: cpp_detail.as_deref(),
            tasks: self
                .counted
                .as_ref()
                .and_then(|(_, pending)| {
                    let buffer = self.task_target()?;
                    Some(view::TaskActions {
                        pending: *pending,
                        done: buffer.task_done(),
                    })
                })
                .unwrap_or_default(),
            sheet: self.list.as_ref().map(|list| view::Sheet {
                rows: &items,
                selected: list.selected,
                first: list.first,
                focused: list.focused,
                naming: naming.as_deref(),
            }),
            find,
            banner: self.ask.as_ref().map(|_| view::Banner {
                text: &banner,
                yes: &yes,
                no: &no,
            }),
        };
        f(&scene)
    }

    /// Draws what changed since the last time into the client's pixels and
    /// returns the parts that did.
    pub fn draw(&mut self, buf: &mut [u32]) -> Vec<view::Rect> {
        let (g, look, (w, h)) = (self.geometry(), self.look, self.size);
        let mut drawn = core::mem::take(&mut self.drawn);
        let changed = self.with_scene(|scene| view::draw(buf, w, h, &look, &g, scene, &mut drawn));
        self.drawn = drawn;
        changed
    }
}

/// "840 B", "12 KB".
fn size_words(bytes: u32) -> String {
    if bytes < 1000 {
        format!("{bytes} B")
    } else {
        format!("{}.{} KB", bytes / 1000, bytes % 1000 / 100)
    }
}

/// Who the store answers for what this window asks.
pub const ASKER: Asker = Asker::Memo;
