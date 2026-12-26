//! Run the production Memo pipeline, IME, editor and planner in one
//! host process. The key subset, clock and storage counters are fixtures.
//! No actual storage request is issued, and no guest is sampled here.

use crate::ime;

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
#[path = "../../src/ui/memo/pipeline.rs"]
mod pipeline;
#[path = "../../src/scanline.rs"]
pub mod scanline;
#[path = "../../src/ui/text/mod.rs"]
pub mod text;
#[path = "../../src/ui/text_target.rs"]
pub mod text_target;
#[path = "memo_turn_tests.rs"]
pub mod turns;
#[path = "../../src/ui/memo/view.rs"]
pub mod view;
#[path = "../../src/ui/memo/wrap.rs"]
pub mod wrap;

pub mod drivers {
    pub mod keyboard {
        use core::sync::atomic::{AtomicUsize, Ordering};
        include!("../../src/drivers/input/keyboard_parts/key_event_types.rs");

        pub fn polls() -> usize {
            POLL_EVENT_ENTRY_LOG.load(Ordering::Relaxed)
                + POLL_EVENT_EMPTY_LOG.load(Ordering::Relaxed)
                + POLL_EVENT_DRAINED_ONLY_LOG.load(Ordering::Relaxed)
        }
    }
}

pub mod ui {
    pub use crate::{ime, text, text_target};
    pub mod shell {
        pub mod spatial {
            pub use crate::turns;
        }
    }
}

pub mod storage {
    pub mod documents {
        pub use crate::engine::{Asker, Job, News, Which, Why};
        pub use crate::index;
        pub mod engine {
            // Distinct fixed values also catch shifts in KGSYN002.
            pub fn write_observation() -> [u64; 7] {
                [41, 42, 43, 44, 45, 46, 47]
            }
        }
    }
}

use core::mem::size_of;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use drivers::keyboard::KeyEvent;
use editor::{Composing, Editor, Effect, Key};
use ime::Composer;

static DROPPED: AtomicU64 = AtomicU64::new(0);
static PREEDIT: AtomicBool = AtomicBool::new(false);
type Pressed = (KeyEvent, bool);

fn now_ms() -> u64 {
    1000
}

fn key_of((key, _): Pressed) -> Option<Key> {
    Some(match key {
        KeyEvent::Char(c) => Key::Char(c),
        KeyEvent::CtrlZ => Key::Undo,
        KeyEvent::CtrlY => Key::Redo,
        KeyEvent::CtrlS => Key::Save,
        _ => panic!("unhandled editor key {key:?}"),
    })
}

fn composing(c: &Composer) -> Composing {
    // No candidate window in this sequence.
    assert!(c.candidates().is_none());
    Composing {
        preedit: c.preedit().to_vec(),
        caret: c.caret(),
        phrase: c.focused(),
        ..Composing::default()
    }
}

fn new_editor() -> Editor {
    let look = view::Look {
        paper: [0; 3],
        side: [0; 3],
        ink: [0; 3],
        soft: [0; 3],
        faint: [0; 3],
        line: [0; 3],
        line_alpha: 19,
        accent: [0; 3],
        caret: [0; 3],
        ok: [0; 3],
        attention: [0; 3],
        face: text::vector::VectorFace::Cantarell,
        scale: 100,
    };
    let mut editor = Editor::new(look);
    editor.fit(1100, 560, look);
    editor.key(Key::New, false, now_ms());
    editor
}

