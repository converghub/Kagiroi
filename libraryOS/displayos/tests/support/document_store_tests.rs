//! The document store and the `note` commands on a disk held in memory.
//! Included by `registered_wait_driver_tests`, which provides
//! `crate::storage::documents`.

use super::note_commands::{NOTE_FORMS, NoteLine, note_line, note_purge_question, note_result};
use crate::storage::documents::engine::{Answer, Refused, Request, Store, write_observation};
use crate::storage::documents::index::{
    INDEX_BYTES, INDEX_FILE, Index, MAX_DOCUMENTS, MAX_TEXT, PIECE_BYTES, PIECES, piece_file,
    title_of,
};
use crate::storage::documents::{Asker, Job, News, Which, Why};
use std::collections::BTreeMap;

const TERMINAL: Asker = Asker::Terminal(0);

/// What StorageOS holds, and what it was asked for.
#[derive(Clone, Default)]
struct Disk {
    files: BTreeMap<String, Vec<u8>>,
    saves: Vec<String>,
}

impl Disk {
    fn answer(&mut self, request: &Request) -> Answer {
        assert!(request.file.len() <= 64);
        match &request.content {
            Some(content) => {
                // The channel carries the name and the content together.
                assert!(content.len() + request.file.len() + 2 <= 4096);
                self.files.insert(request.file.clone(), content.clone());
                self.saves.push(request.file.clone());
                Answer::Saved
            }
            None => match self.files.get(&request.file) {
                Some(content) => Answer::Loaded(content.clone()),
                None => Answer::NotFound,
            },
        }
    }

    /// Does everything the store wants, and returns what it tells.
    fn run(&mut self, store: &mut Store) -> Vec<News> {
        while let Some(request) = store.next() {
            store.accepted();
            let answer = self.answer(&request);
            store.answered(answer);
        }
        assert!(store.idle());
        std::iter::from_fn(|| store.take_news()).collect()
    }

    fn ask(&mut self, store: &mut Store, job: Job) -> Vec<News> {
        store.request(TERMINAL, job).unwrap();
        self.run(store)
    }
}

fn titled(title: &str) -> Which {
    Which::Titled(title.into())
}

fn add(title: &str, line: &str) -> Job {
    Job::Add {
        title: title.into(),
        line: line.into(),
    }
}

fn write(doc: Which, text: &str, base: Option<u32>) -> Job {
    Job::Write {
        doc,
        text: text.into(),
        base,
    }
}

fn read(title: &str) -> Job {
    Job::Read {
        doc: titled(title),
        draft: false,
    }
}

fn text_of(disk: &mut Disk, title: &str) -> Option<(u32, String)> {
    // A store that just started knows nothing but the disk.
    let mut store = Store::new();
    disk.ask(&mut store, read(title))
        .into_iter()
        .find_map(|news| match news {
            News::Text { version, text, .. } => Some((version, text)),
            _ => None,
        })
}

#[test]
fn lines_added_to_a_note_come_back_after_a_restart() {
    let (mut disk, mut store) = (Disk::default(), Store::new());
    let news = disk.ask(&mut store, add("memo", "buy milk"));
    assert!(matches!(&news[..], [News::Saved { version: 1, .. }]));
    let news = disk.ask(&mut store, add("memo", "call Ken"));
    assert_eq!(
        note_result(&news[0], None),
        "memo を保存しました（v2、18 bytes）。\n"
    );
    assert_eq!(
        text_of(&mut disk, "memo"),
        Some((2, "buy milk\ncall Ken\n".into()))
    );
    // A name with blanks and in Japanese is a name like any other.
    disk.ask(&mut store, add("買い物 メモ", "牛乳を買う"));
    assert_eq!(
        text_of(&mut disk, "買い物 メモ"),
        Some((1, "牛乳を買う\n".into()))
    );
    let mut later = Store::new();
    disk.ask(&mut later, Job::List);
    let listed = note_result(&News::Listed { asker: TERMINAL }, later.index());
    assert_eq!(
        listed,
        "買い物 メモ  (v1、16 bytes)\nmemo  (v2、18 bytes)\n"
    );
}

