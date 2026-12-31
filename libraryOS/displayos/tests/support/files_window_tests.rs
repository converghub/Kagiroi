//! The window of the files (`ui::files`): what it does with a disk made up
//! here, and that it draws again no more than what has changed.

#[path = "../../src/ui/files/album.rs"]
mod album;
#[path = "../../src/ui/files/art.rs"]
mod art;
#[path = "../../src/ui/files/desk.rs"]
mod desk;
#[path = "../../src/ui/files/field.rs"]
mod field;
#[path = "../../src/ui/files/kinds.rs"]
mod kinds;
#[path = "../../src/ui/files/look.rs"]
mod look;
#[path = "../../src/ui/files/mosaic.rs"]
mod mosaic;
#[path = "../../src/ui/files/paint.rs"]
mod paint;
#[path = "../../src/ui/files/signs.rs"]
mod signs;
#[path = "../../src/ui/files/view.rs"]
mod view;

#[path = "files_signs_tests.rs"]
mod files_signs_tests;

use crate::drivers::keyboard::KeyEvent as Key;
use crate::runtime::files_core::{Ask, Entry, Nature, Told};
use crate::ui::text::vector::VectorFace;
use desk::{Act, Deed, Desk, Keeper, Order, Where, Zone};
use field::{Did, Field};
use kinds::Kind;
use look::Look;
use mosaic::Shows;
use paint::{Painter, Shape};
use std::collections::{BTreeMap, VecDeque};

// ---- A disk that is a list of names.

#[derive(Clone, Debug, PartialEq)]
struct Thing {
    /// What is written in it; a folder has nothing.
    text: Option<&'static str>,
    bytes: u64,
    when_ms: i64,
}

#[derive(Default)]
struct Disk {
    things: BTreeMap<String, Thing>,
    /// What was thrown away: where it lay, and all of it.
    binned: BTreeMap<String, (String, Vec<(String, Thing)>)>,
    next: u32,
    said: VecDeque<(u32, Told)>,
    /// Work is begun and not finished.
    slow: bool,
    /// Every work ends with these words, and nothing is done.
    refuses: Option<&'static str>,
    /// The pictures that were read, and how large.
    pictures: Vec<(String, u32, u32)>,
    /// The texts, and how much of them.
    heads: Vec<(String, usize)>,
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn above(path: &str) -> &str {
    &path[..path.rfind('/').unwrap()]
}

fn name_of(path: &str) -> &str {
    &path[path.rfind('/').unwrap() + 1..]
}

fn lies_below(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with('/'))
}

impl Disk {
    fn new(folders: &[&str], files: &[(&str, u64)]) -> Self {
        let mut disk = Self::default();
        let folder = Thing {
            text: None,
            bytes: 0,
            when_ms: 0,
        };
        disk.things.insert("/home".into(), folder.clone());
        for name in folders {
            disk.things.insert(format!("/home/{name}"), folder.clone());
        }
        for (at, (name, bytes)) in files.iter().enumerate() {
            let file = Thing {
                text: Some("一行目\n二行目\n"),
                bytes: *bytes,
                when_ms: at as i64 * 86_400_000,
            };
            disk.things.insert(format!("/home/{name}"), file);
        }
        disk
    }

    fn inside(&self, folder: &str) -> Vec<&String> {
        self.things
            .keys()
            .filter(|path| lies_below(path, folder) && above(path) == folder)
            .collect()
    }

    fn entry(&self, path: &str, place: &str) -> Entry {
        let thing = &self.things[path];
        let held = self.inside(path);
        let last = held
            .iter()
            .filter(|path| self.things[**path].text.is_some());
        Entry {
            nature: match thing.text {
                None => Nature::Folder,
                Some(_) => Nature::Text,
            },
            bytes: thing.bytes,
            when_ms: thing.when_ms,
            count: held.len() as u32,
            name: name_of(path).into(),
            place: place.into(),
            note: Vec::new(),
            held: last.take(3).map(|path| name_of(path).into()).collect(),
        }
    }

    fn free(&self, path: &str) -> String {
        if !self.things.contains_key(path) {
            return path.into();
        }
        let (stem, end) = match name_of(path).rfind('.') {
            Some(at) if at > 0 => path.split_at(path.len() - name_of(path).len() + at),
            _ => (path, ""),
        };
        (2..)
            .map(|n| format!("{stem} ({n}){end}"))
            .find(|path| !self.things.contains_key(path))
            .unwrap()
    }

    fn whole(&self, path: &str) -> Vec<(String, Thing)> {
        self.things
            .iter()
            .filter(|(own, _)| *own == path || lies_below(own, path))
            .map(|(own, thing)| (own[path.len()..].into(), thing.clone()))
            .collect()
    }

    fn put(&mut self, path: &str, whole: Vec<(String, Thing)>) {
        for (rest, thing) in whole {
            self.things.insert(format!("{path}{rest}"), thing);
        }
    }

    fn take(&mut self, path: &str) -> Vec<(String, Thing)> {
        let whole = self.whole(path);
        for (rest, _) in &whole {
            self.things.remove(&format!("{path}{rest}"));
        }
        whole
    }

    /// Does what is asked; gives what became of what.
    fn work(&mut self, ask: &Ask) -> Option<Vec<(String, String)>> {
        let mut made = Vec::new();
        match ask {
            Ask::Copy(pairs) | Ask::Move(pairs) => {
                for (from, to) in *pairs {
                    let (from, to) = (text(from), self.free(&text(to)));
                    let whole = match ask {
                        Ask::Copy(_) => self.whole(&from),
                        _ => self.take(&from),
                    };
                    self.put(&to, whole);
                    made.push((from, to));
                }
            }
            Ask::Throw { paths, .. } => {
                for path in *paths {
                    let path = text(path);
                    let key = String::from(name_of(&path));
                    let whole = self.take(&path);
                    self.binned.insert(key.clone(), (path.clone(), whole));
                    made.push((path, format!("/home/.Trash-0/files/{key}")));
                }
            }
            Ask::Restore { keys, .. } => {
                for key in *keys {
                    let key = text(key);
                    let (path, whole) = self.binned.remove(&key).unwrap();
                    let to = self.free(&path);
                    self.put(&to, whole);
                    made.push((format!("/home/.Trash-0/files/{key}"), to));
                }
            }
            Ask::Destroy { keys, .. } => {
                for key in *keys {
                    let key = text(key);
                    self.binned.remove(&key).unwrap();
                    made.push((format!("/home/.Trash-0/files/{key}"), String::new()));
                }
            }
            Ask::Rename { path, name } => {
                let path = text(path);
                let to = self.free(&format!("{}/{name}", above(&path)));
                let whole = self.take(&path);
                self.put(&to, whole);
                made.push((path, to));
            }
            Ask::NewFolder { folder, name } => {
                let to = self.free(&format!("{}/{name}", text(folder)));
                let folder = Thing {
                    text: None,
                    bytes: 0,
                    when_ms: 0,
                };
                self.things.insert(to.clone(), folder);
                made.push((String::new(), to));
            }
            _ => return None,
        }
        Some(made)
    }
}