/// Recompute all fields independently. The priced widths and conversion
/// estimate precede the key. The editor and updated estimate follow it.
fn check_turn(
    before: &[u64; 34],
    editor: &Editor,
    enabled: bool,
    preedit: u64,
    extra: u64,
) -> [u64; 34] {
    let mut expected = *before;
    let [a, b, c, d] = [12, 25 + 4 * before[19], 24 + before[27], 8];
    let [x, y, z] = [13, 13 + before[30], 24];
    let left = (a + b).max(c).max(d);
    let right = a.max(b + c).max(d);
    let separate = a.max(b).max(c).max(d);
    let (price, peak, owners) = [
        (left + y + z, left, 0x3200),
        (right + x + z, right, 0x3110),
        (separate + x + y + z, separate, 0x3210),
    ]
    .into_iter()
    .min()
    .unwrap();
    expected[1] += 1;
    expected[2] += 1;
    expected[3] = owners;
    if owners != before[3] {
        // One adjacent pair splits, and another pair merges.
        expected[4] += 1;
        expected[5] += 1;
        expected[6] += 1;
    }
    expected[7] += 2;
    expected[8] += 1;
    expected[10..21].copy_from_slice(&[
        peak,
        price - peak,
        a,
        b,
        c,
        d,
        x,
        y,
        z,
        preedit,
        enabled.into(),
    ]);
    expected[27] = editor.active_bytes() as u64;
    (expected[28], expected[29]) = editor.active_position();
    expected[30] = (before[30] + extra) / 2;
    expected[33] = checksum(&expected);
    assert_eq!(pipeline::last_observation(), expected);
    let mut cursor = turns::Cursor::CLOSED;
    cursor.browse(turns::Browse::Toggle);
    let reading = cursor.read().unwrap();
    assert_eq!(reading.index as u64, expected[2]);
    // The initial observation precedes the first key in this short trace.
    assert_eq!(reading.serial, expected[2] + 1);
    assert_eq!(reading.row, turns::Row::from_words(&expected));
    assert!(reading.row.has_page);
    assert_eq!(reading.row.preedit, preedit);
    assert_eq!(reading.deliveries(), Some((1, 2)));
    assert_eq!((reading.row.confirmed, reading.row.generation), (41, 42));
    assert_eq!(
        (reading.row.bytes, reading.row.caret),
        (expected[27], expected[29])
    );
    assert_eq!(reading.row.width, [a as u32, b as u32, c as u32, d as u32]);
    assert_eq!(reading.row.owners, owners as u16);
    assert_eq!(reading.changes & 1, u32::from(owners != before[3]));
    assert_eq!(PREEDIT.load(Ordering::Acquire), preedit != 0);
    expected
}

fn checksum(row: &[u64; 34]) -> u64 {
    row[..33].iter().fold(0_u64, |a, b| a.rotate_left(7) ^ b)
}

fn a_key_a_version_fell_with_is_done_once_by_the_one_before() {
    use KeyEvent::*;
    let mut plain = pipeline::Workspace::new();
    let mut fallen = pipeline::Workspace::new();
    plain.open(new_editor).unwrap();
    fallen.open(new_editor).unwrap();
    let state = |desk: &pipeline::Workspace| {
        desk.observe();
        let editor = desk.as_ref().unwrap();
        let preedit = pipeline::last_observation()[19];
        (editor.active_position(), desk.enabled(), preedit)
    };
    let keys = [
        Char('x'),
        ImeOn,
        Char('a'),
        Char('i'),
        Enter,
        Char('u'),
        Backspace,
        ImeOff,
        CtrlZ,
        CtrlY,
        CtrlS,
    ];
    for key in keys {
        // The version had come all the way but for the last word of it.
        let found = state(&fallen);
        fallen.hold((key, false));
        let _ = fallen.press((key, false), 0);
        let again = fallen.take_back().expect("the key is not lost");
        assert_eq!(format!("{:?}", again.0), format!("{key:?}"));
        assert_eq!(state(&fallen), found, "{key:?}");
        // The one before does it as if nothing had been.
        assert_eq!(
            fallen.press(again, 0),
            plain.press((key, false), 0),
            "{key:?}"
        );
        assert_eq!(state(&fallen), state(&plain), "{key:?}");
        // One that was done to the end does not come back, and what it asked
        // for does until it was handed over.
        fallen.hold((key, false));
        fallen.done(vec![Effect::Copy("a".into()), Effect::Copy("b".into())]);
        for (falls, text) in [(true, "a"), (false, "a"), (true, "b"), (false, "b")] {
            let asked = fallen.next_effect(true);
            assert_eq!(asked, Some(Effect::Copy(text.into())));
            if falls {
                assert!(fallen.take_back().is_none());
            }
        }
        assert!(fallen.next_effect(true).is_none());
    }
}

