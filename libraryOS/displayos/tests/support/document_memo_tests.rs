//! Host tests of the Memo window: its text, its rows, what keys and presses
//! do, and its pixels, with the production typefaces on a plain buffer. They
//! are not a guest scanout or input witness. Included by
//! `dawn_zero_contract_tests`, which provides `crate::ui::text`.

#[path = "../../src/ui/memo/buffer.rs"]
pub mod buffer;
#[path = "../../src/ui/memo/counts.rs"]
pub mod counts;
#[path = "../../src/ui/memo/editor.rs"]
pub mod editor;
#[path = "../../src/storage/documents/engine.rs"]
pub mod engine;
#[path = "../../src/storage/documents/index.rs"]
pub mod index;
#[path = "memo_view_tests.rs"]
pub mod view;
#[path = "../../src/ui/memo/wrap.rs"]
pub mod wrap;

use buffer::Buffer;
use editor::{ASKER, Composing, Editor, Effect, Key};
use engine::{Answer, Job, News, Store, Which, Why};
use index::{Index, MAX_TEXT};
use std::collections::BTreeMap;
use view::Look;
use wrap::Row;

use crate::ui::text::vector::VectorFace;

const DARK: Look = Look {
    paper: [0x0C, 0x0C, 0x0F],
    side: [0x0B, 0x0B, 0x0E],
    ink: [0xED, 0xED, 0xEF],
    soft: [0xA1, 0xA1, 0xAC],
    faint: [0x7A, 0x7A, 0x86],
    line: [0xFF, 0xFF, 0xFF],
    line_alpha: 19,
    accent: [0xF5, 0xB4, 0x54],
    caret: [0xF5, 0xB4, 0x54],
    ok: [0x5B, 0xD6, 0xA0],
    attention: [0xF5, 0xB4, 0x54],
    face: VectorFace::Cantarell,
    scale: 100,
};
const LIGHT: Look = Look {
    paper: [0xFB, 0xFA, 0xF7],
    side: [0xF4, 0xF2, 0xED],
    ink: [0x1B, 0x1B, 0x22],
    soft: [0x4E, 0x4E, 0x5A],
    faint: [0x74, 0x74, 0x82],
    line: [0x1A, 0x1A, 0x22],
    line_alpha: 30,
    accent: [0x2F, 0x5F, 0xD0],
    caret: [0x2F, 0x5F, 0xD0],
    ok: [0x1F, 0x9D, 0x6B],
    attention: [0xB8, 0x6A, 0x00],
    ..DARK
};

const JAPANESE: &str =
    "日本語の文章は、どこでも改行できる。ただし「句読点」や閉じ括弧は行の先頭に置かない。";

// ---- text --------------------------------------------------------------------

fn buffer(text: &str) -> Buffer {
    Buffer::new(text, MAX_TEXT)
}

#[test]
fn typed_words_are_taken_back_one_at_a_time_and_come_back() {
    let mut b = buffer("");
    for ch in "one two".chars() {
        assert!(b.insert(&ch.to_string()));
    }
    assert!(b.insert("\n"));
    assert!(b.insert("日本語"));
    let after = ["one two\n", "one two", "one ", ""];
    for text in after {
        assert!(b.undo());
        assert_eq!(b.text(), text);
    }
    assert!(!b.undo());
    for text in ["one ", "one two", "one two\n", "one two\n日本語"] {
        assert!(b.redo());
        assert_eq!(b.text(), text);
    }
    assert!(!b.redo());
    // A change in between leaves nothing to do again.
    b.undo();
    b.insert("x");
    assert!(!b.redo());
    assert_eq!(b.text(), "one two\nx");
    assert_eq!(b.bytes(), b.text().len());
}

#[test]
fn a_selection_is_replaced_removed_and_brought_back() {
    let mut b = buffer("one two three");
    b.select(4, 7);
    assert_eq!(b.selected().as_deref(), Some("two"));
    b.insert("2");
    assert_eq!((b.text().as_str(), b.caret()), ("one 2 three", 5));
    b.undo();
    assert_eq!(
        (b.text().as_str(), b.selection()),
        ("one two three", Some((4, 7)))
    );
    b.delete();
    assert_eq!(b.text(), "one  three");
    b.undo();
    b.left(false);
    assert_eq!((b.caret(), b.selection()), (4, None));
    b.right(true);
    b.right(true);
    assert_eq!(b.selected().as_deref(), Some("tw"));
    b.backspace();
    assert_eq!(b.text(), "one o three");
    b.select_all();
    b.insert("");
    assert_eq!(b.text(), "");
    b.undo();
    assert_eq!(b.text(), "one o three");
}

#[test]
fn words_are_latin_words_and_runs_of_one_japanese_script() {
    let b = buffer("ab_1 cd, 日本語のテスト\nnext");
    let mut at = 0;
    let mut stops = Vec::new();
    while at < b.chars().len() {
        at = b.word_right(at);
        stops.push(at);
    }
    assert_eq!(stops, [5, 7, 9, 12, 13, 16, 17, 21]);
    let mut back = Vec::new();
    while at > 0 {
        at = b.word_left(at);
        back.push(at);
    }
    assert_eq!(back, [17, 16, 13, 12, 9, 7, 5, 0]);
    assert_eq!(b.word_at(10), (9, 12));
    assert_eq!(b.line_at(18), (17, 21));
    assert_eq!(b.line_at(16), (0, 16));
}

#[test]
fn a_text_never_outgrows_what_the_disk_keeps() {
    let mut b = Buffer::new("日本", 8);
    assert!(!b.insert("語"));
    assert_eq!((b.text().as_str(), b.bytes()), ("日本", 6));
    assert!(b.insert("ab"));
    assert!(!b.insert("c"));
    // Text that is too long already may still get shorter.
    let mut b = Buffer::new("0123456789", 8);
    b.place(10, false);
    b.backspace();
    assert_eq!(b.bytes(), 9);
}

#[test]
fn text_is_found_case_aside_and_in_japanese() {
    let b = buffer("Memo memo メモ MEMO");
    let find = |q: &str| b.find(&q.chars().collect::<Vec<_>>());
    assert_eq!(find("memo"), [0, 5, 13]);
    assert_eq!(find("メモ"), [10]);
    assert!(find("").is_empty() && find("none").is_empty());
}

// ---- rows --------------------------------------------------------------------

fn wrapped(text: &str, width: i32) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let advance = |ch: char| if ch.is_ascii() { 1 } else { 2 };
    let rows = wrap::rows(&chars, width, advance);
    // The rows hold every character once, in order, but for line breaks.
    let mut at = 0;
    for row in &rows {
        assert_eq!(row.from, at);
        assert!(row.to >= row.from);
        at = row.to + usize::from(row.ends && row.to < chars.len());
        assert!(!row.ends || row.to == chars.len() || chars[row.to] == '\n');
    }
    assert_eq!(at, chars.len());
    rows.iter()
        .map(|row| chars[row.from..row.to].iter().collect())
        .collect()
}

#[test]
fn rows_keep_words_whole_and_japanese_marks_where_they_belong() {
    assert_eq!(wrapped("", 10), [""]);
    assert_eq!(wrapped("a\n\nb\n", 10), ["a", "", "b", ""]);
    assert_eq!(wrapped("one two three", 8), ["one two ", "three"]);
    assert_eq!(wrapped("abcdefghij", 4), ["abcd", "efgh", "ij"]);
    assert_eq!(wrapped("見て、東京。", 6), ["見て、", "東京。"]);
    // A full stop does not start a row: the character before it goes along.
    assert_eq!(wrapped("東京都。次", 6), ["東京", "都。次"]);
    // An opening bracket does not end one.
    assert_eq!(wrapped("東京「都」", 6), ["東京", "「都」"]);
    for width in 1..40 {
        wrapped(JAPANESE, width);
        wrapped(
            "mixed 日本語 and English, あいう; (brackets) 「かぎ」",
            width,
        );
        wrapped("))))))))、、、、、、", width);
    }
}

#[test]
fn a_place_in_a_row_is_found_from_its_width_and_back() {
    let text: Vec<char> = "ab日本\ncd".chars().collect();
    let advance = |ch: char| if ch.is_ascii() { 10 } else { 20 };
    let rows = wrap::rows(&text, 1000, advance);
    let first = rows[0];
    assert_eq!(
        first,
        Row {
            from: 0,
            to: 4,
            ends: true
        }
    );
    for (x, at) in [(-5, 0), (4, 0), (6, 1), (29, 2), (31, 3), (59, 4), (900, 4)] {
        assert_eq!(wrap::at_x(&text, first, x, advance), at, "{x}");
    }
    assert_eq!(wrap::x_of(&text, first, 3, advance), 40);
    assert_eq!((wrap::row_of(&rows, 4), wrap::row_of(&rows, 5)), (0, 1));
    // The place where a full row ends is the start of the next one.
    let rows = wrap::rows(&text[..4], 40, advance);
    assert_eq!(rows.len(), 2);
    assert_eq!(wrap::at_x(&text, rows[0], 900, advance), 2);
}

// ---- the window ----------------------------------------------------------------