impl Keeper for Disk {
    fn ask(&mut self, ask: &Ask) -> Option<u32> {
        self.next += 1;
        let id = self.next;
        let list = |entries: Vec<Entry>| vec![Told::Entries(entries), Told::End { more: 0 }];
        let works = !matches!(
            ask,
            Ask::List(_)
                | Ask::Bin(_)
                | Ask::Search { .. }
                | Ask::Newest { .. }
                | Ask::Picture { .. }
                | Ask::Head { .. }
                | Ask::Room(_)
                | Ask::Watch(_)
                | Ask::Stop(_)
        );
        let said = match ask {
            _ if works && self.refuses.is_some() => {
                vec![Told::Failed(self.refuses.unwrap().into())]
            }
            _ if works && self.slow => vec![Told::Progress {
                bytes: 40,
                of: 100,
                at: 1,
                many: 3,
                name: b"x".to_vec(),
            }],
            Ask::List(folder) => {
                let folder = text(folder);
                if !self.things.contains_key(&folder) {
                    vec![Told::Failed("そのフォルダーはありません".into())]
                } else {
                    list(
                        self.inside(&folder)
                            .iter()
                            .map(|path| self.entry(path, ""))
                            .collect(),
                    )
                }
            }
            Ask::Bin(_) => list(
                self.binned
                    .iter()
                    .map(|(key, (path, whole))| Entry {
                        nature: match whole[0].1.text {
                            None => Nature::Folder,
                            Some(_) => Nature::Text,
                        },
                        bytes: whole[0].1.bytes,
                        when_ms: 0,
                        count: 0,
                        name: key.as_bytes().to_vec(),
                        place: b"/home/.Trash-0/files".to_vec(),
                        note: format!("{path}\n2026-12-31T10:21:05").into_bytes(),
                        held: Vec::new(),
                    })
                    .collect(),
            ),
            Ask::Search { words, .. } => list(
                self.things
                    .keys()
                    .filter(|path| name_of(path).contains(words))
                    .map(|path| self.entry(path, above(path)))
                    .collect(),
            ),
            Ask::Newest { top, many } => {
                let top = text(top);
                let mut files: Vec<_> = self
                    .things
                    .iter()
                    .filter(|(path, thing)| thing.text.is_some() && lies_below(path, &top))
                    .collect();
                files.sort_by_key(|(_, thing)| -thing.when_ms);
                files.truncate(*many);
                list(
                    files
                        .iter()
                        .map(|(path, _)| self.entry(path, above(path)))
                        .collect(),
                )
            }
            Ask::Picture {
                path, wide, high, ..
            } => {
                self.pictures.push((text(path), *wide, *high));
                let mut rgba = Vec::new();
                for y in 0..*high {
                    for x in 0..*wide {
                        rgba.extend([(x * 255 / wide) as u8, (y * 255 / high) as u8, 160, 255]);
                    }
                }
                vec![Told::Picture {
                    wide: *wide,
                    high: *high,
                    size: (3000, 2000),
                    rgba,
                }]
            }
            Ask::Head { path, most } => {
                let path = text(path);
                let text = self.things.get(&path).and_then(|it| it.text);
                self.heads.push((path, *most));
                match text {
                    Some(text) => vec![Told::Head(text.into())],
                    None => vec![Told::Failed("文書ではありません".into())],
                }
            }
            Ask::Room(_) => vec![Told::Room {
                all: 64_000_000,
                free: 61_000_000,
            }],
            Ask::Watch(_) | Ask::Stop(_) => Vec::new(),
            _ => {
                let made = self.work(ask).unwrap();
                vec![Told::Done {
                    made: made
                        .into_iter()
                        .map(|(from, to)| (from.into_bytes(), to.into_bytes()))
                        .collect(),
                    why: String::new(),
                }]
            }
        };
        self.said.extend(said.into_iter().map(|told| (id, told)));
        Some(id)
    }
}

// ---- The window with it.

/// So long the pictures lie apart here.
const STEP_MS: u64 = 40;

struct Window {
    desk: Desk,
    disk: Disk,
    now: u64,
    size: (i32, i32),
    /// What the window has drawn, when it is to draw.
    pixels: Option<Vec<u32>>,
}

fn dark(scale: i32) -> Look {
    Look {
        ground: [0x0F, 0x0F, 0x11],
        pane: [0x17, 0x17, 0x1A],
        raised: [0x1C, 0x1C, 0x1F],
        ink: [0xED, 0xED, 0xEF],
        soft: [0x93, 0x93, 0x9B],
        line: [255; 3],
        line_strength: 0.075,
        tone: [0x7A, 0xA8, 0xFF],
        bad: [0xD8, 0x44, 0x3C],
        light: false,
        plain: false,
        face: VectorFace::Cantarell,
        scale,
    }
}

impl Window {
    fn with(disk: Disk, size: (i32, i32)) -> Self {
        let mut disk = disk;
        let mut desk = Desk::new(dark(100), b"/home");
        desk.fit(size, dark(100), false);
        desk.met(&mut disk);
        let mut window = Self {
            desk,
            disk,
            now: 1000,
            size,
            pixels: None,
        };
        window.rest();
        window
    }

    fn new() -> Self {
        let disk = Disk::new(
            &["写真", "写真/旅行", "文書"],
            &[
                ("写真/海.jpg", 4_000_000),
                ("写真/山.jpg", 2_000_000),
                ("写真/旅行/駅.jpg", 1_000_000),
                ("文書/手紙.txt", 300),
                ("覚え書き.txt", 200),
                ("家計.csv", 900),
                ("湖.png", 5_000_000),
            ],
        );
        Self::with(disk, (1240, 760))
    }