#[test]
fn nothing_is_asked_of_the_disk_before_someone_asks_for_a_document() {
    let mut store = Store::new();
    assert_eq!(store.next(), None);
    assert!(store.idle());
    store.request(Asker::Palette, Job::List).unwrap();
    let request = store.next().unwrap();
    assert_eq!((request.file.as_str(), request.report), (INDEX_FILE, false));
    // Offered again until the channel takes it, and then not twice.
    store.refused(Refused::Later);
    assert_eq!(store.next(), Some(request));
    store.accepted();
    assert_eq!(store.next(), None);
}

#[test]
fn a_text_longer_than_one_file_is_kept_in_pieces_and_only_changed_ones_are_written() {
    let (mut disk, mut store) = (Disk::default(), Store::new());
    let long: String = (0..4000).map(|n| format!("行{n}\n")).collect();
    assert!(long.len() > 6 * PIECE_BYTES);
    disk.ask(&mut store, write(Which::New("long".into()), &long, None));
    assert_eq!(text_of(&mut disk, "long"), Some((1, long.clone())));
    disk.saves.clear();
    let longer = format!("{long}one more line\n");
    disk.ask(&mut store, write(titled("long"), &longer, Some(1)));
    // The last piece and the index: the others are on the disk already.
    assert_eq!(disk.saves.len(), 2, "{:?}", disk.saves);
    assert_eq!(text_of(&mut disk, "long"), Some((2, longer)));
}

#[test]
fn a_sparse_repartition_preserves_requests_across_retries_and_publishes_once() {
    let (mut disk, mut store) = (Disk::default(), Store::new());
    let middle = "b".repeat(PIECE_BYTES);
    let old = "a".repeat(PIECE_BYTES) + &middle + &"c".repeat(PIECE_BYTES) + "x";
    disk.ask(&mut store, write(Which::New("memo".into()), &old, None));
    disk.saves.clear();
    // The second piece is reused. The last UTF-8 character crosses a file.
    let tail = "界".repeat(PIECE_BYTES / 3 + 1);
    let first = "d".repeat(PIECE_BYTES);
    let new = first.clone() + &middle + &tail;
    let before = write_observation()[0];
    store
        .request(TERMINAL, write(titled("memo"), &new, Some(1)))
        .unwrap();
    for bytes in core::iter::once(first.as_bytes()).chain(tail.as_bytes().chunks(PIECE_BYTES)) {
        let request = store.next().unwrap();
        assert_ne!(request.file, INDEX_FILE);
        assert_eq!(request.content.as_deref(), Some(bytes));
        store.refused(Refused::Later);
        assert_eq!(store.next().unwrap(), request);
        store.accepted();
        assert!(store.next().is_none());
        store.answered(disk.answer(&request));
        store.answered(Answer::Saved);
        assert!(store.take_news().is_none());
    }
    assert_eq!(text_of(&mut disk, "memo"), Some((1, old)));
    let publish = store.next().unwrap();
    assert_eq!(publish.file, INDEX_FILE);
    store.refused(Refused::Later);
    assert_eq!(store.next().unwrap(), publish);
    store.accepted();
    store.answered(disk.answer(&publish));
    assert!(matches!(
        store.take_news(),
        Some(News::Saved { version: 2, .. })
    ));
    assert!(store.idle());
    assert_eq!(disk.saves.len(), 4);
    assert_eq!(
        disk.saves
            .iter()
            .filter(|name| name.as_str() == INDEX_FILE)
            .count(),
        1
    );
    assert_eq!(text_of(&mut disk, "memo"), Some((2, new)));
    // Other parallel stores may also have committed in this test process.
    assert!(write_observation()[0] > before);
}

#[test]
fn a_note_of_the_greatest_length_is_kept_and_a_longer_one_is_refused() {
    let (mut disk, mut store) = (Disk::default(), Store::new());
    let most = "x".repeat(MAX_TEXT);
    disk.ask(&mut store, write(Which::New("most".into()), &most, None));
    assert_eq!(text_of(&mut disk, "most"), Some((1, most.clone())));
    let news = disk.ask(&mut store, write(titled("most"), &format!("{most}x"), None));
    assert!(matches!(
        &news[..],
        [News::Failed {
            why: Why::TooLong,
            ..
        }]
    ));
    assert_eq!(text_of(&mut disk, "most"), Some((1, most)));
}