/// The window with the store and a disk behind it.
struct Desk {
    editor: Editor,
    store: Store,
    disk: BTreeMap<String, Vec<u8>>,
    /// What a save is answered with, when not with a save.
    trouble: Option<Answer>,
    copied: String,
    runs: Vec<String>,
    inputs: Vec<Option<String>>,
    now: u64,
    pixels: Vec<u32>,
    size: (i32, i32),
}

impl Desk {
    fn new(disk: BTreeMap<String, Vec<u8>>) -> Self {
        let mut desk = Self {
            editor: Editor::new(DARK),
            store: Store::new(),
            disk,
            trouble: None,
            copied: String::new(),
            runs: Vec::new(),
            inputs: Vec::new(),
            now: 1_000,
            pixels: Vec::new(),
            size: (1100, 560),
        };
        desk.pixels = vec![0; (desk.size.0 * desk.size.1) as usize];
        desk.editor.fit(desk.size.0, desk.size.1, DARK);
        desk
    }

    /// Opens the window as it opens without a name.
    fn opened(disk: BTreeMap<String, Vec<u8>>) -> Self {
        let mut desk = Self::new(disk);
        desk.editor.open(None, desk.now);
        desk.settle();
        desk
    }

    /// Does what the window asked for until nothing is left.
    fn settle(&mut self) {
        loop {
            let effects = self.editor.take_effects();
            let mut busy = !effects.is_empty();
            for effect in effects {
                match effect {
                    Effect::Copy(text) => self.copied = text,
                    Effect::RunCpp { source, input } => {
                        self.runs.push(source);
                        self.inputs.push(input);
                    }
                    Effect::Ask(job) => self.store.request(ASKER, job).unwrap(),
                }
            }
            while let Some(request) = self.store.next() {
                busy = true;
                self.store.accepted();
                let answer = match (&request.content, &self.trouble) {
                    (Some(_), Some(trouble)) => trouble.clone(),
                    (Some(content), None) => {
                        self.disk.insert(request.file.clone(), content.clone());
                        Answer::Saved
                    }
                    (None, _) => match self.disk.get(&request.file) {
                        Some(content) => Answer::Loaded(content.clone()),
                        None => Answer::NotFound,
                    },
                };
                self.store.answered(answer);
            }
            while let Some(news) = self.store.take_news() {
                busy = true;
                if let Some(index) = self.store.index() {
                    self.editor.list(index);
                }
                self.editor.told(news, self.now);
            }
            if !busy {
                return;
            }
        }
    }

    fn key(&mut self, key: Key) -> &mut Self {
        self.now += 10;
        self.editor.key(key, false, self.now);
        self.settle();
        self
    }

    fn shift(&mut self, key: Key) -> &mut Self {
        self.now += 10;
        self.editor.key(key, true, self.now);
        self.settle();
        self
    }

    fn typed(&mut self, text: &str) -> &mut Self {
        for ch in text.chars() {
            let key = match ch {
                '\n' => Key::Enter,
                ch => Key::Char(ch),
            };
            self.key(key);
        }
        self
    }

    fn pass(&mut self, ms: u64) -> &mut Self {
        self.now += ms;
        self.editor.tick(self.now);
        self.settle();
        self
    }

    fn press(&mut self, x: i32, y: i32, clicks: u8) -> &mut Self {
        self.now += 10;
        self.editor.press(x, y, clicks, false, self.now);
        self.settle();
        self
    }

    fn draw(&mut self) -> Vec<view::Rect> {
        self.editor.draw(&mut self.pixels)
    }

    /// The text of the shown document, through the clipboard.
    fn text(&mut self) -> String {
        self.copied.clear();
        self.key(Key::SelectAll).key(Key::Copy).key(Key::Escape);
        self.copied.clone()
    }

    /// What a fresh start finds on the disk.
    fn kept(&self, title: &str, draft: bool) -> Option<(u32, String)> {
        let mut store = Store::new();
        let doc = Which::Titled(title.into());
        store.request(ASKER, Job::Read { doc, draft }).unwrap();
        while let Some(request) = store.next() {
            store.accepted();
            store.answered(match self.disk.get(&request.file) {
                Some(content) => Answer::Loaded(content.clone()),
                None => Answer::NotFound,
            });
        }
        match store.take_news() {
            Some(News::Text { version, text, .. }) => Some((version, text)),
            _ => None,
        }
    }

    fn index(&self) -> Index {
        Index::parse(&self.disk["note.index"]).unwrap()
    }
}

#[test]
fn a_note_written_and_saved_is_there_after_a_restart_and_can_go_on() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("first line\nsecond line").key(Key::Save);
    assert_eq!(
        desk.kept("Memo", false),
        Some((1, "first line\nsecond line".into()))
    );
    // Saving again without a change makes no version.
    desk.key(Key::Save);
    let mut desk = Desk::opened(desk.disk);
    assert_eq!(desk.text(), "first line\nsecond line");
    desk.key(Key::End)
        .key(Key::PageDown)
        .key(Key::End)
        .typed(" more")
        .key(Key::Save);
    assert_eq!(
        desk.kept("Memo", false),
        Some((2, "first line\nsecond line more".into()))
    );
}

#[test]
fn text_not_saved_is_kept_after_a_pause_and_offered_after_a_restart() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("saved").key(Key::Save).typed(" and not");
    assert_eq!(desk.editor.observable_draft(), None);
    desk.pass(1_000);
    assert!(desk.index().titled("Memo").unwrap().draft.is_none());
    desk.pass(3_000);
    assert_eq!(desk.kept("Memo", false), Some((1, "saved".into())));
    assert_eq!(desk.kept("Memo", true), Some((1, "saved and not".into())));
    let (_, revision) = desk.editor.observable_draft().expect("confirmed autosave");
    assert_eq!(revision, desk.editor.active_position().0);
    let disk = desk.disk.clone();
    // The machine stops here. Esc goes back to what was saved, and Ctrl+Z
    // brings the other text back even then.
    let mut desk = Desk::opened(disk.clone());
    desk.key(Key::Escape);
    assert_eq!(desk.text(), "saved");
    assert!(desk.index().titled("Memo").unwrap().draft.is_none());
    desk.key(Key::Undo);
    assert_eq!(desk.text(), "saved and not");
    // Enter keeps it, unsaved, and a save makes it the next version.
    let mut desk = Desk::opened(disk.clone());
    desk.key(Key::Enter);
    assert_eq!(desk.text(), "saved and not");
    desk.key(Key::Save);
    assert_eq!(desk.kept("Memo", false), Some((2, "saved and not".into())));
    assert!(desk.index().titled("Memo").unwrap().draft.is_none());
    // Typing on is an answer too, and loses nothing.
    let mut desk = Desk::opened(disk);
    desk.key(Key::End).typed("!");
    assert_eq!(desk.text(), "saved and not!");
}

#[test]
fn autosave_waits_for_quiet_but_keeps_the_original_hard_limit() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("draft").pass(2_999);
    assert_eq!(desk.kept("Memo", true), None);
    desk.pass(1);
    assert_eq!(desk.kept("Memo", true), Some((0, "draft".into())));

    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("a");
    for _ in 0..9 {
        desk.pass(1_990).typed("a");
    }
    desk.pass(1_999);
    assert_eq!(desk.kept("Memo", true), None);
    desk.pass(1);
    assert_eq!(desk.kept("Memo", true), Some((0, "aaaaaaaaaa".into())));
}

#[test]
fn a_timer_tick_does_not_delay_an_explicit_save() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("a");
    desk.pass(3_300);
    assert_eq!(desk.kept("Memo", true), Some((0, "a".into())));
    desk.typed("b");
    desk.pass(500).key(Key::Save);
    assert_eq!(desk.kept("Memo", false), Some((1, "ab".into())));
}

#[test]
fn typing_without_a_pause_is_kept_every_so_often_and_a_new_note_is_kept_unsaved() {
    let mut desk = Desk::opened(BTreeMap::new());
    for _ in 0..12 {
        desk.typed("word ").pass(2_000);
    }
    let (version, text) = desk.kept("Memo", true).unwrap();
    assert_eq!(version, 0);
    assert!(text.starts_with("word word ") && text.len() >= 50);
    // It is listed as what it is, and let go of on request.
    let mut desk = Desk::opened(desk.disk);
    desk.key(Key::Escape);
    assert!(desk.index().titled("Memo").is_none());
}

#[test]
fn closing_or_leaving_keeps_what_is_unsaved_at_once() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("half a thought");
    desk.editor.keep_unsaved(true, desk.now);
    desk.settle();
    assert_eq!(desk.kept("Memo", true), Some((0, "half a thought".into())));
    // Nothing changed since: it is not written again.
    desk.editor.keep_unsaved(true, desk.now);
    assert!(desk.editor.take_effects().is_empty());
}