    /// One picture later. True when something was drawn, or is to be.
    fn step(&mut self) -> bool {
        self.now += STEP_MS;
        while let Some((id, told)) = self.disk.said.pop_front() {
            self.desk.told(id, told, &mut self.disk);
        }
        self.desk.tick(self.now, &mut self.disk);
        if !self.desk.dirty && !self.desk.moving {
            return false;
        }
        self.desk.dirty = false;
        let scene = view::show(&mut self.desk);
        if let Some(pixels) = &mut self.pixels {
            self.desk.painter.draw(scene, pixels);
        }
        self.desk.album.ask(&mut self.disk);
        self.desk.look_again();
        true
    }

    /// Until nothing moves any more and nothing is awaited.
    fn rest(&mut self) {
        let mut quiet = 0;
        for _ in 0..600 {
            quiet = if self.step() { 0 } else { quiet + 1 };
            // Longer than what waits a moment before it asks.
            if quiet > 1000 / STEP_MS {
                return;
            }
        }
        panic!("the window never comes to rest");
    }

    fn at(&self, zone: Zone) -> (i32, i32) {
        let area = self.desk.zones.iter().rev().find(|one| one.1 == zone);
        let area = area.unwrap_or_else(|| panic!("{zone:?} is not there")).0;
        ((area.x0 + area.x1) / 2, (area.y0 + area.y1) / 2)
    }

    fn card(&self, name: &str) -> (i32, i32) {
        let slot = self
            .desk
            .slots
            .iter()
            .find(|slot| slot.stays && &*slot.file.said == name);
        self.at(Zone::Card(
            slot.unwrap_or_else(|| panic!("{name} is not there")).id,
        ))
    }

    fn press(&mut self, at: (i32, i32), clicks: u8, ctrl: bool) {
        self.desk.press(at, clicks, false, ctrl, &mut self.disk);
        self.step();
        self.desk.release(at.0, at.1, &mut self.disk);
        self.step();
    }

    fn click(&mut self, at: (i32, i32)) {
        self.press(at, 1, false);
        self.rest();
    }

    fn open(&mut self, name: &str) {
        let at = self.card(name);
        self.click(at);
    }

    fn pick(&mut self, names: &[&str]) {
        for (one, name) in names.iter().enumerate() {
            let at = self.card(name);
            self.press(at, 1, one > 0);
        }
        self.rest();
    }

    fn key(&mut self, key: Key) {
        self.desk.key(key, false, "", &mut self.disk);
        self.rest();
    }

    fn write(&mut self, text: &str) {
        for ch in text.chars() {
            self.desk.key(Key::Char(ch), false, "", &mut self.disk);
            self.step();
        }
        self.rest();
    }

    fn carry(&mut self, from: (i32, i32), to: (i32, i32), ctrl: bool) {
        self.desk.press(from, 1, false, false, &mut self.disk);
        for step in 1..=6 {
            let way = |a: i32, b: i32| a + (b - a) * step / 6;
            self.desk.drag(way(from.0, to.0), way(from.1, to.1), ctrl);
            self.step();
        }
        self.desk.release(to.0, to.1, &mut self.disk);
        self.rest();
    }

    /// The names on show, in their order.
    fn names(&self) -> Vec<&str> {
        self.desk.files.iter().map(|file| &*file.said).collect()
    }

    fn picked(&self) -> Vec<String> {
        let files = self.desk.picked_files();
        files.iter().map(|file| file.said.to_string()).collect()
    }

    /// What the window last told the person, while it does.
    fn said(&self) -> &str {
        self.desk.toast.as_ref().map_or("", |toast| &toast.text)
    }

    fn has(&self, path: &str) -> bool {
        self.disk.things.contains_key(&format!("/home/{path}"))
    }
}

// ---- What things are called.

#[test]
fn a_name_says_what_kind_of_file_it_is() {
    for (name, nature, kind) in [
        ("海.JPG", Nature::File, Kind::Photo),
        ("朝.mp4", Nature::File, Kind::Film),
        ("家計.csv", Nature::Text, Kind::Table),
        ("main.rs", Nature::Text, Kind::Code),
        ("Makefile", Nature::Text, Kind::Text),
        ("控え.tar.gz", Nature::File, Kind::Pack),
        ("見積もり.pdf", Nature::File, Kind::Paper),
        ("run", Nature::Program, Kind::Program),
        ("何か", Nature::File, Kind::Other),
        ("絵.png", Nature::Folder, Kind::Folder),
        ("絵.png", Nature::Link, Kind::Link),
    ] {
        assert_eq!(Kind::of(name, nature), kind, "{name}");
    }
    assert_eq!(kinds::ending("a.b.txt"), "txt");
    assert_eq!(kinds::ending(".bashrc"), "", "a hidden name has no ending");
}

#[test]
fn sizes_and_days_are_said_as_a_person_does() {
    for (bytes, said) in [
        (0, "0 B"),
        (999, "999 B"),
        (1_000, "1 KB"),
        (999_999, "999 KB"),
        (1_540_000, "1.5 MB"),
        (123_400_000, "123 MB"),
        (2_000_000_000_000, "2.0 TB"),
    ] {
        assert_eq!(kinds::size_said(bytes), said);
    }
    let at = |text: &str| kinds::moment(text).unwrap();
    assert_eq!(at("1970-01-02T00:00:01"), 86_401_000);
    let now = at("2026-12-31T10:20:30");
    for (when, said) in [
        ("2026-12-31T09:05:00", "今日 9:05"),
        ("2026-12-30T23:59:59", "昨日 23:59"),
        ("2026-12-29T10:00:00", "12月29日"),
        ("2026-02-28T10:00:00", "2月28日"),
        ("2024-02-29T10:00:00", "2024年2月29日"),
    ] {
        assert_eq!(kinds::day(at(when), now), said);
    }
    assert_eq!(kinds::moment("昨日"), None);
}

#[test]
fn names_are_ordered_as_a_person_reads_them() {
    let mut names = ["写真 10", "b", "写真 2", "A", "a", "写真 1", "B2"];
    names.sort_by(|a, b| kinds::order(a, b));
    assert_eq!(names, ["A", "a", "b", "B2", "写真 1", "写真 2", "写真 10"]);
}

#[test]
fn a_path_is_in_a_folder_only_below_its_whole_name() {
    assert!(kinds::lies_in(b"/home/a/b", b"/home/a"));
    assert!(kinds::lies_in(b"/home/a", b"/home/a"));
    assert!(!kinds::lies_in(b"/home/sharedx", b"/home/shared"));
    assert_eq!(kinds::parent(b"/home/a"), b"/home");
    assert_eq!(kinds::last(b"/home/a"), b"a");
    // A name need not be text: it is shown as far as it is, and kept whole.
    assert_eq!(kinds::last(b"/home/\xFF.txt"), b"\xFF.txt");
    assert_eq!(kinds::shown(b"\xFF.txt"), "\u{FFFD}.txt");
}