/// Wherever the machine stops during a save, the note is either as it was
/// or as it was saved, whole.
#[test]
fn a_stop_at_any_point_of_a_save_leaves_the_old_or_the_new_text() {
    let old: String = "old ".repeat(3000);
    let new: String = "NEW!".repeat(3000);
    let (mut disk, mut store) = (Disk::default(), Store::new());
    disk.ask(&mut store, write(Which::New("doc".into()), &old, None));
    store
        .request(TERMINAL, write(titled("doc"), &new, Some(1)))
        .unwrap();
    let mut stops = vec![disk.clone()];
    while let Some(request) = store.next() {
        store.accepted();
        let answer = disk.answer(&request);
        stops.push(disk.clone());
        store.answered(answer);
    }
    let found: Vec<u32> = stops
        .iter_mut()
        .map(|disk| {
            let (version, text) = text_of(disk, "doc").expect("the note can be read");
            assert_eq!(
                text,
                if version == 1 {
                    old.clone()
                } else {
                    new.clone()
                }
            );
            version
        })
        .collect();
    assert!(found.len() > 4 && found[..found.len() - 1].iter().all(|v| *v == 1));
    assert_eq!(*found.last().unwrap(), 2);
}

#[test]
fn a_save_a_version_of_the_desktop_falls_in_is_done_once() {
    let new = || Which::New("other".into());
    let keep = Job::Keep {
        doc: new(),
        text: "text".into(),
        base: 0,
    };
    for (job, title, text) in [
        (write(new(), "text", None), "other", Some((1, "text"))),
        (
            write(titled("memo"), "text", Some(1)),
            "memo",
            Some((2, "text")),
        ),
        (add("memo", "two"), "memo", Some((2, "one\ntwo\n"))),
        (keep, "other", None),
    ] {
        // It falls in the first change to the store, then in the second, ...
        for falls_in in 1.. {
            let (mut disk, mut store) = (Disk::default(), Store::new());
            disk.ask(&mut store, add("memo", "one"));
            let mut changes = 0;
            let mut change = |store: &mut Store, does: &mut dyn FnMut(&mut Store)| {
                let left = store.unfinished();
                does(store);
                changes += 1;
                if changes == falls_in {
                    *store = Store::again(left);
                }
            };
            store.request(TERMINAL, job.clone()).unwrap();
            if !matches!(job, Job::Add { .. }) {
                // It fell before it knew that it had asked.
                store.request(TERMINAL, job.clone()).unwrap();
            }
            while !store.idle() {
                let mut answer = None;
                change(&mut store, &mut |store| {
                    if let Some(request) = store.next() {
                        answer = Some(disk.answer(&request));
                        store.accepted();
                    }
                });
                if let Some(answer) = answer {
                    change(&mut store, &mut |store| store.answered(answer.clone()));
                }
            }
            let news: Vec<News> = std::iter::from_fn(|| store.take_news()).collect();
            assert!(
                matches!(&news[..], [News::Saved { .. } | News::Kept { .. }]),
                "{job:?}, {falls_in}: {news:?}"
            );
            let found = text_of(&mut disk, title);
            match text {
                Some((version, text)) => assert_eq!(found, Some((version, text.into()))),
                None => assert_eq!(found, Some((0, String::new()))),
            }
            if changes < falls_in {
                break;
            }
        }
    }
}