#[test]
fn a_save_that_does_not_work_out_is_never_shown_as_saved() {
    for (answer, why) in [
        (Answer::Full, Why::Full),
        (Answer::NoDisk, Why::NoDisk),
        (Answer::NotConfirmed, Why::NotConfirmed),
    ] {
        let mut desk = Desk::opened(BTreeMap::new());
        desk.typed("text").key(Key::Save);
        desk.trouble = Some(answer);
        desk.typed(" more").key(Key::Save);
        let state = desk.editor.with_scene(|scene| scene.state);
        assert_eq!(state, view::State::NotSaved(why.words()));
        // Once it works, the same text can be saved.
        desk.trouble = None;
        desk.key(Key::Save);
        assert_eq!(
            desk.editor.with_scene(|scene| scene.state),
            view::State::Saved(2)
        );
        assert_eq!(desk.kept("Memo", false), Some((2, "text more".into())));
    }
}

#[test]
fn the_last_saved_version_remains_readable_while_new_text_can_still_be_kept() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("last").key(Key::Save);
    let mut index = desk.index();
    index.entries[0].version = u32::MAX;
    index.generation = u32::MAX;
    desk.disk
        .insert(index::INDEX_FILE.into(), index.encode().unwrap());

    let mut desk = Desk::opened(desk.disk);
    desk.key(Key::End).typed(" draft").key(Key::Save);
    assert_eq!(
        desk.editor.with_scene(|scene| scene.state),
        view::State::NotSaved(Why::VersionLimit.words())
    );
    assert_eq!(desk.index(), index);
    desk.pass(4_000);
    assert_eq!(desk.index().generation, 0);
    assert_eq!(desk.kept("Memo", false), Some((u32::MAX, "last".into())));
    assert_eq!(
        desk.kept("Memo", true),
        Some((u32::MAX, "last draft".into()))
    );

    let mut later = Desk::opened(desk.disk);
    later.key(Key::Enter);
    assert_eq!(later.text(), "last draft");
    later.key(Key::Save);
    assert_eq!(later.kept("Memo", false), Some((u32::MAX, "last".into())));
    assert_eq!(
        later.kept("Memo", true),
        Some((u32::MAX, "last draft".into()))
    );
}

#[test]
fn a_note_changed_elsewhere_is_not_written_over_unasked() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("mine").key(Key::Save).typed("!");
    let add = Job::Add {
        title: "Memo".into(),
        line: "theirs".into(),
    };
    desk.store.request(engine::Asker::Memo, add).unwrap();
    desk.settle();
    desk.key(Key::Save);
    assert_eq!(desk.kept("Memo", false), Some((2, "mine\ntheirs\n".into())));
    let other = desk.disk.clone();
    // Enter saves this text over it, Esc shows the other.
    desk.key(Key::Enter);
    assert_eq!(desk.kept("Memo", false), Some((3, "mine!".into())));
    desk.disk = other;
    desk.store = Store::new();
    desk.typed("?").key(Key::Save).key(Key::Escape);
    assert_eq!(desk.text(), "mine\ntheirs\n");
}

#[test]
fn what_a_command_changes_shows_in_the_window_and_costs_nothing_typed_there() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("one\n").key(Key::Save);
    let command = |desk: &mut Desk, job: Job| {
        desk.store.request(engine::Asker::Terminal(0), job).unwrap();
        while let Some(request) = desk.store.next() {
            desk.store.accepted();
            let answer = match &request.content {
                Some(content) => {
                    desk.disk.insert(request.file.clone(), content.clone());
                    Answer::Saved
                }
                None => Answer::Loaded(desk.disk[&request.file].clone()),
            };
            desk.store.answered(answer);
        }
        while desk.store.take_news().is_some() {}
        desk.editor.follow(desk.store.index().unwrap(), desk.now);
        desk.settle();
    };
    let add = |line: &str| Job::Add {
        title: "Memo".into(),
        line: line.into(),
    };
    command(&mut desk, add("two"));
    assert_eq!(desk.text(), "one\ntwo\n");
    // With something typed and not saved, that stays.
    desk.typed("!");
    command(&mut desk, add("three"));
    assert!(desk.text().contains('!'));
    // So it does when the note goes to the trash; saved, it is a new one.
    let trash = || Job::Trash {
        doc: Which::Titled("Memo".into()),
    };
    command(&mut desk, trash());
    let text = desk.text();
    desk.key(Key::Save);
    assert_eq!(desk.kept("Memo", false), Some((1, text)));
    // Without, the window goes on to another note.
    command(&mut desk, trash());
    assert_eq!(desk.text(), "");
}

#[test]
fn notes_are_made_named_deleted_and_brought_back_from_the_list() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("one").key(Key::Save);
    desk.key(Key::New).typed("two").key(Key::Save);
    let titles = |desk: &Desk| -> Vec<String> {
        desk.index()
            .live()
            .map(|entry| entry.title.clone())
            .collect()
    };
    assert_eq!(titles(&desk), ["Memo 2", "Memo"]);
    // Ctrl+R names the shown note, Japanese names included.
    desk.key(Key::Rename)
        .key(Key::KillStart)
        .typed("買い物")
        .key(Key::Enter);
    assert_eq!(titles(&desk), ["買い物", "Memo"]);
    // Ctrl+O lists them; Enter opens the chosen one.
    desk.key(Key::List).key(Key::Down).key(Key::Enter);
    assert_eq!(desk.text(), "one");
    desk.key(Key::List).key(Key::Delete);
    assert_eq!(titles(&desk), ["買い物"]);
    desk.key(Key::Escape);
    assert_eq!(desk.text(), "two");
    // Ctrl+Z in the list brings it back, and shows it.
    desk.key(Key::List).key(Key::Undo);
    assert_eq!(titles(&desk), ["Memo", "買い物"]);
    // For good only from the trash, and only when it is confirmed.
    desk.key(Key::Home).key(Key::Delete);
    desk.key(Key::End).key(Key::Delete).key(Key::Escape);
    assert_eq!(desk.index().trash().count(), 1);
    desk.key(Key::Delete).key(Key::Enter);
    assert_eq!(desk.index().trash().count(), 0);
    assert_eq!(titles(&desk), ["買い物"]);
    // A note that was never saved is named before it is on the disk.
    desk.key(Key::New)
        .key(Key::Rename)
        .key(Key::KillStart)
        .typed("plan")
        .key(Key::Enter);
    desk.typed("x").key(Key::Save);
    assert_eq!(titles(&desk), ["plan", "買い物"]);
}

/// The marked row of the list, whether its note is the shown one, and the
/// names of all rows.
fn marked(desk: &mut Desk) -> (String, bool, Vec<String>) {
    desk.editor.with_scene(|scene| {
        let sheet = scene.sheet.as_ref().unwrap();
        let row = &sheet.rows[sheet.selected];
        let names = sheet.rows.iter().map(|row| row.title.clone()).collect();
        (row.title.clone(), row.shown, names)
    })
}

/// The buttons under the list act on the marked row. So beside the text the
/// mark follows the note that is shown, a new one too, before the disk has it
/// and after.
#[test]
fn the_list_beside_the_text_marks_the_note_that_is_shown() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("one").key(Key::Save);
    // The list stays open while the keyboard is in the text.
    desk.key(Key::List).key(Key::Tab);
    assert_eq!(
        marked(&mut desk),
        ("Memo".into(), true, vec!["Memo".into()])
    );
    desk.key(Key::New);
    let both = || vec![String::from("Memo 2"), String::from("Memo")];
    assert_eq!(marked(&mut desk), ("Memo 2".into(), true, both()));
    desk.typed("two");
    assert_eq!(marked(&mut desk), ("Memo 2".into(), true, both()));
    desk.editor.keep_unsaved(true, desk.now);
    desk.settle();
    assert_eq!(marked(&mut desk), ("Memo 2".into(), true, both()));
    // With the keyboard on the list too: `n` makes a note there.
    desk.key(Key::List).key(Key::End).key(Key::Char('n'));
    let (title, shown, names) = marked(&mut desk);
    assert_eq!((title.as_str(), shown, names.len()), ("Memo 3", true, 3));
}

/// Presses "削除" under the list.
fn press_delete(desk: &mut Desk) {
    let (w, h) = desk.size;
    let at = desk.editor.with_scene(|scene| {
        let g = view::geometry(w, h, &DARK, true, false, scene.banner.is_some());
        let sheet = g.sheet.unwrap();
        (0..h)
            .flat_map(|y| (sheet.x..sheet.x + sheet.w).map(move |x| (x, y)))
            .find(|(x, y)| view::hit(&g, &DARK, scene, *x, *y) == view::Hit::Second)
            .unwrap()
    });
    desk.press(at.0 + 2, at.1 + 2, 1);
}

/// "削除" right after "新規" is about the new note, not about the one that was
/// shown before it.
#[test]
fn deleting_a_note_that_is_not_on_the_disk_leaves_the_others_alone() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("one").key(Key::Save);
    desk.key(Key::List).key(Key::Tab).key(Key::New);
    // Text that is nowhere else is not thrown away.
    desk.typed("two");
    press_delete(&mut desk);
    assert_eq!(desk.index().live().count(), 1);
    assert_eq!(desk.index().trash().count(), 0);
    assert_eq!(desk.text(), "two");
    desk.key(Key::Undo).key(Key::Undo).key(Key::Undo);
    assert_eq!(desk.text(), "");
    // An empty note goes, and the one before it is shown again.
    press_delete(&mut desk);
    assert_eq!(
        marked(&mut desk),
        ("Memo".into(), true, vec!["Memo".into()])
    );
    assert_eq!(desk.text(), "one");
    assert_eq!(desk.index().trash().count(), 0);
}