// ---- Where the cards lie.

#[test]
fn cards_fill_the_pane_without_a_hole_and_without_lying_on_each_other() {
    for many in 1..=40 {
        for wide in [340.0, 560.0, 800.0, 906.0, 1500.0] {
            let photos = vec![Shows::Picture; many];
            let mixed: Vec<Shows> = (0..many)
                .map(|at| match at {
                    _ if at < many / 4 => Shows::Folder,
                    _ if at % 3 == 0 => Shows::Other,
                    _ => Shows::Picture,
                })
                .collect();
            for shows in [photos, mixed, vec![Shows::Other; many]] {
                let laid = mosaic::lay(&shows, wide, 700.0);
                assert_eq!(laid.cards.len(), many);
                let mut covered = 0.0;
                for (at, card) in laid.cards.iter().enumerate() {
                    assert!(card.x >= mosaic::PAD - 0.01 && card.y > 0.0);
                    assert!(
                        card.x + card.w <= wide - mosaic::PAD + 0.01,
                        "{many} in {wide}"
                    );
                    assert!(card.y + card.h <= laid.height + 0.01);
                    assert!(card.art > 60.0 && card.art < card.h);
                    covered += (card.w + mosaic::GAP) * (card.h + mosaic::GAP);
                    for other in &laid.cards[..at] {
                        assert!(
                            card.x + card.w <= other.x + 0.01
                                || other.x + other.w <= card.x + 0.01
                                || card.y + card.h <= other.y + 0.01
                                || other.y + other.h <= card.y + 0.01,
                            "{many} in {wide}: {card:?} on {other:?}"
                        );
                    }
                }
                // With the gaps they are all of the pane that is used.
                let whole = (wide - 2.0 * mosaic::PAD + mosaic::GAP) * (laid.height - 8.0);
                assert!(
                    (covered / whole - 1.0).abs() < 0.001,
                    "{many} in {wide}: {covered} of {whole}"
                );
            }
        }
    }
}

// ---- A line that is written.

#[test]
fn a_line_is_written_as_everywhere_else() {
    let mut line = Field::new("海の写真.jpg");
    line.pick(0, 4);
    assert_eq!(line.key(&Key::Char('山'), false), Did::Changed);
    assert_eq!(line.text(), "山.jpg", "what is picked gives way");
    assert_eq!(line.key(&Key::Right, true), Did::Looked);
    assert_eq!(line.key(&Key::Delete, false), Did::Changed);
    assert_eq!(line.text(), "山jpg");
    line.key(&Key::CtrlA, false);
    assert_eq!(line.key(&Key::CtrlC, false), Did::Copied("山jpg".into()));
    assert_eq!(line.key(&Key::CtrlX, false), Did::Copied("山jpg".into()));
    assert!(line.is_empty());
    line.insert(&['a', '\n', 'b']);
    assert_eq!(line.text(), "ab", "a name is one line");
    assert_eq!(line.key(&Key::Enter, false), Did::Entered);
    assert_eq!(line.key(&Key::Esc, false), Did::Left);
    line.insert(&['x'; 400]);
    assert_eq!(line.text().chars().count(), 255);
}

// ---- What the window does.

#[test]
fn a_folder_opens_and_leads_back() {
    let mut window = Window::new();
    assert_eq!(
        window.names(),
        ["写真", "文書", "家計.csv", "湖.png", "覚え書き.txt"],
        "folders first"
    );
    assert_eq!(window.desk.rail.len(), 2);
    assert_eq!(window.desk.room, Some((64_000_000, 61_000_000)));
    window.open("写真");
    assert_eq!(window.names(), ["旅行", "山.jpg", "海.jpg"]);
    window.open("旅行");
    assert_eq!(window.names(), ["駅.jpg"]);
    let crumbs: Vec<String> = window.desk.crumbs().into_iter().map(|one| one.1).collect();
    assert_eq!(crumbs, ["ホーム", "写真", "旅行"]);
    window.key(Key::Backspace);
    assert_eq!(window.names(), ["旅行", "山.jpg", "海.jpg"]);
    let back = window.at(Zone::Back);
    window.click(back);
    assert_eq!(window.names().len(), 5);
    window.key(Key::Backspace);
    assert_eq!(window.names().len(), 5, "nothing lies above home");
    // By the keys alone, too.
    window.key(Key::Home);
    assert_eq!(window.picked(), ["写真"]);
    window.key(Key::Enter);
    assert_eq!(window.names(), ["旅行", "山.jpg", "海.jpg"]);
}

#[test]
fn a_double_click_opens_what_it_is_on_and_nothing_that_comes_after_it() {
    let mut window = Window::new();
    let at = window.card("写真");
    window.press(at, 1, false);
    for _ in 0..3 {
        window.step();
    }
    window.press(at, 2, false);
    window.rest();
    assert_eq!(
        window.names(),
        ["旅行", "山.jpg", "海.jpg"],
        "one folder deeper"
    );
    assert!(window.desk.large.is_none());
    assert!(window.picked().is_empty());
    // On a file it opens the file.
    let at = window.card("海.jpg");
    window.press(at, 1, false);
    window.press(at, 2, false);
    window.rest();
    let large = window.desk.large.as_ref().expect("the file is open");
    assert_eq!(&*large.file.said, "海.jpg");
    // The second press on what closes it does not reach the files behind.
    let at = window.at(Zone::LargeClose);
    window.press(at, 1, false);
    window.press(at, 2, false);
    window.rest();
    assert!(window.desk.large.is_none());
    assert_eq!(window.picked(), ["海.jpg"]);
}

#[test]
fn what_is_copied_is_pasted_and_taken_back() {
    let mut window = Window::new();
    let before = window.disk.things.clone();
    window.pick(&["湖.png", "家計.csv"]);
    assert_eq!(window.picked(), ["家計.csv", "湖.png"]);
    window.key(Key::CtrlC);
    assert!(window.said().starts_with("2個をコピーしました"));
    window.open("文書");
    window.key(Key::CtrlV);
    assert_eq!(window.names(), ["家計.csv", "手紙.txt", "湖.png"]);
    assert_eq!(
        window.picked(),
        ["家計.csv", "湖.png"],
        "what came is picked"
    );
    assert_eq!(window.said(), "2個を「文書」にコピーしました");
    assert!(window.has("湖.png"));
    // Again: a copy beside a copy gets a number.
    window.key(Key::CtrlV);
    assert!(window.has("文書/湖 (2).png"));
    window.key(Key::CtrlZ);
    window.key(Key::CtrlZ);
    assert_eq!(window.disk.things, before);
    assert_eq!(window.said(), "元に戻しました");
}