#[test]
fn continuity_across_ime_undo_redo_and_one_save_request() {
    use KeyEvent::*;
    let mut desk = pipeline::Workspace::new();
    assert!(desk.as_ref().is_none());
    assert!(desk.press((Char('z'), false), 0).is_empty());
    desk.open(new_editor).unwrap();
    desk.open(|| panic!("editor must be retained")).unwrap();
    let mut row = [
        u64::from_le_bytes(*b"KGSYN002"),
        1,
        0,
        0x3200,
        0,
        0,
        0,
        0,
        0,
        0,
        37,
        37,
        12,
        25,
        24,
        8,
        13,
        13,
        24,
        0,
        0,
        41,
        42,
        43,
        44,
        45,
        0,
        0,
        1,
        0,
        0,
        46,
        47,
        0,
    ];
    row[33] = checksum(&row);
    assert_eq!(pipeline::last_observation(), row);
    let frame = size_of::<Composing>() as u64;
    let turns = [
        (Char('x'), false, 0, 0, "x"),
        (ImeOn, true, 0, frame, "x"),
        (Char('a'), true, 1, frame + 4, "x"),
        (Char('i'), true, 2, frame + 8, "x"),
        (Enter, true, 0, frame + 6, "xあい"),
        (ImeOff, false, 0, frame, "xあい"),
        (CtrlZ, false, 0, 0, "x"),
        (CtrlY, false, 0, 0, "xあい"),
        (Char('b'), false, 0, 0, "xあいb"),
        (Char('c'), false, 0, 0, "xあいbc"),
        (Char('d'), false, 0, 0, "xあいbcd"),
        (Char('e'), false, 0, 0, "xあいbcde"),
        (CtrlS, false, 0, 0, "xあいbcde"),
    ];
    for (key, enabled, preedit, extra, body) in turns {
        let effects = desk.press((key, false), now_ms() + row[1]);
        let editor = desk.as_ref().unwrap();
        row = check_turn(&row, editor, enabled, preedit, extra);
        assert!(desk.as_ref().is_some());
        assert_eq!(desk.enabled(), enabled);
        assert_eq!(row[27], body.len() as u64);
        assert_eq!(row[29], body.chars().count() as u64);
        if matches!(key, CtrlS) {
            let [Effect::Ask(engine::Job::Write { doc, text, base })] = effects.as_slice() else {
                panic!("expected exactly one write request")
            };
            assert_eq!(doc, &engine::Which::New("Memo".into()));
            assert_eq!(*base, None);
            assert!(scanline::bytes(text.as_bytes(), body.as_bytes()));
        } else {
            assert!(effects.is_empty());
        }
    }
    assert!(row[4] >= 2);
    assert_eq!(row[3], 0x3200);
    desk.finish();
    desk.observe();
    assert_eq!(pipeline::last_observation(), row);
    // A caret-only update outside the keyboard pipeline must reach the
    // history without creating another turn or changing any byte counts.
    let editor = desk.as_mut().unwrap();
    editor.key(Key::Left, false, now_ms());
    desk.observe();
    row[29] -= 1;
    row[33] = checksum(&row);
    assert_eq!(pipeline::last_observation(), row);
    let mut cursor = turns::Cursor::CLOSED;
    cursor.browse(turns::Browse::Latest);
    assert!(cursor.read().is_none(), "a closed ribbon stays closed");
    cursor.browse(turns::Browse::Toggle);
    let reading = cursor.read().expect("open at the latest observation");
    assert_eq!(reading.row.caret, row[29]);
    assert_eq!(reading.deliveries(), None);
    // A change of caret advances the history but consumes no new key.
    cursor.browse(turns::Browse::Older);
    let prior = cursor
        .read()
        .expect("the observation before the caret moved");
    assert_eq!(reading.serial, prior.serial + 1);
    assert_eq!(reading.row.turn, prior.row.turn);
    assert_eq!(reading.row.caret + 1, prior.row.caret);
    assert_eq!(drivers::keyboard::polls(), 0);
    // What was observed has one place in the process, so this comes after.
    a_key_a_version_fell_with_is_done_once_by_the_one_before();
}

#[test]
fn an_ime_preedit_is_excluded_from_the_draft_saved_after_idle() {
    use engine::Job;
    let mut editor = new_editor();
    editor.key(Key::Char('z'), false, 1000);
    let position = editor.active_position();
    editor.set_composing(
        Composing {
            preedit: vec!['に'],
            ..Composing::default()
        },
        true,
        1200,
    );
    let _ = editor.take_effects();
    for at in [1300, 2500, 3700, 3999] {
        let _ = editor.tick(at);
        assert!(editor.take_effects().is_empty());
    }
    let _ = editor.tick(4000);
    assert_eq!(editor.active_position(), position);
    assert!(matches!(
        editor.take_effects().as_slice(),
        [Effect::Ask(Job::Keep { text, .. })] if text == "z"
    ));
}