/// A note that comes back from the trash is shown, so it is the marked one:
/// "削除" right after "Ctrl+Z" is about it, and not about its neighbour.
#[test]
fn a_note_that_comes_back_from_the_trash_is_marked() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("one").key(Key::Save);
    desk.key(Key::New).typed("two").key(Key::Save);
    desk.key(Key::List).key(Key::Tab);
    press_delete(&mut desk);
    assert_eq!(desk.index().trash().count(), 1);
    desk.key(Key::Undo);
    assert_eq!(desk.index().trash().count(), 0);
    let (title, shown, _) = marked(&mut desk);
    assert_eq!((title.as_str(), shown), ("Memo 2", true));
    press_delete(&mut desk);
    let live: Vec<String> = desk.index().live().map(|e| e.title.clone()).collect();
    assert_eq!(live, ["Memo"]);
    assert_eq!(desk.key(Key::Escape).text(), "one");
}

/// Text that was brought back from the trash asks whether it stays. The
/// question goes when its note does: answering it later took a note out of
/// the trash for good.
#[test]
fn a_question_goes_away_with_its_note() {
    let asked = |desk: &mut Desk| {
        desk.editor
            .with_scene(|scene| scene.banner.as_ref().map(|banner| banner.text.to_string()))
    };
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("one").key(Key::Save);
    desk.key(Key::New).typed("two");
    desk.editor.keep_unsaved(true, desk.now);
    desk.settle();
    desk.key(Key::List).key(Key::Home).key(Key::Delete);
    assert_eq!(desk.index().trash().count(), 1);
    desk.key(Key::Undo);
    assert_eq!(
        asked(&mut desk).as_deref(),
        Some("未保存の文が残っています")
    );
    // Back into the trash with it, by the button this time.
    press_delete(&mut desk);
    assert_eq!(desk.index().trash().count(), 1);
    assert_eq!(asked(&mut desk), None);
    // Escape closes the list now, and does not answer anything.
    desk.key(Key::Escape);
    assert_eq!(desk.text(), "one");
    assert_eq!(desk.index().trash().count(), 1);
    // Brought back once more, it stays; then the list closes.
    desk.key(Key::List).key(Key::Undo);
    desk.key(Key::Enter).key(Key::Escape);
    assert_eq!(desk.text(), "two");

    // The same when another note is shown instead: the text stays unsaved.
    let mut desk = Desk::opened(desk.disk);
    assert_eq!(
        asked(&mut desk).as_deref(),
        Some("未保存の文が残っています")
    );
    desk.editor.open(Some("Memo"), desk.now);
    desk.settle();
    assert_eq!(asked(&mut desk), None);
    assert_eq!(desk.text(), "one");
    assert_eq!(desk.kept("Memo 2", true).unwrap().1, "two");
}

/// A save that ran into another version asks about its own note only, and
/// asks when that one is in view.
#[test]
fn a_save_that_met_another_version_asks_beside_its_own_note() {
    let asked = |desk: &mut Desk| {
        desk.editor
            .with_scene(|scene| scene.banner.as_ref().map(|banner| banner.text.to_string()))
    };
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("one").key(Key::Save);
    desk.key(Key::New).typed("two").key(Key::Save);
    desk.typed("!");
    // The answer to the save comes after the other note was picked.
    desk.editor.key(Key::Save, false, desk.now);
    let job = desk
        .editor
        .take_effects()
        .into_iter()
        .find_map(|effect| match effect {
            Effect::Ask(job @ Job::Write { .. }) => Some(job),
            _ => None,
        })
        .unwrap();
    desk.editor.open(Some("Memo"), desk.now);
    desk.settle();
    let news = News::Failed {
        asker: ASKER,
        job,
        why: Why::Changed,
    };
    desk.editor.told(news, desk.now);
    desk.settle();
    assert_eq!(asked(&mut desk), None);
    assert_eq!(desk.text(), "one");
    desk.editor.open(Some("Memo 2"), desk.now);
    desk.settle();
    assert_eq!(
        asked(&mut desk).as_deref(),
        Some("このノートは別の所でも変更されました")
    );
    desk.key(Key::Enter);
    assert_eq!(asked(&mut desk), None);
    assert_eq!(desk.kept("Memo 2", false).unwrap().1, "two!");
}

/// What of the window's own words is not Japanese: words of Latin letters
/// that are no key, no name of a thing and no part of `own`.
fn foreign_words(text: &str, own: &[&str]) -> Vec<String> {
    let mut text = text.to_string();
    for name in own {
        text = text.replace(name, " ");
    }
    text.split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|word| word.chars().any(|ch| ch.is_ascii_alphabetic()))
        .filter(|word| !["Enter", "Esc", "Ctrl", "Z", "C", "Tab", "KB", "B"].contains(word))
        // A version: "v2".
        .filter(|word| {
            word.strip_prefix('v')
                .is_none_or(|n| n.parse::<u32>().is_err())
        })
        .map(String::from)
        .collect()
}

#[test]
fn what_the_window_says_is_japanese_and_its_questions_fit() {
    use view::State;
    let mut said: Vec<String> = [
        State::Empty,
        State::Saved(12),
        State::Unsaved,
        State::DraftKept,
        State::Saving,
        State::Opening,
        State::NotSaved(Why::Full.words()),
    ]
    .into_iter()
    .map(view::state_words)
    .collect();
    let mut asked: Vec<(bool, [String; 3])> = Vec::new();
    let mut look_at = |desk: &mut Desk| {
        desk.editor.with_scene(|scene| {
            said.extend(scene.said.map(String::from));
            for row in scene.sheet.iter().flat_map(|sheet| sheet.rows) {
                said.push(row.detail.clone());
            }
            if let Some(banner) = &scene.banner {
                let words = [banner.text, banner.yes, banner.no].map(String::from);
                said.extend(words.clone());
                asked.push((scene.sheet.is_some(), words));
            }
        });
    };
    let mut desk = Desk::opened(BTreeMap::new());
    look_at(&mut desk);
    // Text that was never saved, and changes to a saved note, found again.
    desk.typed("one");
    desk.editor.keep_unsaved(true, desk.now);
    desk.settle();
    let mut desk = Desk::opened(desk.disk);
    look_at(&mut desk);
    desk.key(Key::Enter).key(Key::Save).typed(" more");
    desk.editor.keep_unsaved(true, desk.now);
    desk.settle();
    let mut desk = Desk::opened(desk.disk);
    look_at(&mut desk);
    desk.key(Key::Enter).key(Key::List);
    look_at(&mut desk);
    desk.key(Key::Escape).key(Key::Save).key(Key::Save);
    look_at(&mut desk);
    // Its name, the trash and the ways out of it.
    desk.key(Key::Rename).typed(" 2").key(Key::Enter);
    look_at(&mut desk);
    desk.key(Key::List).key(Key::Delete);
    look_at(&mut desk);
    desk.key(Key::End).key(Key::Enter);
    look_at(&mut desk);
    desk.key(Key::Undo);
    look_at(&mut desk);
    desk.key(Key::Home).key(Key::Delete).key(Key::End);
    desk.key(Key::Delete);
    look_at(&mut desk);
    desk.key(Key::Enter);
    look_at(&mut desk);
    // What the disk refuses, and a note that something else saved meanwhile.
    let which = || Which::Titled("Memo".into());
    for job in [
        Job::List,
        Job::Read {
            doc: Which::Id(7),
            draft: false,
        },
        Job::Rename {
            doc: which(),
            title: "x".into(),
        },
        Job::Trash { doc: which() },
        Job::Restore { doc: which() },
        Job::Remove { id: Some(1) },
    ] {
        let news = News::Failed {
            asker: ASKER,
            job,
            why: Why::Full,
        };
        desk.editor.told(news, desk.now);
        look_at(&mut desk);
    }
    said.sort();
    said.dedup();
    for text in &said {
        assert!(
            foreign_words(text, &["Memo 2", "Memo"]).is_empty(),
            "{text}"
        );
    }
    let all = said.join("\n");
    for part in [
        "ゴミ箱に入れました",
        "元に戻しました",
        "完全に消しました",
        "名前を「Memo 2」に変えました",
        "変更はありません（保存済み v2）",
        "未保存あり  v1",
        "ゴミ箱の中です。開くには「元に戻す」を押してください",
        "一覧できません",
        "開けません",
        "名前を変えられません",
        "ゴミ箱に入れられません",
        "元に戻せません",
        "完全に消せません",
    ] {
        assert!(all.contains(part), "{part} in\n{all}");
    }
    // Every question stands whole beside its answers, beside the list too
    // where it is asked there, at each scale of the display.
    assert_eq!(asked.len(), 3, "{asked:?}");
    asked.push((
        false,
        [
            "このノートは別の所でも変更されました",
            "自分の文を保存 (Enter)",
            "別の版を開く (Esc)",
        ]
        .map(String::from),
    ));
    for scale in [100, 150, 200] {
        let look = Look { scale, ..DARK };
        let px = |v: i32| v * scale / 100;
        for (list, [text, yes, no]) in &asked {
            let g = view::geometry(px(800), px(440), &look, *list, false, true);
            let banner = view::Banner { text, yes, no };
            assert!(
                view::banner_text_width(&look, text)
                    <= view::banner_room(g.banner.unwrap(), &look, &banner),
                "{text} at {scale}, list {list}"
            );
        }
    }
}