#[test]
fn what_is_cut_moves_once() {
    let mut window = Window::new();
    let before = window.disk.things.clone();
    window.pick(&["覚え書き.txt"]);
    window.key(Key::CtrlX);
    window.open("写真");
    window.key(Key::CtrlV);
    assert!(window.has("写真/覚え書き.txt") && !window.has("覚え書き.txt"));
    assert_eq!(window.said(), "「覚え書き.txt」を「写真」に移しました");
    let there = window.disk.things.clone();
    window.key(Key::CtrlV);
    assert_eq!(window.disk.things, there, "it was cut once");
    window.key(Key::CtrlZ);
    assert_eq!(window.disk.things, before);
}

#[test]
fn files_carried_to_a_folder_move_there() {
    let mut window = Window::new();
    let before = window.disk.things.clone();
    window.pick(&["湖.png", "家計.csv"]);
    let (from, to) = (window.card("湖.png"), window.card("写真"));
    window.carry(from, to, false);
    assert!(window.has("写真/湖.png") && window.has("写真/家計.csv"));
    assert!(!window.has("湖.png"));
    assert!(window.desk.carry.is_none());
    window.key(Key::CtrlZ);
    assert_eq!(window.disk.things, before);
    // With Ctrl they stay as well.
    let (from, to) = (window.card("湖.png"), window.at(Zone::Rail(1)));
    window.carry(from, to, true);
    assert!(window.has("文書/湖.png") && window.has("湖.png"));
    window.key(Key::CtrlZ);
    // To the bin.
    let (from, to) = (window.card("湖.png"), window.at(Zone::Bin));
    window.carry(from, to, false);
    assert!(!window.has("湖.png") && window.disk.binned.contains_key("湖.png"));
    window.key(Key::CtrlZ);
    assert_eq!(window.disk.things, before);
    // A folder does not go into itself, and nothing goes where it is.
    window.open("写真");
    let (from, to) = (window.card("旅行"), window.at(Zone::Rail(0)));
    window.carry(from, to, false);
    window.key(Key::Backspace);
    let (from, to) = (window.card("写真"), window.at(Zone::Rail(0)));
    window.carry(from, to, false);
    assert_eq!(window.disk.things, before);
}

#[test]
fn a_file_gets_another_name() {
    let mut window = Window::new();
    let before = window.disk.things.clone();
    window.pick(&["湖.png"]);
    window.key(Key::F2);
    let seen = window.desk.rename.as_ref().unwrap().field.seen();
    assert_eq!(seen.picked, 0..1, "the ending stays unless one wants it");
    window.write("朝の湖");
    window.key(Key::Enter);
    assert!(window.has("朝の湖.png"));
    assert_eq!(window.picked(), ["朝の湖.png"]);
    assert_eq!(window.said(), "名前を「朝の湖.png」に変えました");
    window.key(Key::CtrlZ);
    assert_eq!(window.disk.things, before);
    // Left with Esc, or as it was, it keeps its name.
    for key in [Key::Esc, Key::Enter] {
        window.pick(&["湖.png"]);
        window.key(Key::F2);
        if matches!(key, Key::Esc) {
            window.write("朝の湖");
        }
        window.key(key);
        assert_eq!(window.disk.things, before);
    }
    // One the disk refuses goes back to the old name.
    window.disk.refuses = Some("この名前は使えません");
    window.pick(&["湖.png"]);
    window.key(Key::F2);
    window.write("朝の湖");
    window.key(Key::Enter);
    assert_eq!(window.said(), "この名前は使えません");
    assert!(window.names().contains(&"湖.png"));
    assert_eq!(window.picked(), ["湖.png"]);
    window.card("湖.png");
}

#[test]
fn a_name_that_is_taken_is_said_and_the_line_stays() {
    let mut window = Window::new();
    let before = window.disk.things.clone();
    window.pick(&["湖.png"]);
    window.key(Key::F2);
    for (name, said) in [
        ("家計.csv", "「家計.csv」はもうあります"),
        ("夜/昼", "名前に「/」は使えません"),
    ] {
        window.key(Key::CtrlA);
        window.write(name);
        window.key(Key::Enter);
        assert_eq!(window.said(), said);
        assert_eq!(window.desk.rename.as_ref().unwrap().field.text(), name);
        assert_eq!(window.picked(), ["湖.png"]);
        assert_eq!(window.disk.things, before);
    }
    window.key(Key::CtrlA);
    window.write("夜.png");
    window.key(Key::Enter);
    assert!(window.has("夜.png") && window.desk.rename.is_none());
    assert_eq!(window.picked(), ["夜.png"]);
    // A press on another file leaves the line, and the old name stays.
    window.key(Key::F2);
    window.key(Key::CtrlA);
    window.write("家計.csv");
    let other = window.card("覚え書き.txt");
    window.click(other);
    assert!(window.has("夜.png") && window.desk.rename.is_none());
    assert_eq!(window.said(), "「家計.csv」はもうあります");
    assert_eq!(window.picked(), ["覚え書き.txt"]);
}

#[test]
fn the_dots_go_over_from_one_color_to_the_next() {
    let (wide, high) = (240, 160);
    let mut image = crate::pixels::Image::new(wide, high);
    for (at, px) in image.px.iter_mut().enumerate() {
        *px = if at % wide < wide / 2 {
            0x30_50A0
        } else {
            0xF0_C080
        };
    }
    let face = art::Face::new(image);
    let seen: Vec<art::Rgb> = (0..=200)
        .map(|at| face.glow(at as f32 / 200.0, 0.4))
        .collect();
    assert!(
        seen[0]
            .iter()
            .zip(seen[200])
            .any(|(a, b)| a.abs_diff(b) > 80)
    );
    for (at, two) in seen.windows(2).enumerate() {
        let step = (0..3).map(|i| two[0][i].abs_diff(two[1][i])).max();
        assert!(step < Some(30), "{at}: {two:?}");
    }
}

#[test]
fn a_new_folder_is_named_at_once() {
    let mut window = Window::new();
    window.key(Key::CtrlN);
    assert!(window.desk.rename.is_some());
    window.write("旅");
    window.key(Key::Enter);
    assert!(window.has("旅") && !window.has("新しいフォルダー"));
    assert_eq!(window.picked(), ["旅"]);
}

