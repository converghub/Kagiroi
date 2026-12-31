//! The keeper of the person's files, started as the desktop starts it and asked
//! over a socket: what lies in a folder, copies, moves, the bin, names and
//! searches. Its pictures need the libraries of the guest and are looked at
//! there.

use crate::files_core::{
    Ask, Entry, Garbled, Heard, Name, Nature, Told, given_up, start, start_with,
};
use abi::withheld::{self, Place};
use libos_common::app_net_grant::dawn_run::slim;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

/// A keeper at work on a folder that is there for one test.
struct Keeper {
    child: Child,
    desk: Option<UnixStream>,
    heard: Heard,
    next: u32,
    top: PathBuf,
}

/// What the keeper is started with. The system of these tests knows no
/// limits: it says it has taken them.
fn first_words() -> String {
    let first = slim(include_str!("../../src/runtime/files_start.py"));
    let call = "ctypes.CDLL(None).syscall(*give)";
    assert_eq!(first.matches(call).count(), 1);
    first.replace(call, "bits")
}

/// The connection of the keeper that was started, which has 20 seconds.
fn met(listener: &UnixListener, child: &mut Child) -> UnixStream {
    listener.set_nonblocking(true).unwrap();
    let since = Instant::now();
    loop {
        if let Ok((desk, _)) = listener.accept() {
            desk.set_nonblocking(false).unwrap();
            return desk;
        }
        if let Some(end) = child.try_wait().unwrap() {
            panic!("the keeper ended before it connected: {end}");
        }
        assert!(
            since.elapsed() < Duration::from_secs(20),
            "no keeper connected"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl Keeper {
    fn new(test: &str) -> Self {
        let around = std::env::temp_dir().join(format!("files-{}-{test}", std::process::id()));
        let _ = fs::remove_dir_all(&around);
        let top = around.join("home");
        fs::create_dir_all(&top).expect("a folder");
        let socket = around.join("s");
        let first = first_words();
        let (args, handed) = start_with(&first, socket.to_str().unwrap(), 540).expect("a start");
        let listener = UnixListener::bind(&socket).expect("a socket");
        let mut child = Command::new("python3")
            .args(["-I", "-S", "-B", "-c"])
            .args(&args)
            .stdin(Stdio::null())
            .spawn()
            .expect("python3");
        let mut desk = met(&listener, &mut child);
        desk.write_all(&handed).expect("its text");
        desk.set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        Self {
            child,
            desk: Some(desk),
            heard: Heard::default(),
            next: 0,
            top,
        }
    }

    fn say(&mut self, ask: &Ask) -> u32 {
        self.next += 1;
        let frame = ask.frame(self.next);
        self.desk.as_mut().unwrap().write_all(&frame).unwrap();
        self.next
    }

    /// The next thing it says, whatever it answers.
    fn hears(&mut self) -> (u32, Told) {
        loop {
            if let Some(told) = self.heard.next().expect("frames") {
                return told;
            }
            let mut piece = [0; 4096];
            let n = self.desk.as_mut().unwrap().read(&mut piece).expect("more");
            assert!(n > 0, "the keeper is gone");
            self.heard.push(&piece[..n]).unwrap();
        }
    }

    /// All it says to `ask`: its last word, and the entries before.
    fn ask(&mut self, ask: &Ask) -> (Vec<Entry>, Told) {
        let id = self.say(ask);
        let mut entries = Vec::new();
        loop {
            let (of, told) = self.hears();
            assert_eq!(of, id, "{told:?}");
            match told {
                Told::Entries(more) => entries.extend(more),
                Told::Progress { .. } => {}
                last => {
                    entries.sort_by(|a, b| a.name.cmp(&b.name));
                    return (entries, last);
                }
            }
        }
    }

    /// The names that came of a request, below the top folder, and why there
    /// are no more.
    fn done(&mut self, ask: &Ask) -> (Vec<(String, String)>, String) {
        let top = self.top.clone();
        let short = |name: &Name| {
            let name = String::from_utf8(name.clone()).unwrap();
            let below = name.strip_prefix(top.to_str().unwrap());
            below.map_or(name.clone(), |rest| rest.trim_start_matches('/').into())
        };
        match self.ask(ask).1 {
            Told::Done { made, why } => (
                made.iter()
                    .map(|(from, to)| (short(from), short(to)))
                    .collect(),
                why,
            ),
            Told::Failed(why) => (Vec::new(), why),
            other => panic!("{other:?}"),
        }
    }

    fn path(&self, name: &str) -> Name {
        name_of(&self.top.join(name))
    }

    fn write(&self, name: &str, what: &[u8]) {
        let path = self.top.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, what).unwrap();
    }

    fn read(&self, name: &str) -> Vec<u8> {
        fs::read(self.top.join(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
    }

    /// Every name below the top folder, the hidden ones too.
    fn all(&self) -> Vec<String> {
        fn below(folder: &Path, top: &Path, out: &mut Vec<String>) {
            for one in fs::read_dir(folder).unwrap() {
                let path = one.unwrap().path();
                out.push(path.strip_prefix(top).unwrap().to_str().unwrap().into());
                if path.is_dir() && !path.is_symlink() {
                    below(&path, top, out);
                }
            }
        }
        let mut out = Vec::new();
        below(&self.top, &self.top, &mut out);
        out.sort();
        out
    }

    /// Hangs up, and waits for what the keeper still does.
    fn leaves(&mut self) {
        self.desk = None;
        assert!(self.child.wait().expect("its end").success());
    }
}

impl Drop for Keeper {
    fn drop(&mut self) {
        self.desk = None;
        if std::thread::panicking() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(self.top.parent().unwrap());
    }
}

fn name_of(path: &Path) -> Name {
    path.as_os_str().as_bytes().to_vec()
}

fn pair(from: &str, to: &str) -> (String, String) {
    (from.into(), to.into())
}

#[test]
fn the_keeper_reaches_the_persons_files_and_nothing_else() {
    let bits: u32 = given_up().parse().unwrap();
    assert_eq!(Place::Home.admits(bits, true), Ok(()));
    for place in [Place::Tmp, Place::Work] {
        assert!(place.admits(bits, false).is_err(), "{place:?}");
    }
    assert!(Place::System.admits(bits, true).is_err());
    // Nor what the programs keep for themselves among those files.
    assert_eq!(bits & withheld::OWN, withheld::OWN);
}

#[test]
fn the_start_fits_its_arguments_and_names_the_text_it_will_run() {
    let (args, handed) = start("/run/user/0/kagi-run", 540).unwrap();
    let all: usize = args.iter().map(|arg| arg.len() + 1).sum();
    assert!(all < 2048, "{all} bytes of arguments");
    assert_eq!(
        args[args.len() - 4..args.len() - 2],
        ["/run/user/0/kagi-run", &format!("={}", given_up())]
    );
    assert_eq!(args[args.len() - 2].len(), 65);
    assert_eq!(args.last().unwrap(), "=540");
    assert_eq!(
        handed.len() - 4,
        u32::from_le_bytes(handed[..4].try_into().unwrap()) as usize
    );
    // What it does with another text than that.
    let around = std::env::temp_dir().join(format!("files-{}-other", std::process::id()));
    fs::create_dir_all(&around).unwrap();
    let socket = around.join("s");
    let first = first_words();
    let (args, _) = start_with(&first, socket.to_str().unwrap(), 0).unwrap();
    let listener = UnixListener::bind(&socket).unwrap();
    let mut child = Command::new("python3")
        .args(["-I", "-S", "-B", "-c"])
        .args(&args)
        .spawn()
        .expect("python3");
    let other = b"open('/nowhere', 'w')";
    let mut desk = met(&listener, &mut child);
    desk.write_all(&(other.len() as u32).to_le_bytes()).unwrap();
    desk.write_all(other).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(2));
    let _ = fs::remove_dir_all(&around);
}

#[test]
fn a_folder_tells_what_lies_in_it_and_a_folder_in_it_its_last_files() {
    let mut keeper = Keeper::new("list");
    keeper.write("写真/一.JPG", b"1");
    keeper.write("写真/二.png", b"22");
    keeper.write("写真/三.jpg", b"333");
    keeper.write("写真/四.jpg", b"4444");
    keeper.write("写真/.隠れた物", b"");
    keeper.write("メモ.txt", "買う物\n牛乳\n".as_bytes());
    keeper.write("道具", b"#!/bin/sh\n");
    keeper.write("何か", &[0, 1, 2]);
    keeper.write(".設定", b"");
    std::os::unix::fs::symlink("メモ.txt", keeper.top.join("別の名前")).unwrap();
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for (at, name) in ["二.png", "四.jpg", "一.JPG", "三.jpg"].iter().enumerate() {
        let file = fs::File::open(keeper.top.join("写真").join(name)).unwrap();
        file.set_modified(old + Duration::from_secs(at as u64))
            .unwrap();
    }
    let top = keeper.path("");
    let top = &top[..top.len() - 1];
    let (entries, last) = keeper.ask(&Ask::List(top));
    assert_eq!(last, Told::End { more: 0 });
    let said: Vec<(&str, Nature, u64, u32)> = entries
        .iter()
        .map(|one| {
            let name = std::str::from_utf8(&one.name).unwrap();
            let bytes = if one.nature == Nature::Folder {
                0
            } else {
                one.bytes
            };
            (name, one.nature, bytes, one.count)
        })
        .collect();
    assert_eq!(
        said,
        [
            ("メモ.txt", Nature::Text, 17, 0),
            ("何か", Nature::File, 3, 0),
            ("写真", Nature::Folder, 0, 4),
            ("別の名前", Nature::Link, entries[3].bytes, 0),
            ("道具", Nature::Program, 10, 0),
        ]
    );
    assert_eq!(entries[3].note, "メモ.txt".as_bytes());
    let pictures = ["三.jpg", "一.JPG", "四.jpg"].map(|name| name.as_bytes().to_vec());
    assert_eq!(entries[2].held, pictures);
    // Without three pictures other files are told too, and no folder is.
    for (at, name) in ["b.md", "a.txt", "c.png"].iter().enumerate() {
        keeper.write(&format!("箱/{name}"), b"x");
        let file = fs::File::open(keeper.top.join("箱").join(name)).unwrap();
        file.set_modified(old + Duration::from_secs(9 - at as u64))
            .unwrap();
    }
    keeper.write("箱/中/d.jpg", b"");
    let (entries, _) = keeper.ask(&Ask::List(top));
    let chest = entries.iter().find(|one| one.name == "箱".as_bytes());
    let files = ["c.png", "b.md", "a.txt"].map(|name| name.as_bytes().to_vec());
    assert_eq!(
        (&chest.unwrap().held[..], chest.unwrap().count),
        (&files[..], 4)
    );
    let (inside, _) = keeper.ask(&Ask::List(&keeper.path("写真")));
    assert_eq!(inside.len(), 4);
    assert!(inside.iter().any(|one| one.when_ms == 1_700_000_003_000));
    let (_, gone) = keeper.ask(&Ask::List(&keeper.path("ない")));
    assert_eq!(gone, Told::Failed("もうそこにありません".into()));
    let (_, text) = keeper.ask(&Ask::Head {
        path: &keeper.path("メモ.txt"),
        most: 8,
    });
    assert_eq!(
        text,
        Told::Head("買う".into()),
        "a letter is not cut in two"
    );
    let (_, none) = keeper.ask(&Ask::Head {
        path: &keeper.path("何か"),
        most: 8,
    });
    assert_eq!(none, Told::Failed("文字として読めません".into()));
    let (_, room) = keeper.ask(&Ask::Room(top));
    assert!(matches!(room, Told::Room { all, free } if 0 < free && free < all));
}

#[test]
fn a_copy_is_whole_or_not_there_and_never_takes_a_name() {
    let mut keeper = Keeper::new("copy");
    keeper.write("a.tar.gz", b"packed");
    keeper.write("箱/中/x", b"deep");
    keeper.write("箱/y", &vec![7; 3_000_000]);
    keeper.write("v1.2/z", b"");
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    let file = fs::File::open(keeper.top.join("箱/y")).unwrap();
    file.set_modified(old).unwrap();
    let here = |keeper: &Keeper, name: &str| (keeper.path(name), keeper.path(name));
    let twice = [
        here(&keeper, "a.tar.gz"),
        here(&keeper, "箱"),
        here(&keeper, "v1.2"),
    ];
    let (made, why) = keeper.done(&Ask::Copy(&twice));
    assert_eq!(why, "");
    assert_eq!(
        made,
        [
            pair("a.tar.gz", "a (2).tar.gz"),
            pair("箱", "箱 (2)"),
            pair("v1.2", "v1.2 (2)"),
        ]
    );
    let again = [(keeper.path("a (2).tar.gz"), keeper.path("a (2).tar.gz"))];
    let (made, _) = keeper.done(&Ask::Copy(&again));
    assert_eq!(made, [pair("a (2).tar.gz", "a (3).tar.gz")]);
    assert_eq!(keeper.read("箱 (2)/中/x"), b"deep");
    assert_eq!(keeper.read("箱 (2)/y").len(), 3_000_000);
    let when = fs::metadata(keeper.top.join("箱 (2)/y")).unwrap();
    assert_eq!(when.modified().unwrap(), old);
    // A folder has no room in itself, and what was asked before it is done.
    let within = [
        (keeper.path("a.tar.gz"), keeper.path("箱/a.tar.gz")),
        (keeper.path("箱"), keeper.path("箱/中/箱")),
        (keeper.path("v1.2"), keeper.path("箱/v1.2")),
    ];
    let (made, why) = keeper.done(&Ask::Copy(&within));
    assert_eq!(made, [pair("a.tar.gz", "箱/a.tar.gz")]);
    assert_eq!(why, "「箱」を、その中には入れられません");
    // One that cannot go on leaves nothing behind.
    let missing = [(keeper.path("ない"), keeper.path("箱/ない"))];
    let (made, why) = keeper.done(&Ask::Copy(&missing));
    assert_eq!((made.len(), why.as_str()), (0, "もうそこにありません"));
    assert!(!keeper.all().iter().any(|name| name.contains(".half")));
}

#[test]
fn a_long_copy_is_heard_of_stopped_and_done_to_its_end_without_a_window() {
    let mut keeper = Keeper::new("long");
    keeper.write("大きい", &vec![1; 40 << 20]);
    let to = |keeper: &Keeper, name: &str| [(keeper.path("大きい"), keeper.path(name))];
    let asked = to(&keeper, "一つ目");
    let id = keeper.say(&Ask::Copy(&asked));
    let (of, first) = keeper.hears();
    assert_eq!(of, id);
    let Told::Progress {
        bytes,
        of,
        at,
        many,
        name,
    } = first
    else {
        panic!("{first:?}");
    };
    assert!(bytes > 0 && bytes < of && of == 40 << 20);
    assert_eq!((at, many, name), (0, 1, "一つ目".into()));
    // What is asked meanwhile does not wait for it.
    let other = keeper.path("");
    let listed = keeper.say(&Ask::List(&other[..other.len() - 1]));
    keeper.say(&Ask::Stop(id));
    let mut said = Vec::new();
    loop {
        let (of, told) = keeper.hears();
        if of == listed && matches!(told, Told::End { .. }) {
            said.push("listed");
        }
        if let (true, Told::Done { made, why }) = (of == id, told) {
            assert_eq!((made.len(), why.as_str()), (0, "止めました"));
            said.push("stopped");
        }
        if said.len() == 2 {
            break;
        }
    }
    assert_eq!(keeper.all(), ["大きい"]);
    let asked = to(&keeper, "二つ目");
    keeper.say(&Ask::Copy(&asked));
    keeper.hears();
    keeper.leaves();
    assert_eq!(keeper.all(), ["二つ目", "大きい"]);
    assert_eq!(keeper.read("二つ目").len(), 40 << 20);
}

#[test]
fn a_move_goes_back_the_way_it_came() {
    let mut keeper = Keeper::new("move");
    keeper.write("a", b"one");
    keeper.write("箱/a", b"other");
    let there = [(keeper.path("a"), keeper.path("箱/a"))];
    let (made, why) = keeper.done(&Ask::Move(&there));
    assert_eq!((made, why.as_str()), (vec![pair("a", "箱/a (2)")], ""));
    assert_eq!(keeper.read("箱/a"), b"other");
    let back = [(keeper.path("箱/a (2)"), keeper.path("a"))];
    let (made, _) = keeper.done(&Ask::Move(&back));
    assert_eq!(made, [pair("箱/a (2)", "a")]);
    assert_eq!(keeper.read("a"), b"one");
    let same = [(keeper.path("a"), keeper.path("a"))];
    assert_eq!(keeper.done(&Ask::Move(&same)), (vec![], String::new()));
    let within = [(keeper.path("箱"), keeper.path("箱/箱"))];
    assert_eq!(
        keeper.done(&Ask::Move(&within)).1,
        "「箱」を、その中には入れられません"
    );
    assert_eq!(keeper.all(), ["a", "箱", "箱/a"]);
}

#[test]
fn what_is_thrown_away_lies_in_the_bin_with_its_place_until_it_is_taken_out() {
    let mut keeper = Keeper::new("bin");
    keeper.write("絵/100% 本物.txt", b"first");
    keeper.write("100% 本物.txt", b"second");
    let top = name_of(&keeper.top);
    let both = [
        keeper.path("絵/100% 本物.txt"),
        keeper.path("100% 本物.txt"),
    ];
    let (made, why) = keeper.done(&Ask::Throw {
        top: &top,
        paths: &both,
    });
    assert_eq!(why, "");
    assert_eq!(
        made,
        [
            pair("絵/100% 本物.txt", ".Trash-0/files/100% 本物.txt"),
            pair("100% 本物.txt", ".Trash-0/files/100% 本物 (2).txt"),
        ]
    );
    let note = keeper.read(".Trash-0/info/100% 本物.txt.trashinfo");
    let note = String::from_utf8(note).unwrap();
    assert!(
        note.starts_with("[Trash Info]\nPath=%E7%B5%B5/100%25%20%E6%9C%AC"),
        "{note}"
    );
    let (entries, last) = keeper.ask(&Ask::Bin(&top));
    assert_eq!((entries.len(), last), (2, Told::End { more: 0 }));
    let told: Vec<String> = entries
        .iter()
        .map(|one| String::from_utf8(one.note.clone()).unwrap())
        .collect();
    let (from, when) = told[1].split_once('\n').unwrap();
    assert!(from.ends_with("/home/絵/100% 本物.txt"), "{from}");
    assert_eq!((when.len(), &when[4..5], &when[10..11]), (19, "-", "T"));
    // Back to where it came from; where that folder is gone, to the top.
    fs::remove_dir(keeper.top.join("絵")).unwrap();
    keeper.write("100% 本物.txt", b"third");
    let keys: Vec<Name> = entries.iter().map(|one| one.name.clone()).collect();
    let (made, _) = keeper.done(&Ask::Restore {
        top: &top,
        keys: &keys,
    });
    assert_eq!(made[0].1, "100% 本物 (2).txt");
    assert_eq!(made[1].1, "100% 本物 (3).txt");
    assert_eq!(keeper.read("100% 本物 (3).txt"), b"first");
    // For good.
    keeper.write("絵/中/x", b"");
    let one = [keeper.path("絵")];
    keeper.done(&Ask::Throw {
        top: &top,
        paths: &one,
    });
    let keys = ["絵".as_bytes().to_vec()];
    let (made, why) = keeper.done(&Ask::Destroy {
        top: &top,
        keys: &keys,
    });
    assert_eq!((made.len(), why.as_str()), (1, ""));
    let left = keeper.all();
    assert_eq!(left.len(), 6, "{left:?}");
    assert_eq!(keeper.ask(&Ask::Bin(&top)).0, []);
    // A note that would lead out of the disk is not believed.
    keeper.write(".Trash-0/files/k", b"");
    keeper.write(".Trash-0/info/k.trashinfo", b"[Trash Info]\nPath=../../k\n");
    let keys = [b"k".to_vec()];
    let (made, _) = keeper.done(&Ask::Restore {
        top: &top,
        keys: &keys,
    });
    assert_eq!(made, [pair(".Trash-0/files/k", "k")]);
}

#[test]
fn names_that_would_lose_something_are_refused() {
    let mut keeper = Keeper::new("names");
    keeper.write("a.txt", b"a");
    keeper.write("b.txt", b"b");
    let a = keeper.path("a.txt");
    let long = "長".repeat(86);
    for (name, why) in [
        ("b.txt", "「b.txt」はもうあります"),
        ("", "その名前は使えません"),
        (" ", "その名前は使えません"),
        ("x/y", "その名前は使えません"),
        (".x", "「.」で始まる名前は、ここに出なくなります"),
        (long.as_str(), "名前が長すぎます"),
    ] {
        let (made, said) = keeper.done(&Ask::Rename { path: &a, name });
        assert_eq!((made.len(), said.as_str()), (0, why), "{name:?}");
    }
    let (made, _) = keeper.done(&Ask::Rename {
        path: &a,
        name: "日記 12-31.txt",
    });
    assert_eq!(made, [pair("a.txt", "日記 12-31.txt")]);
    let top = name_of(&keeper.top);
    for wanted in ["新しいフォルダー", "新しいフォルダー (2)"] {
        let (made, _) = keeper.done(&Ask::NewFolder {
            folder: &top,
            name: "新しいフォルダー",
        });
        assert_eq!(made, [pair("", wanted)]);
    }
    assert_eq!(keeper.read("b.txt"), b"b");
}

#[test]
fn a_search_finds_names_first_written_words_too_and_ends() {
    let mut keeper = Keeper::new("search");
    keeper.write(
        "旅行/ホテルの予約.txt",
        "十二月、京都\n鴨川の宿\n".as_bytes(),
    );
    keeper.write("旅行/京都.jpg", b"");
    keeper.write("旅行/.京都", b"");
    keeper.write("ＫＹＯＴＯ/x", b"");
    let top = name_of(&keeper.top);
    let mut finds = |words: &str| -> Vec<(String, String)> {
        let (found, last) = keeper.ask(&Ask::Search { top: &top, words });
        assert_eq!(last, Told::End { more: 0 });
        found
            .iter()
            .map(|one| {
                assert!(!one.place.is_empty());
                let text = |bytes: &Name| String::from_utf8(bytes.clone()).unwrap();
                (text(&one.name), text(&one.note))
            })
            .collect()
    };
    assert_eq!(finds("kyoto"), [pair("ＫＹＯＴＯ", "")]);
    assert_eq!(
        finds("京都"),
        [
            pair("ホテルの予約.txt", "十二月、京都"),
            pair("京都.jpg", "")
        ]
    );
    assert_eq!(finds("ホテル 鴨川"), [pair("ホテルの予約.txt", "鴨川の宿")]);
    assert_eq!(finds("ﾎﾃﾙ"), [pair("ホテルの予約.txt", "")]);
    assert_eq!(finds("大阪"), []);
    assert_eq!(finds("  "), []);
}

#[test]
fn the_newest_files_are_found_wherever_they_lie() {
    let mut keeper = Keeper::new("newest");
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for (at, name) in ["a", "箱/b", "箱/中/c", "箱/中/.d", "e"].iter().enumerate() {
        keeper.write(name, b"");
        let file = fs::File::open(keeper.top.join(name)).unwrap();
        file.set_modified(old + Duration::from_secs(at as u64))
            .unwrap();
    }
    let top = name_of(&keeper.top);
    let (id, mut names) = (keeper.say(&Ask::Newest { top: &top, many: 3 }), Vec::new());
    loop {
        let (of, told) = keeper.hears();
        assert_eq!(of, id);
        let Told::Entries(entries) = told else {
            assert_eq!(told, Told::End { more: 0 });
            break;
        };
        names.extend(entries.into_iter().map(|one| (one.place, one.name)));
    }
    let wanted = [("", "e"), ("/箱/中", "c"), ("/箱", "b")].map(|(place, name)| {
        let mut path = top.clone();
        path.extend_from_slice(place.as_bytes());
        (path, name.as_bytes().to_vec())
    });
    assert_eq!(names, wanted);
}

#[test]
fn an_answer_is_read_however_it_is_cut_and_nothing_else_is() {
    let frame = |letter: u8, id: u32, fields: &[&[u8]]| {
        let mut body = vec![letter];
        body.extend(id.to_le_bytes());
        for field in fields {
            body.extend((field.len() as u32).to_le_bytes());
            body.extend(*field);
        }
        let mut out = (body.len() as u32).to_le_bytes().to_vec();
        out.extend(body);
        out
    };
    // A name no text can hold stays what it is.
    let odd: &[u8] = &[b'a', 0xFF, b'/'];
    let mut bytes = frame(
        b'l',
        7,
        &[b"d 4096 -5 2", &odd[..2], b"", b"", b"x.png/y.png"],
    );
    bytes.extend(frame(b't', 8, &[b"2 1 40 20", &[1, 2, 3, 4, 5, 6, 7, 8]]));
    bytes.extend(frame(
        b'd',
        9,
        &["空きが足りません".as_bytes(), b"/a", b"/b"],
    ));
    let wanted = [
        (
            7,
            Told::Entries(vec![Entry {
                nature: Nature::Folder,
                bytes: 4096,
                when_ms: -5,
                count: 2,
                name: vec![b'a', 0xFF],
                place: vec![],
                note: vec![],
                held: vec![b"x.png".to_vec(), b"y.png".to_vec()],
            }]),
        ),
        (
            8,
            Told::Picture {
                wide: 2,
                high: 1,
                size: (40, 20),
                rgba: vec![1, 2, 3, 4, 5, 6, 7, 8],
            },
        ),
        (
            9,
            Told::Done {
                made: vec![(b"/a".to_vec(), b"/b".to_vec())],
                why: "空きが足りません".into(),
            },
        ),
    ];
    for piece in [1, 3, 10, 64, bytes.len()] {
        let (mut heard, mut said) = (Heard::default(), Vec::new());
        for part in bytes.chunks(piece) {
            heard.push(part).unwrap();
            while let Some(told) = heard.next().unwrap() {
                said.push(told);
            }
        }
        assert_eq!(said, wanted, "in pieces of {piece}");
    }
    for wrong in [
        frame(b'?', 1, &[]),
        frame(b'l', 1, &[b"d 1 1 1", b"a"]),
        frame(b'l', 1, &[b"d 1 1", b"a", b"", b"", b""]),
        frame(b't', 1, &[b"2 2 1 1", &[0; 8]]),
        frame(b't', 1, &[b"99999999999 9999999999 1 1", &[0; 8]]),
        frame(b'z', 1, &[]),
        vec![0, 0, 0, 0, 0],
        vec![255, 255, 255, 255, 0],
    ] {
        let mut heard = Heard::default();
        heard.push(&wrong).unwrap();
        assert_eq!(heard.next(), Err(Garbled), "{wrong:?}");
    }
}