#[test]
fn unsaved_text_of_one_note_stays_while_another_is_shown() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("one").key(Key::Save).typed(" unsaved");
    desk.key(Key::New).typed("two").key(Key::Save);
    desk.editor.open(Some("Memo"), desk.now);
    desk.settle();
    assert_eq!(desk.text(), "one unsaved");
    assert_eq!(desk.kept("Memo", false), Some((1, "one".into())));
    // A name nothing has makes a new note with it.
    desk.editor.open(Some("fresh"), desk.now);
    desk.settle();
    desk.typed("new").key(Key::Save);
    assert_eq!(desk.kept("fresh", false), Some((1, "new".into())));
}

#[test]
fn the_caret_moves_by_rows_words_pages_and_keeps_its_column() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("a long first line\nshort\na long third line");
    desk.key(Key::Home).key(Key::WordRight).key(Key::WordRight);
    desk.key(Key::Up).key(Key::Up).typed("|");
    assert!(
        desk.text().starts_with("a long |first line\n"),
        "{}",
        desk.text()
    );
    desk.key(Key::Undo);
    desk.key(Key::Home).shift(Key::WordRight).key(Key::Cut);
    assert_eq!(desk.copied, "a ");
    desk.key(Key::End).key(Key::Paste("pasted".into()));
    assert!(desk.text().starts_with("long first linepasted\n"));
    desk.key(Key::Undo).key(Key::Undo).key(Key::Redo);
    assert!(
        desk.text().starts_with("long first line\n"),
        "{}",
        desk.text()
    );
    // Shift and Down take whole rows into the selection.
    desk.key(Key::PageUp).key(Key::PageUp).key(Key::Home);
    desk.shift(Key::Down).key(Key::Delete);
    assert_eq!(desk.text(), "short\na long third line");
    // To the end of the line, and then the line break.
    desk.key(Key::PageUp)
        .key(Key::Home)
        .key(Key::KillLine)
        .key(Key::KillLine);
    assert_eq!(desk.text(), "a long third line");
}

#[test]
fn what_is_looked_for_is_found_one_after_another() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("memo one\nMEMO two\nmemo three");
    desk.key(Key::Find).typed("memo");
    let mut lines = Vec::new();
    for _ in 0..4 {
        desk.key(Key::Enter);
        lines.push(desk.editor.with_scene(|scene| scene.line));
    }
    // The first one was taken as it was typed.
    assert_eq!(lines, [2, 3, 1, 2]);
    desk.shift(Key::Enter).shift(Key::Enter);
    assert_eq!(desk.editor.with_scene(|scene| scene.line), 3);
    // Esc closes it; the place found stays selected and is typed over.
    desk.key(Key::Escape).typed("note");
    assert_eq!(desk.text(), "memo one\nMEMO two\nnote three");
}

#[test]
fn a_display_of_twice_the_scale_shows_the_same_window_at_twice_the_size() {
    use libos_common::display_scale::DisplayScale;
    let scale = |quarters| DisplayScale::from_quarters(quarters).unwrap();
    assert_eq!(view::text_scale(100, scale(4)), 100);
    assert_eq!(view::text_scale(120, scale(6)), 180);
    let large = Look {
        scale: view::text_scale(100, scale(8)),
        ..DARK
    };
    let at = |look: &Look, k: i32| view::geometry(900 * k, 600 * k, look, true, true, true);
    let (one, two) = (at(&DARK, 1), at(&large, 2));
    let twice = |r: view::Rect| view::Rect::new(r.x * 2, r.y * 2, r.w * 2, r.h * 2);
    assert_eq!((two.leading, two.rows), (one.leading * 2, one.rows));
    assert_eq!(two.page, twice(one.page));
    assert_eq!(two.column, twice(one.column));
    assert_eq!(two.status, twice(one.status));
    assert_eq!(two.sheet, one.sheet.map(twice));
    assert_eq!(two.find, one.find.map(twice));
    assert_eq!(two.banner, one.banner.map(twice));
}

#[test]
fn the_pointer_places_selects_and_drags() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("one two three\nsecond line");
    let g = view::geometry(desk.size.0, desk.size.1, &DARK, false, false, false);
    let x = |chars: &str| g.column.x + chars.chars().map(|ch| DARK.advance(ch)).sum::<i32>() / 64;
    let row = |n: i32| g.column.y + n * g.leading + g.leading / 2;
    desk.press(x("one ") + 1, row(0), 1).typed("[");
    desk.press(x("second") + 1, row(1), 1).typed("]");
    assert_eq!(desk.text(), "one [two three\nsecond] line");
    desk.press(x("sec"), row(1), 2).key(Key::Copy);
    assert_eq!(desk.copied, "second");
    desk.press(x("sec"), row(1), 3).key(Key::Copy);
    assert_eq!(desk.copied, "second] line");
    desk.press(x("one") + 1, row(0), 1);
    desk.editor.drag(x("sec") + 1, row(1), desk.now + 1);
    desk.editor.release();
    desk.key(Key::Copy);
    assert_eq!(desk.copied, " [two three\nsec");
    // Past the end of the text it is the end of the text.
    desk.press(g.page.x + g.page.w - 30, g.page.y + g.page.h - 4, 1)
        .typed(".");
    assert_eq!(desk.text(), "one [two three\nsecond] line.");
    // The list's button shows the list, and a press on a row opens it.
    desk.key(Key::Save)
        .press(g.toggle.x + 20, g.toggle.y + 10, 1);
    assert!(desk.editor.over_text(desk.size.0 / 2, 200));
    assert!(!desk.editor.over_text(40, 200));
}

#[test]
fn a_composed_text_is_shown_at_the_caret_and_only_kept_when_it_is_committed() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("ab").key(Key::Left);
    let composing = Composing {
        preedit: "にほんご".chars().collect(),
        caret: 4,
        phrase: 0..4,
        first: 0,
        candidates: vec!["日本語".into(), "二本後".into()],
        selected: 0,
        total: 2,
    };
    desk.editor.set_composing(composing, true, desk.now);
    assert!(desk.editor.over_counts(1060, 542));
    desk.press(1060, 542, 1);
    desk.key(Key::Counts);
    desk.editor.with_scene(|scene| {
        assert_eq!(
            scene.said,
            Some("確定分  1 行  2 文字    未完了 0   完了 0")
        );
        assert_eq!(scene.text.iter().collect::<String>(), "aにほんごb");
        assert_eq!(scene.compose.as_ref().unwrap().candidates.len(), 2);
    });
    desk.draw();
    let with = desk.pixels.clone();
    desk.editor.commit("日本語", desk.now);
    assert_eq!(desk.text(), "a日本語b");
    desk.draw();
    assert_ne!(with, desk.pixels);
    // In a name and in the search field as well.
    assert!(desk.editor.takes_text());
    desk.key(Key::Save).key(Key::List);
    assert!(!desk.editor.takes_text());
    desk.key(Key::Char('r')).key(Key::KillStart);
    assert!(desk.editor.takes_text());
    desk.editor.commit("日記", desk.now);
    desk.key(Key::Enter);
    assert_eq!(desk.kept("日記", false), Some((1, "a日本語b".into())));
    desk.key(Key::Find);
    desk.editor.commit("日本", desk.now);
    desk.key(Key::Escape).typed("にほん");
    assert_eq!(desk.text(), "aにほん語b");
}

#[test]
fn a_long_text_scrolls_with_the_caret_and_the_wheel() {
    let mut desk = Desk::opened(BTreeMap::new());
    let long: String = (0..400).map(|n| format!("line {n}\n")).collect();
    desk.key(Key::Paste(long.clone())).key(Key::Save);
    assert_eq!(desk.kept("Memo", false), Some((1, long)));
    desk.draw();
    let end = desk.pixels.clone();
    desk.editor.wheel(desk.size.0 / 2, 100, -3);
    assert!(!desk.draw().is_empty());
    assert_ne!(end, desk.pixels);
    desk.editor.wheel(desk.size.0 / 2, 100, 3);
    desk.draw();
    assert!(end == desk.pixels, "scrolled back to the same pixels");
    for _ in 0..40 {
        desk.key(Key::PageUp);
    }
    assert_eq!(desk.editor.with_scene(|scene| scene.line), 1);
    // A text longer than one file of the disk, opened again.
    let mut desk = Desk::opened(desk.disk);
    assert!(desk.text().ends_with("line 399\n"));
}