#[test]
fn the_bin_gives_back_what_it_holds_and_asks_before_it_does_not() {
    let mut window = Window::new();
    let before = window.disk.things.clone();
    window.pick(&["湖.png", "家計.csv", "覚え書き.txt"]);
    window.key(Key::Delete);
    assert_eq!(window.names(), ["写真", "文書"]);
    assert_eq!(window.said(), "3個をゴミ箱に入れました");
    assert_eq!(window.desk.binned, 3);
    let bin = window.at(Zone::Bin);
    window.click(bin);
    assert_eq!(window.names(), ["家計.csv", "湖.png", "覚え書き.txt"]);
    // The last ones stand beside it; a press picks one where it is.
    assert_eq!(window.desk.recent.len(), 3);
    let last = window.desk.recent[1].said.to_string();
    let at = window.at(Zone::Recent(1));
    window.click(at);
    assert_eq!(
        (window.picked(), &window.desk.at),
        (vec![last], &Where::Bin)
    );
    window.key(Key::Esc);
    window.pick(&["湖.png"]);
    window.desk.act(Deed::Restore, &mut window.disk);
    window.rest();
    assert!(window.has("湖.png"));
    assert_eq!(window.said(), "「湖.png」をホームに戻しました");
    // What is destroyed is asked about; a "no" leaves it.
    window.pick(&["家計.csv"]);
    window.key(Key::Delete);
    assert_eq!(
        window.desk.question.as_ref().unwrap().text,
        "1個を完全に消しますか？"
    );
    window.key(Key::Esc);
    assert_eq!(window.disk.binned.len(), 2);
    window.key(Key::Delete);
    window.key(Key::Enter);
    assert_eq!(window.disk.binned.len(), 1);
    assert!(!window.desk.toast.as_ref().unwrap().undo);
    // Undo goes on to what was done before.
    window.key(Key::CtrlZ);
    assert!(!window.has("湖.png"), "it is in the bin again");
    window.desk.act(Deed::Empty, &mut window.disk);
    window.rest();
    window.key(Key::Enter);
    assert!(window.disk.binned.is_empty());
    assert_eq!(window.disk.things.len(), before.len() - 3);
}

#[test]
fn what_is_written_is_looked_for() {
    let mut window = Window::new();
    window.write("旅行");
    assert_eq!(window.desk.at, Where::Found("旅行".into()));
    assert_eq!(window.names(), ["旅行"]);
    window.key(Key::Esc);
    assert_eq!(window.desk.at, Where::Folder(b"/home".to_vec()));
    assert_eq!(window.names().len(), 5);
    // From what was found to where it lies.
    window.write("駅");
    window.pick(&["駅.jpg"]);
    window.desk.act(Deed::Show, &mut window.disk);
    window.rest();
    assert_eq!(window.desk.at, Where::Folder("/home/写真/旅行".into()));
    assert_eq!(window.picked(), ["駅.jpg"]);
}

#[test]
fn the_menu_offers_what_can_be_done_there() {
    let mut window = Window::new();
    let deeds = |window: &Window| -> Vec<Deed> {
        let menu = window.desk.menu.as_ref().unwrap();
        let live = menu.rows.iter().filter(|row| row.live);
        live.map(|row| row.deed).collect()
    };
    let at = window.card("湖.png");
    window.desk.menu_at(at.0, at.1, &mut window.disk);
    window.rest();
    assert_eq!(
        window.picked(),
        ["湖.png"],
        "what it was opened on is picked"
    );
    let live = deeds(&window);
    for deed in [Deed::Open, Deed::Copy, Deed::Cut, Deed::Rename, Deed::Throw] {
        assert!(live.contains(&deed), "{deed:?}");
    }
    assert!(!live.contains(&Deed::Restore));
    window.key(Key::Esc);
    assert!(window.desk.menu.is_none());
    // Beside the files: what is for the folder. Nothing was copied yet.
    let pane = window.desk.frame().pane;
    let free = (pane.x0 + 2, pane.y1 - 2);
    window.desk.menu_at(free.0, free.1, &mut window.disk);
    let live = deeds(&window);
    assert!(live.contains(&Deed::NewFolder) && !live.contains(&Deed::Paste));
    window.key(Key::Esc);
    // The order.
    let sort = window.at(Zone::Sort);
    window.click(sort);
    window.desk.act(Deed::Sort(Order::Large), &mut window.disk);
    window.rest();
    let names = window.names();
    assert_eq!(names[2..], ["湖.png", "家計.csv", "覚え書き.txt"]);
}

#[test]
fn a_list_and_the_cards_are_the_same_files() {
    let mut window = Window::new();
    window.pick(&["湖.png"]);
    let list = window.at(Zone::List);
    window.click(list);
    assert!(window.desk.list && window.desk.k == 1.0);
    assert_eq!(window.picked(), ["湖.png"]);
    let first = window.card("写真");
    let second = window.card("文書");
    assert!(
        first.0 == second.0 && first.1 < second.1,
        "one below the other"
    );
    // The row under the pointer is the largest.
    window.desk.hover(second.0, second.1);
    window.rest();
    assert_eq!(window.desk.lens.m, 1.0);
    window.desk.leave();
    window.rest();
    assert_eq!(window.desk.lens.m, 0.0);
    window.key(Key::CtrlL);
    assert_eq!(window.desk.k, 0.0);
}

#[test]
fn the_right_side_shows_what_is_picked() {
    let mut window = Window::new();
    // Of a folder: what lies in it. A press goes there.
    window.key(Key::Home);
    let at = window.at(Zone::Held(0));
    window.click(at);
    assert_eq!(window.desk.at, Where::Folder("/home/写真".into()));
    assert_eq!(window.picked(), ["山.jpg"]);
    // Of several files: their names. A press leaves one out.
    window.key(Key::CtrlA);
    assert_eq!(window.picked().len(), 3);
    let at = window.at(Zone::Picked(1));
    window.click(at);
    assert_eq!(window.picked(), ["旅行", "海.jpg"]);
    // Of a kind: all of it.
    window.key(Key::Esc);
    let at = window.at(Zone::Kind(Kind::Photo));
    window.click(at);
    assert_eq!(window.picked(), ["山.jpg", "海.jpg"]);
}