#[test]
fn a_save_whose_outcome_is_not_known_is_never_called_saved() {
    for (answer, why) in [
        (Answer::NotConfirmed, Why::NotConfirmed),
        (Answer::Full, Why::Full),
        (Answer::NoDisk, Why::NoDisk),
        (Answer::Stopped, Why::Stopped),
    ] {
        // The index and the content file each get this answer once.
        for nth in 0..2 {
            let (mut disk, mut store) = (Disk::default(), Store::new());
            disk.ask(&mut store, add("memo", "first"));
            let before = disk.clone();
            store.request(TERMINAL, add("memo", "second")).unwrap();
            let mut saves = 0;
            while let Some(request) = store.next() {
                store.accepted();
                let fails = request.content.is_some() && saves == nth;
                saves += usize::from(request.content.is_some());
                let given = if fails {
                    answer.clone()
                } else {
                    disk.answer(&request)
                };
                store.answered(given);
                if fails {
                    break;
                }
            }
            let news: Vec<News> = std::iter::from_fn(|| store.take_news()).collect();
            assert!(
                matches!(&news[..], [News::Failed { why: told, .. }] if *told == why),
                "{answer:?} {nth}: {news:?}"
            );
            let said = note_result(&news[0], None);
            assert!(
                said.contains("保存していません: ") && said.contains(why.words()),
                "{said}"
            );
            // Whatever the disk did, the store goes by what is on it next.
            for mut disk in [before, disk.clone()] {
                let mut store = Store::new();
                let news = disk.ask(&mut store, read("memo"));
                assert!(matches!(&news[..], [News::Text { .. }]));
            }
            // After an unknown outcome of the list itself it is read again
            // before anything is written.
            if nth == 1 && matches!(answer, Answer::NotConfirmed | Answer::Stopped) {
                assert!(store.index().is_none());
                store.request(TERMINAL, add("memo", "third")).unwrap();
                let request = store.next().unwrap();
                assert_eq!((request.file.as_str(), request.content), (INDEX_FILE, None));
            }
        }
    }
}

#[test]
fn a_damaged_list_is_not_written_over() {
    let (mut disk, mut store) = (Disk::default(), Store::new());
    for bytes in [
        &b"KGNOTES2 1 2\n"[..],
        b"KGNOTES1 1 2\n1 n 1 5:00000000:0.1 - memo\n",
        b"KGNOTES1 1 3\n1 n 1 5:00000000:0 - a\n2 n 1 5:00000000:0 - b\n",
        b"KGNOTES1 1 2",
        b"\xff\xfe",
    ] {
        disk.files.insert(INDEX_FILE.into(), bytes.to_vec());
        let news = disk.ask(&mut store, add("memo", "text"));
        assert!(matches!(
            &news[..],
            [News::Failed {
                why: Why::Damaged,
                ..
            }]
        ));
        assert_eq!(disk.files[INDEX_FILE], bytes);
    }
    // So is a note whose files do not belong together.
    let (mut disk, mut store) = (Disk::default(), Store::new());
    disk.ask(&mut store, add("memo", "text"));
    disk.files.insert(piece_file(0), b"TEXT\n".to_vec());
    let mut store = Store::new();
    let news = disk.ask(&mut store, read("memo"));
    assert!(matches!(
        &news[..],
        [News::Failed {
            why: Why::Damaged,
            ..
        }]
    ));
}

#[test]
fn unsaved_text_is_kept_beside_the_saved_text_and_goes_with_the_next_save() {
    let (mut disk, mut store) = (Disk::default(), Store::new());
    disk.ask(&mut store, write(Which::New("doc".into()), "saved", None));
    let keep = |text: &str| Job::Keep {
        doc: titled("doc"),
        text: text.into(),
        base: 1,
    };
    let news = disk.ask(&mut store, keep("saved, and more"));
    assert!(matches!(&news[..], [News::Kept { .. }]));
    assert_eq!(text_of(&mut disk, "doc"), Some((1, "saved".into())));
    let mut later = Store::new();
    let news = disk.ask(
        &mut later,
        Job::Read {
            doc: titled("doc"),
            draft: true,
        },
    );
    assert!(
        matches!(&news[..], [News::Text { draft: Some(1), text, version: 1, .. }] if text == "saved, and more")
    );
    // Keeping is nothing a storage event reports, nor is the list.
    store.request(Asker::Memo, keep("typed on")).unwrap();
    while let Some(request) = store.next() {
        assert!(!request.report);
        store.accepted();
        let answer = disk.answer(&request);
        store.answered(answer);
    }
    disk.ask(&mut store, write(titled("doc"), "typed on", Some(1)));
    assert_eq!(text_of(&mut disk, "doc"), Some((2, "typed on".into())));
    assert!(
        store
            .index()
            .unwrap()
            .titled("doc")
            .unwrap()
            .draft
            .is_none()
    );
}