#[test]
fn only_the_exact_autosaved_revision_is_reported_as_kept() {
    use engine::{Asker, Job, News};
    let mut editor = new_editor();
    let _ = editor.take_effects();
    assert_eq!(editor.observable_draft(), None);
    editor.key(Key::Char('a'), false, 1000);
    let original = editor.active_position();
    assert_eq!(editor.observable_draft(), None);
    let _ = editor.tick(3999);
    assert_eq!(editor.observable_draft(), None);
    let _ = editor.tick(4001);
    let doc = editor
        .take_effects()
        .into_iter()
        .find_map(|e| match e {
            Effect::Ask(Job::Keep { doc, .. }) => Some(doc),
            _ => None,
        })
        .expect("quiet draft");
    assert_eq!(editor.observable_draft(), None);
    editor.told(
        News::Kept {
            asker: Asker::Memo,
            id: 123,
            doc,
        },
        4002,
    );
    let identity = editor.observable_draft().expect("same held draft");
    assert_eq!(identity.1, original.0);
    assert_eq!(editor.active_position(), original);
    assert!(editor.has_unsaved());
    let _ = editor.tick(30_000);
    assert_eq!(editor.observable_draft(), Some(identity));
    editor.set_composing(
        Composing {
            preedit: vec!['あ'],
            ..Composing::default()
        },
        true,
        30_001,
    );
    assert_eq!(editor.observable_draft(), None);
    editor.set_composing(Composing::default(), false, 30_002);
    assert_eq!(editor.observable_draft(), Some(identity));
    editor.key(Key::Char('b'), false, 30_010);
    assert_eq!(editor.observable_draft(), None);
}

#[test]
fn discarding_a_recovered_revision_revokes_it_before_the_read_completes() {
    use engine::{Asker, Job, News, Which};
    for keep in [false, true] {
        let mut editor = new_editor();
        editor.open_id(7, 1000);
        let _ = editor.take_effects();
        let text = |draft, text: &str| News::Text {
            asker: Asker::Memo,
            id: 7,
            title: "paper".into(),
            version: 1,
            draft,
            text: text.into(),
        };
        editor.told(text(Some(1), "unsaved"), 2000);
        assert_eq!(editor.observable_draft(), None);
        editor.key(if keep { Key::Enter } else { Key::Escape }, false, 2001);
        let pending = editor.take_effects();
        if keep {
            editor.observable_draft().expect("kept explicitly");
            editor.open_id(8, 2002);
            let _ = editor.take_effects();
            assert_eq!(editor.observable_draft(), None, "another memo is opening");
        } else {
            assert!(pending.iter().any(|e| matches!(
                e,
                Effect::Ask(Job::Read {
                    doc: Which::Id(7),
                    draft: false
                })
            )));
            // A read has left the editor. Its completion has not arrived.
            assert_eq!(editor.observable_draft(), None, "discard pending");
            // Returning to the same tab clears opening, but the replacement
            // is still in progress.
            editor.open_id(7, 2002);
            assert_eq!(editor.observable_draft(), None, "discard cannot be revived");
            editor.told(text(None, "saved"), 2003);
            assert!(
                editor
                    .take_effects()
                    .iter()
                    .any(|e| matches!(e, Effect::Ask(Job::Forget { id: 7 })))
            );
            assert_eq!(editor.observable_draft(), None);
        }
    }
}

#[test]
fn accepting_old_text_never_certifies_its_obsolete_base() {
    use engine::{Asker, News};
    for base in [0, 1, 2] {
        let mut editor = new_editor();
        editor.open_id(53, 2000);
        let _ = editor.take_effects();
        editor.told(
            News::Text {
                asker: Asker::Memo,
                id: 53,
                title: "versions".into(),
                version: 2,
                draft: Some(base),
                text: "not yet saved".into(),
            },
            2001,
        );
        editor.key(Key::Enter, false, 2002);
        let _ = editor.take_effects();
        assert!(editor.has_unsaved());
        assert_eq!(editor.observable_draft().is_some(), base == 2);
    }
}