#[test]
fn a_copy_that_takes_long_says_how_far_it_is_and_can_be_stopped() {
    let mut window = Window::new();
    window.disk.slow = true;
    window.pick(&["湖.png"]);
    window.key(Key::CtrlC);
    window.open("文書");
    window.key(Key::CtrlV);
    let toast = window.desk.toast.as_ref().unwrap();
    assert_eq!(&*toast.text, "1個をコピーしています");
    let (share, id) = toast.share.unwrap();
    assert_eq!(share, 0.4);
    // Its end is said by the disk, also when it was stopped.
    window.disk.said.push_back((
        id,
        Told::Done {
            made: Vec::new(),
            why: "止めました".into(),
        },
    ));
    window.rest();
    assert_eq!(window.said(), "止めました");
}

#[test]
fn a_message_goes_by_itself() {
    let mut window = Window::new();
    window.pick(&["湖.png"]);
    window.desk.key(Key::CtrlC, false, "", &mut window.disk);
    window.step();
    assert!(!window.said().is_empty());
    let next = window.desk.next_ms().unwrap();
    assert!(next > window.now && next <= window.now + 5000);
    window.now = next + 300;
    window.rest();
    assert_eq!(window.said(), "");
}

#[test]
fn a_keeper_that_ends_is_told_of_and_met_again() {
    let mut window = Window::new();
    window.disk.slow = true;
    window.pick(&["湖.png"]);
    window.key(Key::CtrlC);
    window.key(Key::CtrlV);
    // Work that was under way may be half done.
    window.desk.lost("答えがありません", false);
    window.rest();
    assert_eq!(window.said(), "途中で止まりました。答えがありません");
    assert_eq!(window.names().len(), 5, "what is on show stays");
    window.desk.lost("答えがありません", true);
    window.rest();
    assert!(window.names().is_empty());
    let why = window.desk.why.clone().unwrap();
    assert!(why.contains("F5"), "{why}");
    window.disk.slow = false;
    window.desk.met(&mut window.disk);
    window.rest();
    assert_eq!(window.names().len(), 5);
    assert!(window.desk.why.is_none());
}

#[test]
fn a_folder_that_is_gone_gives_way_to_the_one_it_lay_in() {
    let mut window = Window::new();
    window.open("写真");
    window.open("旅行");
    window.disk.take("/home/写真");
    window.desk.told(0, Told::Changed, &mut window.disk);
    window.rest();
    assert_eq!(window.desk.at, Where::Folder(b"/home".to_vec()));
    assert_eq!(
        window.names(),
        ["文書", "家計.csv", "湖.png", "覚え書き.txt"]
    );
}

/// In what sizes each picture was read, by its file.
fn read(window: &mut Window) -> BTreeMap<String, Vec<(u32, u32)>> {
    let mut read = BTreeMap::<_, Vec<_>>::new();
    for (path, wide, high) in core::mem::take(&mut window.disk.pictures) {
        read.entry(path).or_default().push((wide, high));
    }
    read
}

#[test]
fn a_small_picture_is_made_of_the_card_of_its_file() {
    let mut window = Window::new();
    read(&mut window);
    window.open("写真");
    // Beside the cards the same files are listed as the newest ones, they
    // stand for their kind, and they lie in the folder at the top.
    assert!(window.desk.recent.len() > 1);
    let seen = read(&mut window);
    assert!(seen.len() > 1);
    for name in ["山.jpg", "海.jpg"] {
        assert_eq!(seen[&format!("/home/写真/{name}")].len(), 1, "{seen:?}");
    }
    // A few of them picked are made larger, once however many they are.
    window.key(Key::CtrlA);
    window.key(Key::Esc);
    let more = read(&mut window);
    assert!(more.values().all(|sizes| sizes.len() == 1), "{more:?}");
    window.key(Key::CtrlA);
    window.key(Key::Esc);
    assert_eq!(read(&mut window), BTreeMap::new());
}

/// 12-31: cards that were fitted into the window could be scrolled by two
/// pixels.
#[test]
fn a_folder_that_is_seen_whole_is_not_scrolled() {
    let names: Vec<String> = (0..40).map(|one| format!("{one:02}.jpg")).collect();
    let mut whole = 0;
    for many in 1..=names.len() {
        let files: Vec<_> = names[..many].iter().map(|name| (&**name, 9000)).collect();
        let mut window = Window::with(Disk::new(&[], &files), (1240, 760));
        let pane = window.desk.frame().pane.h() as f32;
        let foot = window.desk.slots.iter().map(|slot| slot.to.y + slot.to.h);
        let below = foot.fold(0.0, f32::max) + mosaic::GAP - pane;
        window.desk.wheel(9000.0);
        window.rest();
        if below < 1.0 {
            whole += 1;
            assert_eq!(window.desk.scroll, 0.0, "{many}");
        } else {
            let scroll = window.desk.scroll;
            assert!((scroll - below).abs() < 1.5, "{many}: {scroll} of {below}");
        }
    }
    assert!((12..40).contains(&whole), "{whole}");
}

/// 12-31: while more of a text was read, to show it large, its pictures were
/// gone.
#[test]
fn a_text_keeps_its_pictures_while_more_of_it_is_read() {
    let files = [("短い.txt", 200), ("長い.txt", 900_000)];
    let mut window = Window::with(Disk::new(&[], &files), (1240, 760));
    for (name, bytes) in files {
        let at = window.card(name);
        window.click(at);
        let file = window.desk.picked_files()[0].clone();
        window.desk.press(at, 2, false, false, &mut window.disk);
        window.desk.release(at.0, at.1, &mut window.disk);
        for _ in 0..12 {
            window.step();
            let album = &mut window.desk.album;
            assert!(album.stage(&file, (200, 300)).is_some(), "{name}");
            // How it begins is read at once.
            assert!(matches!(album.text(&file), Some(Ok(_))), "{name}");
        }
        let large = window.desk.large.as_ref().unwrap();
        assert_eq!((large.lines.len(), large.v), (2, 1.0));
        let scene = view::show(&mut window.desk);
        let part = scene.things().iter().any(|thing| {
            matches!(&thing.shape, Shape::Words { text, .. } if text.contains("はじめの 64 KB"))
        });
        assert_eq!(part, bytes > 64_000, "{name}");
        window.key(Key::Esc);
    }
    let read = core::mem::take(&mut window.disk.heads);
    let of = |name: &str| -> Vec<usize> {
        let path = format!("/home/{name}");
        let of = read.iter().filter(|head| head.0 == path);
        of.map(|head| head.1).collect()
    };
    assert_eq!(of("短い.txt"), [3000], "all of it is there already");
    assert_eq!(of("長い.txt"), [3000, 64_000]);
}