#[test]
fn keeping_unsaved_text_gives_way_to_what_a_person_asked_for() {
    let (mut disk, mut store) = (Disk::default(), Store::new());
    disk.ask(&mut store, Job::List);
    let keep = |text: &str| Job::Keep {
        doc: Which::New("draft".into()),
        text: text.into(),
        base: 0,
    };
    // Only the newest text of a document is worth keeping.
    store.request(Asker::Memo, keep("one")).unwrap();
    store.request(Asker::Memo, keep("two")).unwrap();
    assert!(store.next_is_unhurried());
    assert_eq!(store.next().unwrap().content, Some(b"two".to_vec()));
    store.accepted();
    store.answered(Answer::Saved);
    // Its text is written but the list is not: a save goes first.
    store.request(TERMINAL, add("memo", "now")).unwrap();
    let request = store.next().unwrap();
    assert_eq!(request.content, Some(b"now\n".to_vec()));
    assert!(request.report);
    assert_eq!(
        store.take_news(),
        Some(News::Deferred {
            asker: Asker::Memo,
            doc: Which::New("draft".into())
        })
    );
    let news = disk.run(&mut store);
    assert!(matches!(&news[..], [News::Saved { .. }]));
    assert!(store.index().unwrap().titled("draft").is_none());
}

#[test]
fn a_saved_version_cannot_repeat_but_the_index_generation_can_wrap() {
    let mut disk = Disk::default();
    disk.ask(&mut Store::new(), add("doc", "early"));
    let mut index = Index::parse(&disk.files[INDEX_FILE]).unwrap();
    index.generation = u32::MAX - 1;
    index.entries[0].version = u32::MAX - 2;
    disk.files
        .insert(INDEX_FILE.into(), index.encode().unwrap());

    // Each save starts with a fresh store. Generation MAX and zero must
    // both survive the publication controller, the disk and a new reader.
    for (generation, version, text) in [(u32::MAX, u32::MAX - 1, "one"), (0, u32::MAX, "two")] {
        let job = write(titled("doc"), text, Some(version - 1));
        let mut store = Store::new();
        let news = disk.ask(&mut store, job);
        assert!(matches!(&news[..], [News::Saved { version: v, .. }] if *v == version));
        assert_eq!(store.index().unwrap().generation, generation);
        assert_eq!(
            Index::parse(&disk.files[INDEX_FILE]).as_ref(),
            store.index()
        );
        assert_eq!(text_of(&mut disk, "doc"), Some((version, text.into())));
    }

    let mut store = Store::new();
    let before = disk.files.clone();
    disk.saves.clear();
    for (job, reason) in [
        (
            write(titled("doc"), "old", Some(u32::MAX - 1)),
            Why::Changed,
        ),
        (
            write(titled("doc"), "new", Some(u32::MAX)),
            Why::VersionLimit,
        ),
        (write(titled("doc"), "force", None), Why::VersionLimit),
        (add("doc", "another"), Why::VersionLimit),
    ] {
        let news = disk.ask(&mut store, job);
        assert!(matches!(&news[..], [News::Failed { why, .. }] if *why == reason));
        assert!(disk.saves.is_empty());
        assert_eq!(disk.files, before);
        assert_eq!(
            Index::parse(&disk.files[INDEX_FILE]).as_ref(),
            store.index()
        );
    }
    disk.ask(&mut store, add("other", "ok"));
    assert_eq!(text_of(&mut disk, "other"), Some((1, "ok\n".into())));
}

#[test]
fn a_save_over_a_version_it_did_not_start_from_is_refused() {
    let (mut disk, mut store) = (Disk::default(), Store::new());
    disk.ask(&mut store, write(Which::New("doc".into()), "one", None));
    disk.ask(&mut store, add("doc", "from the terminal"));
    let news = disk.ask(&mut store, write(titled("doc"), "from the window", Some(1)));
    assert!(matches!(
        &news[..],
        [News::Failed {
            why: Why::Changed,
            ..
        }]
    ));
    assert_eq!(
        text_of(&mut disk, "doc"),
        Some((2, "one\nfrom the terminal\n".into()))
    );
    disk.ask(&mut store, write(titled("doc"), "from the window", None));
    assert_eq!(
        text_of(&mut disk, "doc"),
        Some((3, "from the window".into()))
    );
}