#[test]
fn only_what_changed_is_drawn_again_and_the_same_window_gives_the_same_pixels() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("one\ntwo\nthree");
    // The first drawing is of the whole window.
    assert_eq!(desk.draw()[0], view::Rect::new(0, 0, 1100, 560));
    assert!(desk.draw().is_empty(), "nothing changed");
    // One letter: its row, and the line and column in the status row.
    desk.typed("!");
    let parts = desk.draw();
    assert_eq!(parts.len(), 2, "{parts:?}");
    // A row drawn again alone gives what a whole drawing gives.
    let kept = desk.pixels.clone();
    desk.editor.forget_drawn();
    desk.pixels.fill(0);
    desk.draw();
    assert!(kept == desk.pixels);
    // Everything lies inside the surface, whatever its size.
    for (w, h) in [(1, 1), (40, 30), (200, 90), (361, 241), (1600, 1000)] {
        for (list, find) in [(false, false), (true, false), (true, true)] {
            let mut desk = Desk::opened(desk.disk.clone());
            desk.typed(JAPANESE);
            if list {
                desk.key(Key::List);
            }
            if find {
                desk.key(Key::Find);
            }
            desk.editor.fit(w, h, LIGHT);
            let mut pixels = vec![0u32; (w * h) as usize];
            desk.editor.draw(&mut pixels);
            assert!(pixels.iter().all(|px| px >> 24 == 0xFF), "{w}x{h}");
        }
    }
}

/// Writes the window as images to look at. Only with `MEMO_PREVIEW_DIR`
/// set, as a diagnostic.
#[test]
fn the_window_can_be_looked_at() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("Shopping\n\nMilk, bread and two lemons. The market on the corner closes at seven, so it is best to go before the train leaves.\n\n");
    desk.key(Key::Paste(format!(
        "{JAPANESE}\n\n- 牛乳を買う\n- ケンに電話する\n"
    )));
    desk.key(Key::Save)
        .key(Key::New)
        .typed("second note")
        .key(Key::Save);
    desk.key(Key::New).typed("not saved").pass(4_000);
    desk.editor.open(Some("Memo"), desk.now);
    desk.settle();
    let mut shots = Vec::new();
    for (name, look) in [("dark", DARK), ("light", LIGHT)] {
        desk.editor.fit(desk.size.0, desk.size.1, look);
        desk.draw();
        shots.push((format!("{name}-text"), desk.pixels.clone()));
    }
    desk.key(Key::Find).typed("the");
    desk.draw();
    shots.push(("light-find".into(), desk.pixels.clone()));
    desk.key(Key::Escape).key(Key::List).key(Key::Down);
    desk.draw();
    shots.push(("light-list".into(), desk.pixels.clone()));
    desk.key(Key::Rename);
    desk.editor.fit(desk.size.0, desk.size.1, DARK);
    desk.draw();
    shots.push(("dark-name".into(), desk.pixels.clone()));
    desk.key(Key::Escape)
        .key(Key::Tab)
        .key(Key::PageUp)
        .key(Key::PageUp)
        .key(Key::End);
    let composing = Composing {
        preedit: "にほんご".chars().collect(),
        caret: 4,
        phrase: 0..4,
        first: 0,
        candidates: vec!["日本語".into(), "二本後".into(), "ニホンゴ".into()],
        selected: 0,
        total: 12,
    };
    desk.editor.set_composing(composing, true, desk.now);
    desk.draw();
    shots.push(("dark-compose".into(), desk.pixels.clone()));
    let mut desk = Desk::opened(desk.disk);
    desk.editor.open(Some("Memo 3"), desk.now);
    desk.settle();
    desk.draw();
    shots.push(("dark-recovered".into(), desk.pixels.clone()));
    for (name, pixels) in &shots {
        let colors = pixels
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        assert!(colors > 30, "{name} shows text: {colors} colors");
    }
    let Ok(dir) = std::env::var("MEMO_PREVIEW_DIR") else {
        return;
    };
    for (name, pixels) in shots {
        let mut ppm = format!("P6 {} {} 255\n", desk.size.0, desk.size.1).into_bytes();
        for px in pixels {
            ppm.extend_from_slice(&px.to_be_bytes()[1..]);
        }
        std::fs::write(format!("{dir}/memo-{name}.ppm"), ppm).unwrap();
    }
}

#[test]
fn edits_during_an_external_reload_keep_their_original_base() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("one").key(Key::Save);
    desk.store
        .request(
            engine::Asker::Terminal(0),
            Job::Add {
                title: "Memo".into(),
                line: "two".into(),
            },
        )
        .unwrap();
    desk.settle();
    desk.editor.follow(desk.store.index().unwrap(), desk.now);
    desk.editor.key(Key::Char('!'), false, desk.now);
    desk.settle();
    assert_eq!(desk.text(), "one!");
    assert!(desk.editor.has_unsaved());
    desk.key(Key::Save);
    assert_eq!(desk.kept("Memo", false), Some((2, "one\ntwo\n".into())));
    desk.key(Key::Enter);
    assert_eq!(desk.kept("Memo", false), Some((3, "one!".into())));
}

#[test]
fn save_during_the_first_draft_index_write_uses_the_assigned_id() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("draft");
    desk.editor.keep_unsaved(true, desk.now);
    for effect in desk.editor.take_effects() {
        let Effect::Ask(job) = effect else {
            panic!("expected draft write")
        };
        desk.store.request(ASKER, job).unwrap();
    }
    loop {
        let request = desk.store.next().unwrap();
        desk.store.accepted();
        desk.disk
            .insert(request.file.clone(), request.content.unwrap());
        if request.file == "note.index" {
            break;
        }
        desk.store.answered(Answer::Saved);
    }
    desk.editor.key(Key::Char('!'), false, desk.now);
    desk.editor.key(Key::Save, false, desk.now);
    desk.store.answered(Answer::Saved);
    desk.settle();
    assert_eq!(desk.kept("Memo", false), Some((1, "draft!".into())));
    assert!(!desk.editor.has_unsaved());
}

#[test]
fn recovered_draft_cannot_overwrite_a_newer_saved_version_without_confirmation() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("first").key(Key::Save).typed(" locally");
    desk.store
        .request(
            engine::Asker::Terminal(0),
            Job::Add {
                title: "Memo".into(),
                line: "terminal".into(),
            },
        )
        .unwrap();
    desk.settle();
    desk.pass(3_100);
    let mut desk = Desk::opened(desk.disk);
    desk.key(Key::Enter).key(Key::Save);
    assert_eq!(
        desk.kept("Memo", false),
        Some((2, "first\nterminal\n".into()))
    );
    assert!(desk.editor.has_unsaved());
    desk.key(Key::Enter);
    assert_eq!(desk.kept("Memo", false), Some((3, "first locally".into())));
}

#[test]
fn partial_rewrap_matches_full_layout_at_every_edit_boundary() {
    let original: Vec<_> = "abc long words\n日本語の（句）、\n\nEnd\n"
        .chars()
        .collect();
    for width in [1, 4, 9, 20] {
        let advance = |ch: char| if ch.is_ascii() { 1 } else { 2 };
        let initial = wrap::rows(&original, width, advance);
        for at in 0..=original.len() {
            for end in [at, (at + 1).min(original.len()), original.len()] {
                for insert in ["", "長語", "\n", "the word\n"] {
                    let mut edited = original.clone();
                    edited.splice(at..end, insert.chars());
                    let mut rows = initial.clone();
                    wrap::rewrap(&original, &edited, &mut rows, width, advance);
                    let coords = |rows: Vec<Row>| {
                        rows.into_iter()
                            .map(|r| (r.from, r.to, r.ends))
                            .collect::<Vec<_>>()
                    };
                    assert_eq!(coords(rows), coords(wrap::rows(&edited, width, advance)));
                }
            }
        }
    }
}

#[test]
fn renaming_a_note_waits_for_its_first_disk_id() {
    for keep in [false, true] {
        for confirm_before_id in [false, true] {
            let mut desk = Desk::opened(BTreeMap::new());
            desk.typed("first");
            if keep {
                desk.editor.keep_unsaved(true, desk.now);
            } else {
                desk.editor.key(Key::Save, false, desk.now);
            }
            desk.editor.key(Key::Rename, false, desk.now);
            desk.editor.key(Key::KillStart, false, desk.now);
            desk.editor
                .key(Key::Paste("renamed".into()), false, desk.now);
            if !confirm_before_id {
                desk.settle();
            }
            desk.key(Key::Enter);
            desk.typed("!").key(Key::Save);
            let version = if keep { 1 } else { 2 };
            assert_eq!(
                desk.kept("renamed", false),
                Some((version, "first!".into()))
            );
            assert!(desk.index().titled("Memo").is_none());
            assert!(!desk.editor.has_unsaved());
        }
    }
}

#[test]
fn a_late_keep_for_another_id_cannot_attach_itself_to_a_new_note() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("first").key(Key::Save);
    let id = desk.index().titled("Memo").unwrap().id;
    desk.key(Key::New).typed("second");
    desk.editor.keep_unsaved(true, desk.now);
    desk.editor.told(
        News::Kept {
            asker: ASKER,
            id,
            doc: Which::Id(id),
        },
        desk.now,
    );
    desk.editor.key(Key::Save, false, desk.now);
    desk.settle();
    assert_eq!(desk.kept("Memo", false), Some((1, "first".into())));
    assert_eq!(desk.kept("Memo 2", false), Some((1, "second".into())));
}