#[test]
fn the_folder_at_the_right_keeps_its_size_until_it_is_known_what_it_holds() {
    let mut window = Window::new();
    let high = window.desk.lead;
    assert_eq!(high, window.desk.lead_to);
    let to = Where::Folder("/home/写真".as_bytes().to_vec());
    window.desk.go(to, &mut window.disk);
    view::show(&mut window.desk);
    assert!(window.desk.waiting);
    assert_eq!((window.desk.lead, window.desk.lead_to), (high, high));
    window.rest();
    assert!(!window.desk.waiting);
    assert_eq!(window.desk.lead, window.desk.lead_to);
    assert_ne!(window.desk.lead, high, "there is more room for it here");
}

#[test]
fn a_picture_goes_on_under_the_new_name_of_its_file() {
    let mut window = Window::new();
    window.open("写真");
    window.disk.pictures.clear();
    window.key(Key::Backspace);
    window.open("写真");
    assert_eq!(window.disk.pictures, [], "they are kept");
    let (old, new) = (b"/home/\xE6".to_vec(), b"/home/x".to_vec());
    window.desk.album.moved(&old, &new, false);
    assert!(
        window
            .desk
            .album
            .any("/home/写真/海.jpg".as_bytes())
            .is_some()
    );
    // The folder it lies in gets another name, then a copy.
    let (from, to) = ("/home/写真".as_bytes(), "/home/絵".as_bytes());
    window.desk.album.moved(from, to, false);
    assert!(
        window
            .desk
            .album
            .any("/home/写真/海.jpg".as_bytes())
            .is_none()
    );
    assert!(
        window
            .desk
            .album
            .any("/home/絵/海.jpg".as_bytes())
            .is_some()
    );
    window.desk.album.moved(to, from, true);
    for path in ["/home/写真/海.jpg", "/home/絵/海.jpg"] {
        assert!(window.desk.album.any(path.as_bytes()).is_some(), "{path}");
    }
    // Destroyed: no other picture goes with it.
    window.desk.album.moved(to, b"", false);
    assert!(
        window
            .desk
            .album
            .any("/home/絵/海.jpg".as_bytes())
            .is_none()
    );
    assert!(
        window
            .desk
            .album
            .any("/home/写真/海.jpg".as_bytes())
            .is_some()
    );
}

#[test]
fn the_window_asks_the_desktop_for_what_is_not_its_own() {
    let mut window = Window::new();
    for (zone, act) in [
        (Zone::Shrink, Act::Shrink),
        (Zone::Grow, Act::Grow),
        (Zone::Close, Act::Close),
    ] {
        let at = window.at(zone);
        window.click(at);
        assert_eq!(std::mem::take(&mut window.desk.acts), [act]);
    }
    // The header is carried with the window, and a double click fills the
    // screen.
    let head = (window.size.0 / 2 - 60, 10);
    assert_eq!(window.desk.zone_at(head.0, head.1), Zone::Head);
    window.carry(head, (head.0 + 30, head.1 + 30), false);
    assert_eq!(std::mem::take(&mut window.desk.acts), [Act::Carry]);
    window.press(head, 1, false);
    window.press(head, 2, false);
    assert_eq!(std::mem::take(&mut window.desk.acts), [Act::Grow]);
}

#[test]
fn a_small_window_keeps_its_files() {
    for size in [(420, 320), (680, 420), (1000, 300), (2000, 1400)] {
        let mut window = Window::with(Window::new().disk, size);
        assert_eq!(window.names().len(), 5);
        assert_eq!(window.desk.has_rail(), size.0 >= 660, "{size:?}");
        assert_eq!(window.desk.has_side(), size.0 >= 960, "{size:?}");
        window.key(Key::CtrlA);
        window.key(Key::CtrlL);
        window.key(Key::End);
        let place = window.desk.slots.last().unwrap().at;
        let pane = window.desk.frame().pane;
        assert!(place.y + place.h - window.desk.scroll <= pane.h() as f32 + 1.0);
        window.key(Key::Enter);
        assert!(window.desk.large.is_some());
        window.key(Key::Esc);
    }
}

// ---- What it looks like.

#[test]
fn only_what_changed_is_drawn_again_and_all_of_that() {
    let mut window = Window::with(Window::new().disk, (1000, 520));
    let (w, h) = window.size;
    window.pixels = Some(vec![0; (w * h) as usize]);
    window.desk.painter.forget();
    window.desk.dirty = true;
    let same = |window: &mut Window, when: &str| {
        let scene = view::show(&mut window.desk);
        window
            .desk
            .painter
            .draw(scene, window.pixels.as_mut().unwrap());
        let scene = view::show(&mut window.desk);
        let mut whole = vec![0; (w * h) as usize];
        Painter::default().draw(scene, &mut whole);
        // A piece of the window has its own corner, so that what lies between
        // two points may be rounded the other way.
        let near = |a: u32, b: u32| {
            let (a, b) = (a.to_le_bytes(), b.to_le_bytes());
            (0..4).all(|at| a[at].abs_diff(b[at]) <= 1)
        };
        for (at, (a, b)) in whole
            .iter()
            .zip(window.pixels.as_ref().unwrap())
            .enumerate()
        {
            let at = (at as i32 % w, at as i32 / w);
            assert!(near(*a, *b), "{when}: {at:?} is {b:08x}, not {a:08x}");
        }
        // Nothing is left to be drawn.
        let scene = view::show(&mut window.desk);
        let pixels = window.pixels.as_mut().unwrap();
        assert!(window.desk.painter.draw(scene, pixels).is_empty(), "{when}");
    };
    window.rest();
    same(&mut window, "at first");
    let at = window.card("湖.png");
    window.desk.hover(at.0, at.1);
    window.rest();
    same(&mut window, "with the pointer on a card");
    window.pick(&["湖.png", "家計.csv"]);
    same(&mut window, "with two picked");
    // In the middle of a motion, too.
    let list = window.at(Zone::List);
    window.press(list, 1, false);
    window.step();
    window.step();
    same(&mut window, "on the way to a list");
    window.rest();
    same(&mut window, "as a list");
    window.key(Key::Esc);
    let at = window.card("文書");
    window.desk.hover(at.0, at.1);
    window.rest();
    same(&mut window, "under the lens");
    window.key(Key::CtrlF);
    window.write("旅");
    same(&mut window, "with something found");
    window.key(Key::Esc);
    let at = window.card("湖.png");
    window.press(at, 1, false);
    window.press(at, 2, false);
    window.rest();
    same(&mut window, "with a large picture");
    window.key(Key::Esc);
    window.desk.menu_at(at.0, at.1, &mut window.disk);
    window.rest();
    same(&mut window, "with a menu");
}