#[test]
fn a_deleted_note_comes_back_from_the_trash_until_it_is_removed() {
    let (mut disk, mut store) = (Disk::default(), Store::new());
    disk.ask(&mut store, add("memo", "text"));
    disk.ask(
        &mut store,
        Job::Trash {
            doc: titled("memo"),
        },
    );
    assert_eq!(text_of(&mut disk, "memo"), None);
    let news = disk.ask(
        &mut store,
        Job::Restore {
            doc: titled("memo"),
        },
    );
    assert!(matches!(&news[..], [News::Restored { .. }]));
    assert_eq!(text_of(&mut disk, "memo"), Some((1, "text\n".into())));
    // A name in use keeps what is in the trash there.
    disk.ask(
        &mut store,
        Job::Trash {
            doc: titled("memo"),
        },
    );
    disk.ask(&mut store, add("memo", "another"));
    let news = disk.ask(
        &mut store,
        Job::Restore {
            doc: titled("memo"),
        },
    );
    assert!(matches!(
        &news[..],
        [News::Failed {
            why: Why::Exists,
            ..
        }]
    ));
    assert!(note_purge_question(store.index()).contains("ゴミ箱に 1 件"));
    let news = disk.ask(&mut store, Job::Remove { id: None });
    assert!(matches!(&news[..], [News::Removed { count: 1, .. }]));
    assert_eq!(text_of(&mut disk, "memo"), Some((1, "another\n".into())));
    let news = disk.ask(&mut store, Job::Remove { id: None });
    assert!(matches!(
        &news[..],
        [News::Failed {
            why: Why::NotFound,
            ..
        }]
    ));
}

#[test]
fn a_note_takes_another_name_unless_it_is_taken() {
    let (mut disk, mut store) = (Disk::default(), Store::new());
    disk.ask(&mut store, add("a", "1"));
    disk.ask(&mut store, add("b", "2"));
    let rename = |from: &str, to: &str| Job::Rename {
        doc: titled(from),
        title: to.into(),
    };
    let news = disk.ask(&mut store, rename("a", "b"));
    assert!(matches!(
        &news[..],
        [News::Failed {
            why: Why::Exists,
            ..
        }]
    ));
    disk.ask(&mut store, rename("a", "買い物"));
    assert_eq!(text_of(&mut disk, "買い物"), Some((1, "1\n".into())));
    for bad in ["", "   ", "a\nb", &"x".repeat(61)] {
        let news = disk.ask(&mut store, rename("b", bad));
        assert!(matches!(
            &news[..],
            [News::Failed {
                why: Why::BadTitle,
                ..
            }]
        ));
    }
    assert_eq!(title_of("  ok  "), Some("ok"));
}

#[test]
fn the_files_of_replaced_versions_are_used_again() {
    let (mut disk, mut store) = (Disk::default(), Store::new());
    for n in 0..500 {
        let text = format!("version {n} ").repeat(900);
        let doc = match n {
            0 => Which::New("doc".into()),
            _ => titled("doc"),
        };
        let news = disk.ask(&mut store, write(doc, &text, None));
        assert!(matches!(&news[..], [News::Saved { .. }]), "{n}: {news:?}");
    }
    // Two versions of three pieces, and the list.
    assert!(disk.files.len() <= 7 + 1, "{} files", disk.files.len());
}