#[test]
fn counts_are_for_the_selection_or_document_and_leave_the_draft_alone() {
    let mut desk = Desk::opened(BTreeMap::new());
    let text = "今日\n- [ ] 紙\n\t- [X] 🍊\n";
    desk.key(Key::Paste(text.into()));
    let old = desk.disk.clone();
    desk.press(1060, 542, 1);
    desk.editor.with_scene(|scene| {
        assert_eq!(
            scene.said,
            Some(
                format!(
                    "全文  3 行  {} 文字    未完了 1   完了 1",
                    text.chars().count()
                )
                .as_str()
            )
        );
        assert_eq!(scene.caret, text.chars().count());
    });
    desk.draw();
    for _ in 0..9 {
        desk.shift(Key::Left);
    }
    let selected = desk.editor.with_scene(|scene| scene.selection);
    desk.key(Key::Counts);
    desk.editor.with_scene(|scene| {
        assert_eq!(scene.selection, selected);
        assert_eq!(scene.said, Some("選択  1 行  9 文字    未完了 0   完了 1"));
        assert_eq!(scene.text.iter().collect::<String>(), text);
    });
    assert_eq!(desk.disk, old);
    desk.key(Key::Copy);
    assert_eq!(desk.copied, "\t- [X] 🍊\n");
}

#[test]
fn note_counts_treat_lines_scalars_and_prefixes_consistently() {
    assert_eq!(counts::summarize(""), counts::Counts::default());
    for text in [
        "\t- [ ]a\n- [X]\r\n",
        "e\u{301}🍊\0\n\n",
        "　- [ ]\n- [x]",
        "- [",
    ] {
        let got = counts::summarize(text);
        assert_eq!(got.lines as usize, text.lines().count());
        assert_eq!(got.characters as usize, text.chars().count());
    }
    let got = counts::summarize("- [ ]\n   - [x]\n    - [X]書類\n - [a]\n 　- [ ]\n");
    assert_eq!((got.lines, got.pending, got.done), (5, 1, 2));
}

#[test]
fn a_count_is_not_shown_over_an_edit_or_a_different_selection() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.typed("甲").key(Key::Counts).typed("乙");
    desk.editor.with_scene(|scene| {
        assert_eq!(scene.text.iter().collect::<String>(), "甲乙");
        assert!(scene.said.is_none());
    });
    desk.shift(Key::Left).key(Key::Counts);
    desk.editor.with_scene(|scene| {
        assert_eq!(scene.said, Some("選択  1 行  1 文字    未完了 0   完了 0"));
    });
    desk.shift(Key::Left);
    desk.editor
        .with_scene(|scene| assert!(scene.said.is_none()));
}

#[test]
fn checkboxes_use_scalar_offsets_ignore_lookalikes_and_undo_at_capacity() {
    let sample = "🍊e\u{301}\n　- [ ]\n- [a]\n\t- [X] 前\n  - [ ] 後";
    let mut text = Buffer::new(sample, sample.len());
    let mark = sample[..sample.find("] 後").unwrap()].chars().count() - 1;
    assert!(!text.toggle_task());
    assert_eq!(text.next_task(), Some(mark));
    text.place(mark, false);
    assert_eq!(text.task_done(), Some(false));
    assert!(text.toggle_task());
    assert_eq!(text.caret(), mark);
    assert_eq!(text.next_task(), None);
    assert_eq!(text.bytes(), sample.len());
    assert!(text.undo());
    assert_eq!(text.text(), sample);
    let previous = sample[..sample.find('X').unwrap()].chars().count();
    text.place(previous + 2, false);
    assert!(text.toggle_task());
    assert_eq!(text.caret(), previous + 2);
    assert!(text.undo());
    assert_eq!(text.caret(), previous + 2);
    assert_eq!(text.text(), sample);
}

#[test]
fn next_pending_wraps_to_duplicate_labels_and_toggle_survives_a_restart() {
    let mut desk = Desk::opened(BTreeMap::new());
    let start = "🍊e\u{301}\n- [ ] 牛乳\n- [ ] 牛乳\n";
    let changed = "🍊e\u{301}\n- [ ] 牛乳\n- [x] 牛乳\n";
    desk.key(Key::Paste(start.into())).key(Key::Counts);
    desk.draw();
    desk.press(1040, 542, 1);
    desk.editor.with_scene(|s| {
        assert_eq!(s.line, 2);
        assert!(s.tasks.pending);
        assert_eq!(s.tasks.done, Some(false));
    });
    desk.draw();
    desk.press(920, 542, 1);
    desk.editor.with_scene(|s| assert_eq!(s.line, 3));
    desk.press(1040, 542, 1).press(1040, 542, 2);
    desk.editor.with_scene(|s| {
        assert_eq!(s.text.iter().collect::<String>(), changed);
        assert_eq!(s.tasks.done, Some(true));
        assert!(s.said.unwrap().ends_with("未完了 1   完了 1"));
    });
    desk.key(Key::Undo);
    desk.editor
        .with_scene(|s| assert_eq!(s.text.iter().collect::<String>(), start));
    desk.key(Key::Redo).pass(4000);
    assert_eq!(desk.kept("Memo", true).unwrap().1, changed);
    desk.key(Key::Save);
    let mut reopened = Desk::opened(desk.disk);
    assert_eq!(reopened.text(), changed);
    reopened
        .key(Key::NextTask)
        .key(Key::ToggleTask)
        .key(Key::NextTask);
    reopened.editor.with_scene(|s| {
        assert_eq!(
            s.text.iter().collect::<String>(),
            changed.replace("[ ]", "[x]")
        );
        assert_eq!(s.said, Some("未完了の項目はありません"));
    });
}

#[test]
fn task_actions_do_not_commit_preedit_or_modify_selections_or_search() {
    let mut desk = Desk::opened(BTreeMap::new());
    let text = "- [ ] お昼";
    desk.typed(text).key(Key::Save);
    let old = desk.disk.clone();
    let composing = Composing {
        preedit: "ひる".chars().collect(),
        caret: 2,
        phrase: 0..2,
        candidates: vec!["昼".into()],
        total: 1,
        ..Composing::default()
    };
    desk.editor.set_composing(composing, true, desk.now);
    desk.key(Key::Counts)
        .key(Key::ToggleTask)
        .key(Key::NextTask);
    desk.editor.with_scene(|s| {
        assert_eq!(s.text.iter().collect::<String>(), "- [ ] お昼ひる");
        assert!(s.compose.is_some());
        assert!(!s.tasks.pending && s.tasks.done.is_none());
    });
    desk.editor
        .set_composing(Composing::default(), false, desk.now);
    desk.shift(Key::Left)
        .key(Key::Counts)
        .key(Key::ToggleTask)
        .key(Key::NextTask);
    desk.editor.with_scene(|s| {
        assert!(s.selection.is_some());
        assert!(!s.tasks.pending && s.tasks.done.is_none());
    });
    desk.key(Key::Right)
        .key(Key::Find)
        .key(Key::ToggleTask)
        .key(Key::NextTask);
    desk.editor.with_scene(|s| {
        assert!(s.find.is_some());
        assert_eq!(s.text.iter().collect::<String>(), text);
    });
    assert_eq!(desk.disk, old);
}

#[test]
fn task_button_cannot_act_on_a_new_row_or_an_expired_count() {
    let mut desk = Desk::opened(BTreeMap::new());
    let text = "- [ ] A\n- [ ] B";
    desk.typed(text).key(Key::Counts);
    desk.editor
        .with_scene(|s| assert_eq!(s.tasks.done, Some(false)));
    desk.key(Key::Left);
    desk.editor.with_scene(|s| assert!(s.said.is_none()));
    desk.press(1040, 542, 1).pass(6100);
    desk.press(1040, 542, 1);
    desk.editor
        .with_scene(|s| assert_eq!(s.text.iter().collect::<String>(), text));
    desk.key(Key::New).press(1040, 542, 1);
    desk.editor.with_scene(|s| assert!(s.text.is_empty()));
}

#[test]
fn cpp_has_to_be_present_and_confirmed_for_the_exact_unsaved_selection() {
    let mut desk = Desk::opened(BTreeMap::new());
    let source = "// 朝の準備🍊\nint main(){return 23;}\n";
    let document = format!("この範囲は含めない\n{source}");
    desk.key(Key::Paste(document.clone())).key(Key::RunCpp);
    desk.editor
        .with_scene(|s| assert!(s.banner.is_none() && !s.cpp));
    let before = desk.disk.clone();
    desk.draw();
    desk.editor.set_cpp_available(true);
    assert!(!desk.draw().is_empty());
    desk.press(92, 538, 1);
    desk.editor.with_scene(|s| {
        let banner = s.banner.as_ref().unwrap();
        assert!(
            banner
                .text
                .starts_with(&format!("全文  {} B", document.len()))
        );
        assert!(banner.yes.contains("実行"));
    });
    desk.draw();
    desk.key(Key::Escape);
    assert!(desk.runs.is_empty());
    for _ in source.chars() {
        desk.shift(Key::Left);
    }
    let selection = desk.editor.with_scene(|s| s.selection);
    assert!(selection.is_some());
    desk.key(Key::RunCpp).key(Key::RunCpp);
    desk.editor.with_scene(|s| {
        let banner = s.banner.as_ref().unwrap();
        assert!(
            banner
                .text
                .starts_with(&format!("選択範囲  {} B", source.len()))
        );
    });
    assert!(desk.runs.is_empty());
    desk.key(Key::Enter);
    assert_eq!(desk.runs, [source]);
    desk.editor.with_scene(|s| {
        assert!(s.banner.is_none());
        assert_eq!(s.selection, selection);
        assert_eq!(s.text.iter().collect::<String>(), document);
    });
    assert_eq!(desk.disk, before);
    desk.key(Key::SelectAll).key(Key::RunCpp).key(Key::Enter);
    assert_eq!(desk.runs, [source, &document]);
}

#[test]
fn cpp_input_must_be_an_explicit_second_buffer_for_each_run() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.editor.set_cpp_available(true);
    let text = "朝🍊\n--memo \t";
    let source = "int main(){}";
    desk.key(Key::Paste(text.into()))
        .key(Key::New)
        .typed("7 8 9")
        .key(Key::New)
        .typed(source);
    desk.key(Key::RunCpp).key(Key::Enter);
    assert_eq!(desk.inputs, [None]);
    desk.key(Key::RunCpp).key(Key::Tab);
    desk.editor.with_scene(|s| {
        assert_eq!(
            s.cpp_input.unwrap(),
            format!("標準入力  {} B    Memo", text.len())
        );
        assert!(s.cpp_detail.unwrap().contains("#1  入力は全文（未保存）"));
    });
    desk.draw();
    desk.press(92, 538, 1);
    assert!(!desk.draw().is_empty());
    desk.editor.with_scene(|s| {
        assert!(s.cpp_input.unwrap().ends_with("Memo 2"));
    });
    desk.shift(Key::Tab).pass(4100);
    desk.key(Key::Enter);
    assert_eq!(desk.runs, [source, source]);
    assert_eq!(desk.inputs, [None, Some(text.to_string())]);
    desk.key(Key::RunCpp).shift(Key::Tab).key(Key::Escape);
    desk.key(Key::RunCpp).shift(Key::Tab).key(Key::Enter);
    assert_eq!(desk.inputs.last().unwrap().as_deref(), Some("7 8 9"));
    desk.key(Key::RunCpp)
        .key(Key::Tab)
        .key(Key::Tab)
        .key(Key::Tab)
        .key(Key::Enter);
    assert_eq!(
        desk.inputs,
        [None, Some(text.into()), Some("7 8 9".into()), None]
    );
    assert_eq!(desk.text(), source);
}

#[test]
fn cpp_input_obeys_the_smaller_memo_storage_limit_before_transport() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.editor.set_cpp_available(true);
    let large = format!("{}🍊", "a".repeat(index::MAX_TEXT - 4));
    assert_eq!(large.len(), index::MAX_TEXT);
    desk.key(Key::Paste(large.clone())).typed("x");
    assert_eq!(desk.text(), large);
    desk.key(Key::Save)
        .key(Key::New)
        .typed("int main(){}")
        .key(Key::RunCpp);
    desk.editor.with_scene(|s| {
        assert!(s.cpp_input.unwrap().contains(&index::MAX_TEXT.to_string()));
    });
    desk.key(Key::Tab).key(Key::Enter);
    assert_eq!(desk.inputs, [Some(large.clone())]);
    assert_eq!(desk.kept("Memo", false), Some((1, large)));
}

#[test]
fn cpp_cancels_on_switch_even_when_returning_to_the_same_source_and_caret() {
    for backwards in [false, true] {
        let mut desk = Desk::opened(BTreeMap::new());
        desk.editor.set_cpp_available(true);
        desk.typed("int main(){}")
            .key(Key::Save)
            .key(Key::New)
            .typed("作業照合")
            .key(Key::Save);
        desk.editor.open(Some("Memo"), desk.now);
        desk.settle();
        desk.key(Key::RunCpp).press(15, 540, 1);
        let row = |desk: &mut Desk, title: &str| {
            desk.editor.with_scene(|s| {
                let sheet = s.sheet.as_ref().unwrap();
                80 + 52
                    * sheet
                        .rows
                        .iter()
                        .position(|item| item.title == title)
                        .unwrap() as i32
            })
        };
        desk.key(Key::Tab);
        desk.editor
            .with_scene(|s| assert_eq!(s.cpp_detail, Some("#2  入力は全文（保存済み）")));
        desk.key(Key::Tab);
        let to_input = row(&mut desk, "Memo 2");
        desk.press(87, to_input, 1);
        let still_pending = desk.editor.with_scene(|s| {
            assert_eq!(s.text.iter().collect::<String>(), "作業照合");
            s.cpp_input.is_some()
        });
        if backwards {
            desk.shift(Key::Tab);
        } else {
            desk.key(Key::Tab);
        }
        let back = row(&mut desk, "Memo");
        desk.press(87, back, 1);
        desk.editor
            .with_scene(|s| assert_eq!(s.text.iter().collect::<String>(), "int main(){}"));
        desk.key(Key::Enter);
        assert!(
            desk.runs.is_empty(),
            "input after switching: {:?}",
            desk.inputs
        );
        assert!(!still_pending);
        desk.editor.with_scene(|s| assert!(s.banner.is_none()));
    }
}

#[test]
fn cpp_never_sends_a_second_buffer_changed_during_confirmation() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.editor.set_cpp_available(true);
    desk.typed("input")
        .key(Key::Save)
        .key(Key::New)
        .typed("int main(){}");
    desk.key(Key::RunCpp).key(Key::Tab);
    desk.editor
        .with_scene(|s| assert!(s.cpp_input.unwrap().ends_with("Memo")));
    desk.store
        .request(
            engine::Asker::Memo,
            Job::Add {
                title: "Memo".into(),
                line: "changed".into(),
            },
        )
        .unwrap();
    desk.settle();
    desk.key(Key::Enter);
    assert!(desk.runs.is_empty());
    desk.key(Key::RunCpp).key(Key::Tab);
    desk.editor
        .with_scene(|s| assert!(s.cpp_input.unwrap().starts_with("入力なし")));
    desk.key(Key::Escape);
    assert!(desk.inputs.is_empty());
}

#[test]
fn cpp_refuses_a_changed_selection_and_a_changed_document_or_missing_tool() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.editor.set_cpp_available(true);
    desk.typed("int main(){}")
        .key(Key::SelectAll)
        .key(Key::RunCpp);
    desk.press(311, 172, 1).key(Key::Enter);
    assert!(desk.runs.is_empty());
    desk.key(Key::RunCpp);
    desk.editor.commit("//other", desk.now);
    desk.key(Key::Enter);
    assert!(desk.runs.is_empty());
    desk.key(Key::RunCpp);
    desk.editor.set_cpp_available(false);
    desk.key(Key::Enter);
    assert!(desk.runs.is_empty());
}

#[test]
fn cpp_leaves_composition_search_and_recovery_alone() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.editor.set_cpp_available(true);
    desk.key(Key::RunCpp);
    desk.editor.with_scene(|s| assert!(s.banner.is_none()));
    desk.typed("int main(){}").key(Key::Find).key(Key::RunCpp);
    desk.editor
        .with_scene(|s| assert!(s.banner.is_none() && s.find.is_some()));
    desk.key(Key::Escape);
    desk.editor.set_composing(
        Composing {
            preedit: "あさ".chars().collect(),
            caret: 2,
            phrase: 0..2,
            ..Composing::default()
        },
        true,
        desk.now,
    );
    desk.key(Key::RunCpp);
    desk.editor
        .with_scene(|s| assert!(s.banner.is_none() && s.compose.is_some()));
    desk.editor
        .set_composing(Composing::default(), false, desk.now);
    desk.pass(6500);
    let mut recovered = Desk::opened(desk.disk);
    recovered.editor.set_cpp_available(true);
    let original = recovered
        .editor
        .with_scene(|s| s.banner.as_ref().unwrap().text.to_owned());
    recovered.key(Key::RunCpp);
    recovered
        .editor
        .with_scene(|s| assert_eq!(s.banner.as_ref().unwrap().text, original));
    recovered.key(Key::Enter);
    assert!(recovered.runs.is_empty());
}

#[test]
fn cpp_confirmed_selection_survives_the_first_automatic_draft_write() {
    let mut desk = Desk::opened(BTreeMap::new());
    desk.editor.set_cpp_available(true);
    let line = "int main(){return 42;}";
    desk.typed("only the next line is code:\n").typed(line);
    desk.shift(Key::Home).press(92, 538, 1);
    desk.editor.with_scene(|s| {
        assert!(
            s.banner
                .as_ref()
                .unwrap()
                .text
                .starts_with("選択範囲  22 B")
        );
        assert!(matches!(s.state, view::State::Unsaved));
    });
    desk.pass(4100);
    desk.editor.with_scene(|s| {
        assert!(matches!(s.state, view::State::DraftKept));
        assert!(s.banner.is_some());
    });
    desk.key(Key::Enter);
    assert_eq!(desk.runs, [line]);
    assert!(desk.editor.has_unsaved());
}