#[test]
fn a_full_store_says_so_and_changes_nothing() {
    let (mut disk, mut store) = (Disk::default(), Store::new());
    let most = "y".repeat(MAX_TEXT);
    let mut kept = 0;
    let why = loop {
        let text = format!("{kept}{}", &most[..MAX_TEXT - 3]);
        let news = disk.ask(
            &mut store,
            write(Which::New(format!("doc {kept}")), &text, None),
        );
        match &news[..] {
            [News::Saved { .. }] => kept += 1,
            [News::Failed { why, .. }] => break *why,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!((kept, why), (PIECES / 16, Why::NoRoom));
    assert_eq!(text_of(&mut disk, "doc 0").unwrap().1.len(), MAX_TEXT - 2);
    // And a list that is full.
    let (mut disk, mut store) = (Disk::default(), Store::new());
    let mut n = 0;
    let why = loop {
        let title = format!("{n:02} {}", "名".repeat(19));
        let news = disk.ask(&mut store, add(&title, "x"));
        match &news[..] {
            [News::Saved { .. }] => n += 1,
            [News::Failed { why, .. }] => break *why,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(why, Why::ListFull);
    assert!(n > 40 && n <= MAX_DOCUMENTS, "{n}");
    assert!(disk.files[INDEX_FILE].len() <= INDEX_BYTES);
    assert_eq!(
        Index::parse(&disk.files[INDEX_FILE])
            .unwrap()
            .live()
            .count(),
        n
    );
}

#[test]
fn no_channel_and_too_many_jobs_are_told_to_whoever_asked() {
    let mut store = Store::new();
    store.request(TERMINAL, add("memo", "x")).unwrap();
    assert!(store.next().is_some());
    assert_eq!(store.pending_writes(), 1);
    store.refused(Refused::NoChannel);
    assert!(matches!(
        store.take_news(),
        Some(News::Failed {
            why: Why::NoChannel,
            ..
        })
    ));
    assert_eq!(store.pending_writes(), 0);
    // So is a channel that does not take the request for long.
    store.request(TERMINAL, add("memo", "x")).unwrap();
    assert!(store.next().is_some());
    store.refused(Refused::Later);
    assert_eq!(store.take_news(), None);
    store.refused(Refused::Silent);
    assert!(matches!(
        store.take_news(),
        Some(News::Failed {
            why: Why::Silent,
            ..
        })
    ));
    let refused = (0..40).filter_map(|n| store.request(TERMINAL, add(&format!("{n}"), "x")).err());
    assert!(refused.eq([Why::Busy; 24]));
}

fn line(text: &str) -> Option<NoteLine> {
    note_line(&text.chars().collect::<Vec<_>>())
}

#[test]
fn note_lines_say_what_they_ask_for() {
    let job = |text: &str| match line(text) {
        Some(NoteLine::Do(job)) => job,
        other => panic!("{text}: {other:?}"),
    };
    assert_eq!(job("note list"), Job::List);
    assert_eq!(job("  note add memo  buy milk "), add("memo", "buy milk"));
    assert_eq!(
        job("note add \"買い物 リスト\" 牛乳"),
        add("買い物 リスト", "牛乳")
    );
    assert_eq!(job("note show 買い物 リスト"), read("買い物 リスト"));
    assert_eq!(job("note show \"a b\""), read("a b"));
    assert_eq!(
        job("note rm memo"),
        Job::Trash {
            doc: titled("memo")
        }
    );
    assert_eq!(
        job("note rename memo new name"),
        Job::Rename {
            doc: titled("memo"),
            title: "new name".into()
        }
    );
    assert_eq!(job("note purge yes"), Job::Remove { id: None });
    assert_eq!(line("note purge"), Some(NoteLine::AskPurge));
    assert_eq!(line("memo"), Some(NoteLine::Open(None)));
    assert_eq!(
        line("memo \"a b\""),
        Some(NoteLine::Open(Some("a b".into())))
    );
    for usage in [
        "note",
        "note help",
        "note add memo",
        "note show",
        "note rename a",
        "note purge no",
    ] {
        assert_eq!(line(usage), Some(NoteLine::Usage), "{usage}");
    }
    // Everything the usage names is a line that is understood.
    for verb in [
        "list",
        "add a b",
        "show a",
        "rename a b",
        "rm a",
        "restore a",
        "purge",
    ] {
        let word = verb.split(' ').next().unwrap();
        // How it is used, as `使い方: note ...` shows it.
        let forms = format!("note {NOTE_FORMS}");
        assert!(forms.contains(&format!("note {word}")), "{word}");
        assert_ne!(
            line(&format!("note {verb}")),
            Some(NoteLine::Usage),
            "{verb}"
        );
    }
    for other in [
        "",
        "notes list",
        "memory",
        "echo note add x y",
        "storage persist-read note",
    ] {
        assert_eq!(line(other), None, "{other}");
    }
}

#[test]
fn a_shown_note_gives_the_terminal_no_orders() {
    let shown = |text: &str| {
        note_result(
            &News::Text {
                asker: TERMINAL,
                id: 1,
                title: "memo".into(),
                version: 1,
                draft: None,
                text: text.into(),
            },
            None,
        )
    };
    assert_eq!(shown("a\u{1b}[31mb\r\n"), "a\u{fffd}[31mb\u{fffd}\n");
    assert_eq!(shown("日本語\tok"), "日本語\tok\n");
    let long = shown(&"字".repeat(5000));
    assert!(long.ends_with("…あと 9000 バイト。memo \"memo\" で全部を見られます。\n"));
}
