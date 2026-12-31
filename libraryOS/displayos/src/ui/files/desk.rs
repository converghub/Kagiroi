//! What the window does: the folder it shows, what is picked in it, and what
//! becomes of a press or a key. The disk is asked through `Keeper`; what is
//! seen of all this is put together in `view`.

use super::album::Album;
use super::art;
use super::field::{Did, Field};
use super::kinds::{self, File, Kind};
use super::look::Look;
use super::mosaic::{self, Card, Shows};
use super::paint::{Area, Painter};
use super::signs::Sign;
use super::view::{self, Written};
use crate::drivers::keyboard::KeyEvent;
use crate::runtime::files_core::{Ask, Name, Told};
use crate::ui::shell::Place;
use crate::ui::text::vector;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cmp::Ordering;

/// Whom the disk is asked through.
pub trait Keeper {
    /// The number the answers will have; `None` when nobody hears it.
    fn ask(&mut self, ask: &Ask) -> Option<u32>;
}

/// What the window shows the files of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Where {
    Folder(Name),
    Bin,
    /// What these words are found by.
    Found(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Name,
    New,
    Large,
    Kind,
}

impl Order {
    pub const ALL: [Self; 4] = [Self::Name, Self::New, Self::Large, Self::Kind];

    pub const fn said(self) -> &'static str {
        match self {
            Self::Name => "名前の順",
            Self::New => "新しい順",
            Self::Large => "大きい順",
            Self::Kind => "種類ごと",
        }
    }

    fn of(self, a: &File, b: &File) -> Ordering {
        let first = b.is_folder().cmp(&a.is_folder());
        let own = match self {
            Self::Name => Ordering::Equal,
            Self::New => b.when_ms.cmp(&a.when_ms),
            Self::Large if a.is_folder() => b.count.cmp(&a.count),
            Self::Large => b.bytes.cmp(&a.bytes),
            Self::Kind => a.kind.cmp(&b.kind),
        };
        first
            .then(own)
            .then_with(|| kinds::order(&a.said, &b.said))
            .then_with(|| a.path.cmp(&b.path))
    }
}

/// What the person can have done, from a menu, a button or a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deed {
    Open,
    /// The folder a found file lies in.
    Show,
    Copy,
    Cut,
    Paste,
    Rename,
    Throw,
    Restore,
    Destroy,
    Empty,
    NewFolder,
    All,
    None,
    Undo,
    Sort(Order),
}

impl Deed {
    pub const fn said(self) -> &'static str {
        match self {
            Self::Open => "開く",
            Self::Show => "入っているフォルダーを開く",
            Self::Copy => "コピー",
            Self::Cut => "切り取り",
            Self::Paste => "貼り付け",
            Self::Rename => "名前を変える",
            Self::Throw => "ゴミ箱に入れる",
            Self::Restore => "元の場所に戻す",
            Self::Destroy => "完全に消す",
            Self::Empty => "ゴミ箱を空にする",
            Self::NewFolder => "新しいフォルダー",
            Self::All => "全部選ぶ",
            Self::None => "選ぶのをやめる",
            Self::Undo => "元に戻す",
            Self::Sort(order) => order.said(),
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Open => "Enter",
            Self::Copy => "Ctrl+C",
            Self::Cut => "Ctrl+X",
            Self::Paste => "Ctrl+V",
            Self::Rename => "F2",
            Self::Throw | Self::Destroy => "Delete",
            Self::NewFolder => "Ctrl+N",
            Self::All => "Ctrl+A",
            Self::None => "Esc",
            Self::Undo => "Ctrl+Z",
            Self::Show | Self::Restore | Self::Empty | Self::Sort(_) => "",
        }
    }

    pub const fn sign(self) -> Sign {
        match self {
            Self::Open => Sign::Eye,
            Self::Show => Sign::Folder,
            Self::Copy => Sign::Copy,
            Self::Cut => Sign::Cut,
            Self::Paste => Sign::Paste,
            Self::Rename => Sign::Pencil,
            Self::Throw | Self::Empty => Sign::Bin,
            Self::Restore | Self::Undo => Sign::Undo,
            Self::Destroy | Self::None => Sign::Cross,
            Self::NewFolder => Sign::NewFolder,
            Self::All => Sign::Check,
            Self::Sort(_) => Sign::Sort,
        }
    }
}

/// What the window asks of the desktop around it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// The pointer takes the window with it.
    Carry,
    Grow,
    Shrink,
    Close,
    /// Into the clipboard.
    Text(String),
}

/// What lies under the pointer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Zone {
    #[default]
    Nothing,
    Head,
    Back,
    Crumb(u8),
    NewFolder,
    Sort,
    Grid,
    List,
    Search,
    Clear,
    Shrink,
    Grow,
    Close,
    Home,
    Bin,
    Rail(u16),
    Pane,
    Bar,
    /// A file, by the number of its slot.
    Card(u32),
    Check(u32),
    Name(u32),
    Kind(Kind),
    /// One of the files that were written last.
    Recent(u8),
    /// One of the picked files, and one of those in a picked folder.
    Picked(u8),
    Held(u8),
    Side,
    /// A row of the menu, a button of the panel, of the message or of the
    /// question.
    Menu(u8),
    Deed(u8),
    Toast,
    Answer(u8),
    Veil,
    LargeBack,
    LargeNext,
    LargeClose,
}

/// A file on show, and where its card is on its way to.
#[derive(Clone, Debug)]
pub struct Slot {
    pub id: u32,
    pub file: Arc<File>,
    pub at: Card,
    pub to: Card,
    /// How much of it is there, from 0 to 1.
    pub seen: f32,
    /// False when it is on its way out.
    pub stays: bool,
    /// How large its picture is on a card, in the grid.
    pub card: (f32, f32),
    /// It starts to move after so many milliseconds.
    pub wait: f32,
    /// How far the pointer brought it up, and how far it is picked.
    pub over: f32,
    pub picked: f32,
}

/// One of the things that can be taken back.
enum Back {
    Move(Vec<(Name, Name)>),
    Throw(Vec<Name>),
    Restore(Vec<Name>),
    Rename(Name, String),
}

/// What is being done to files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    Copy,
    Move,
    Throw,
    Restore,
    Destroy,
    Rename,
    NewFolder,
    /// Something is being taken back.
    Undo,
}

enum Wait {
    List { at: Where, files: Vec<Arc<File>> },
    Rail(Vec<Arc<File>>),
    Newest(Vec<Arc<File>>),
    Binned(usize),
    Room,
    Work(What),
}

/// A row of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub deed: Deed,
    /// It can be done now.
    pub live: bool,
    /// It is so already.
    pub on: bool,
    /// Something of another sort begins here.
    pub apart: bool,
}

pub struct Menu {
    pub at: (i32, i32),
    pub rows: Vec<Row>,
    pub over: Option<usize>,
    pub since: u64,
}

pub struct Toast {
    pub text: Arc<str>,
    pub bad: bool,
    /// How far something is, from 0 to 1, and what its request is.
    pub share: Option<(f32, u32)>,
    pub undo: bool,
    pub since: u64,
    /// When it goes; 0 while it stays.
    pub until: u64,
}

/// A file that is looked at alone.
pub struct Large {
    pub file: Arc<File>,
    pub from: Option<Place>,
    pub v: f32,
    pub closing: bool,
    pub scroll: f32,
    /// Of a text: its lines as they are written on the sheet, and what they
    /// were made of; or why there are none.
    pub lines: Vec<Arc<str>>,
    /// Of a table: its cells instead, and how wide each column is.
    pub rows: Vec<Vec<String>>,
    pub columns: Vec<f32>,
    of: (usize, i32),
    pub why: Option<Arc<str>>,
}

impl Large {
    fn new(file: Arc<File>, v: f32) -> Self {
        Self {
            file,
            from: None,
            v,
            closing: false,
            scroll: 0.0,
            lines: Vec::new(),
            rows: Vec::new(),
            columns: Vec::new(),
            of: (0, 0),
            why: None,
        }
    }

    /// How many lines it has.
    pub fn many(&self) -> usize {
        self.lines.len().max(self.rows.len())
    }
}

pub struct Rename {
    pub path: Name,
    pub field: Field,
}

/// What is asked before something is done that cannot be taken back.
pub struct Question {
    pub text: String,
    pub deed: Deed,
    pub since: u64,
}

/// Files on their way with the pointer.
pub struct Carry {
    pub files: Vec<Arc<File>>,
    pub many: usize,
    paths: Vec<Name>,
    pub at: (f32, f32),
    /// How far it is drawn into what lies under it.
    pub near: f32,
    pub drop: Option<(Zone, Drop)>,
    pub copies: bool,
    /// Let go: since when, and where it goes from there.
    pub ends: Option<(u64, (f32, f32))>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Drop {
    Folder(Name),
    Bin,
}

/// What the pressed button holds.
enum Grip {
    None,
    Head,
    Card {
        path: Name,
        alone: bool,
        open: bool,
    },
    Rubber {
        from: (f32, f32),
        had: BTreeSet<Name>,
    },
    Carry,
    Bar(f32),
    Line(bool),
}

/// The lens over the list: how strong it is, and what lies in its middle.
#[derive(Clone, Copy, Debug, Default)]
pub struct Lens {
    pub m: f32,
    pub c: f32,
    /// Where the keys put it.
    pub to: Option<f32>,
}

/// The parts of the window, in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    pub head: Area,
    pub rail: Area,
    pub pane: Area,
    pub side: Area,
}

pub struct Desk {
    pub look: Look,
    pub size: (i32, i32),
    pub still: bool,
    /// The pointer's window is as large as the screen.
    pub grown: bool,
    pub focused: bool,
    pub now: u64,
    /// What the clock of the person's day is ahead of `now`, and of the
    /// time of the files.
    pub ahead_ms: i64,
    pub zone_ms: i64,
    pub top: Name,
    pub at: Where,
    /// The folder that was left for the bin or a search.
    left: Name,
    pub files: Vec<Arc<File>>,
    pub more: usize,
    /// Nothing was heard of this place yet.
    pub waiting: bool,
    pub why: Option<String>,
    pub rail: Vec<Arc<File>>,
    pub binned: usize,
    pub room: Option<(u64, u64)>,
    /// The files here and below that were written last.
    pub recent: Vec<Arc<File>>,
    newest_at: u64,
    /// So much more than usual the picture of the place at the right is high,
    /// and is to be.
    pub lead: f32,
    pub lead_to: f32,
    pub slots: Vec<Slot>,
    next_slot: u32,
    pub picked: BTreeSet<Name>,
    anchor: Option<Name>,
    pub focus: Option<Name>,
    /// The keys were used last, not the pointer.
    pub by_key: bool,
    pub list: bool,
    pub k: f32,
    pub lens: Lens,
    pub order: Order,
    pub scroll: f32,
    pub scroll_to: f32,
    pub high: f32,
    /// How visible the scroll bar is.
    pub bar: f32,
    bar_until: u64,
    pub search: Field,
    pub searching: bool,
    /// How far its field has grown.
    pub wide: f32,
    search_at: u64,
    pub rename: Option<Rename>,
    pub menu: Option<Menu>,
    pub toast: Option<Toast>,
    pub large: Option<Large>,
    pub question: Option<Question>,
    pub carry: Option<Carry>,
    pub rubber: Option<Place>,
    clip: Option<(Vec<Name>, bool)>,
    back: Vec<Back>,
    grip: Grip,
    pressed: (i32, i32),
    /// What the first press of the click under way was on.
    first: Zone,
    pub mouse: Option<(i32, i32)>,
    pub hover: Zone,
    pub zones: Vec<(Area, Zone)>,
    pub deeds: Vec<Deed>,
    pub written: Option<Written>,
    played: Vec<(Zone, u64)>,
    /// Where the files of a folder that is being opened come from, or go.
    way: Option<Card>,
    home: Option<Name>,
    select: Vec<Name>,
    name_it: bool,
    waits: BTreeMap<u32, Wait>,
    pub album: Album,
    pub painter: Painter,
    pub dirty: bool,
    pub moving: bool,
    last: u64,
    pub acts: Vec<Act>,
}

pub const PITCH: f32 = 48.0;
pub const BAND_H: f32 = 46.0;
pub const LIST_TOP: f32 = 7.0;
const LIST_FOOT: f32 = 10.0;
/// How much higher the row under the pointer is, and how far that reaches.
pub const GROWS: f32 = 2.4;
const REACH: f32 = PITCH * 2.7;
/// So many of the newest files are listed.
const NEWEST: usize = 8;
/// How long a message stays, and one with something to press.
const TOAST_MS: u64 = 4500;
const TOAST_UNDO_MS: u64 = 8000;
/// The largest number of things that can be taken back.
const BACKS: usize = 40;

/// `v` a little nearer to `to`: `rate` times as fast as it is far.
fn near(v: &mut f32, to: f32, rate: f32, dt: f32, close: f32) -> bool {
    if *v == to {
        return false;
    }
    *v = to + (*v - to) * libm::expf(-rate * dt);
    if libm::fabsf(*v - to) < close {
        *v = to;
    }
    true
}

/// How far a row `d` below the middle of the lens is pushed away from it.
fn swell(d: f32, grows: f32) -> f32 {
    use core::f32::consts::PI;
    let q = d.clamp(-REACH, REACH);
    grows * (q + REACH / PI * libm::sinf(PI * q / REACH))
}

impl Desk {
    pub fn new(look: Look, top: &[u8]) -> Self {
        Self {
            look,
            size: (0, 0),
            still: false,
            grown: false,
            focused: true,
            now: 0,
            ahead_ms: 0,
            zone_ms: 0,
            top: top.to_vec(),
            at: Where::Folder(top.to_vec()),
            left: top.to_vec(),
            files: Vec::new(),
            more: 0,
            waiting: true,
            why: None,
            rail: Vec::new(),
            binned: 0,
            room: None,
            recent: Vec::new(),
            newest_at: 0,
            lead: 0.0,
            lead_to: 0.0,
            slots: Vec::new(),
            next_slot: 1,
            picked: BTreeSet::new(),
            anchor: None,
            focus: None,
            by_key: false,
            list: false,
            k: 0.0,
            lens: Lens::default(),
            order: Order::Name,
            scroll: 0.0,
            scroll_to: 0.0,
            high: 0.0,
            bar: 0.0,
            bar_until: 0,
            search: Field::new(""),
            searching: false,
            wide: 0.0,
            search_at: 0,
            rename: None,
            menu: None,
            toast: None,
            large: None,
            question: None,
            carry: None,
            rubber: None,
            clip: None,
            back: Vec::new(),
            grip: Grip::None,
            pressed: (0, 0),
            first: Zone::Nothing,
            mouse: None,
            hover: Zone::Nothing,
            zones: Vec::new(),
            deeds: Vec::new(),
            written: None,
            played: Vec::new(),
            way: None,
            home: None,
            select: Vec::new(),
            name_it: false,
            waits: BTreeMap::new(),
            album: Album::new(look.stuff(), look.px(1.0)),
            painter: Painter::default(),
            dirty: true,
            moving: false,
            last: 0,
            acts: Vec::new(),
        }
    }

    // ---- The window around it.

    /// The window has this size and these colors now.
    pub fn fit(&mut self, size: (i32, i32), look: Look, still: bool) {
        self.still = still;
        if (self.size, self.look) == (size, look) {
            return;
        }
        let first = self.size == (0, 0);
        (self.size, self.look) = (size, look);
        self.album.restyle(look.stuff(), look.px(1.0));
        self.painter.forget();
        self.arrange();
        self.scroll_to = self.scroll_to.clamp(0.0, self.deep());
        self.scroll = self.scroll_to;
        if first {
            self.settle();
        }
        self.dirty = true;
    }

    pub fn frame(&self) -> Frame {
        let (w, h) = self.size;
        let head = self.look.whole(44.0) as i32;
        let own = |v: f32| self.look.whole(v) as i32;
        let rail = if w >= own(660.0) {
            own(224.0)
        } else {
            own(6.0)
        };
        let side = if w >= own(960.0) {
            own(248.0)
        } else {
            own(6.0)
        };
        Frame {
            head: Area::new(0, 0, w, head),
            rail: Area::new(0, head, rail, h),
            pane: Area::new(rail, head, (w - side).max(rail), h),
            side: Area::new((w - side).max(rail), head, w, h),
        }
    }

    pub fn has_rail(&self) -> bool {
        self.frame().rail.w() > self.look.px(100.0) as i32
    }

    pub fn has_side(&self) -> bool {
        self.frame().side.w() > self.look.px(100.0) as i32
    }

    /// The files are shown the way they were before this window opened.
    pub fn shown_as(&mut self, list: bool, order: Order) {
        (self.list, self.order) = (list, order);
        self.k = f32::from(u8::from(list));
    }

    // ---- What the disk says.

    /// Asks for everything on show anew.
    pub fn refresh(&mut self, keeper: &mut dyn Keeper) {
        let stale: Vec<u32> = self
            .waits
            .iter()
            .filter(|(_, wait)| !matches!(wait, Wait::Work(_)))
            .map(|(&id, _)| id)
            .collect();
        for id in stale {
            self.waits.remove(&id);
            keeper.ask(&Ask::Stop(id));
        }
        let top = self.top.clone();
        self.list_it(keeper);
        if let Some(id) = keeper.ask(&Ask::List(&top)) {
            self.waits.insert(id, Wait::Rail(Vec::new()));
        }
        if let Some(id) = keeper.ask(&Ask::Bin(&top)) {
            self.waits.insert(id, Wait::Binned(0));
        }
        if let Some(id) = keeper.ask(&Ask::Room(&top)) {
            self.waits.insert(id, Wait::Room);
        }
        // Many changes come at once as a rule: this one waits for the last.
        self.newest_at = self.now + 900;
    }

    fn ask_newest(&mut self, keeper: &mut dyn Keeper) {
        self.newest_at = 0;
        let stale = self
            .waits
            .iter()
            .find(|(_, wait)| matches!(wait, Wait::Newest(_)))
            .map(|(&id, _)| id);
        if let Some(id) = stale {
            self.waits.remove(&id);
            keeper.ask(&Ask::Stop(id));
        }
        if let Where::Folder(path) = &self.at
            && let Some(id) = keeper.ask(&Ask::Newest {
                top: path,
                many: NEWEST,
            })
        {
            self.waits.insert(id, Wait::Newest(Vec::new()));
        }
    }

    /// So many of the newest files are listed at the right, or will be, as far
    /// as that can be told before they are here.
    pub fn newest_many(&self) -> usize {
        let awaited = |wait: &Wait| matches!(wait, Wait::Newest(_));
        if !self.recent.is_empty() || !self.waits.values().any(awaited) {
            return self.recent.len();
        }
        let below = |file: &Arc<File>| {
            if file.is_folder() {
                file.count as usize
            } else {
                1
            }
        };
        self.files.iter().map(below).sum::<usize>().min(NEWEST)
    }

    fn list_it(&mut self, keeper: &mut dyn Keeper) {
        let top = self.top.clone();
        let at = self.at.clone();
        let id = match &at {
            Where::Folder(path) => keeper.ask(&Ask::List(path)),
            Where::Bin => keeper.ask(&Ask::Bin(&top)),
            Where::Found(words) => keeper.ask(&Ask::Search { top: &top, words }),
        };
        if let Some(id) = id {
            let files = Vec::new();
            self.waits.insert(id, Wait::List { at, files });
        }
    }

    fn watch(&self, keeper: &mut dyn Keeper) {
        let mut folders: Vec<&[u8]> = alloc::vec![&self.top];
        let bin = kinds::joined(&self.top, b".Trash-0/files");
        match &self.at {
            Where::Folder(path) if *path != self.top => folders.push(path),
            Where::Bin => folders.push(&bin),
            _ => {}
        }
        keeper.ask(&Ask::Watch(&folders));
    }

    /// The keeper is there, for the first time or again.
    pub fn met(&mut self, keeper: &mut dyn Keeper) {
        self.waits.clear();
        self.album.lost();
        self.refresh(keeper);
        self.watch(keeper);
    }

    /// The keeper is gone, for good when it `ends`. What it had begun may be
    /// half done.
    pub fn lost(&mut self, why: &str, ends: bool) {
        let busy = self
            .waits
            .values()
            .any(|wait| matches!(wait, Wait::Work(_)));
        self.waits.clear();
        self.album.lost();
        if busy {
            self.say(&format!("途中で止まりました。{why}"), true, false);
        }
        if ends {
            self.why = Some(format!("{why}。F5 でもう一度つなぎます"));
            self.arrived(Vec::new(), 0);
        }
        self.dirty = true;
    }

    pub fn told(&mut self, id: u32, told: Told, keeper: &mut dyn Keeper) {
        self.dirty = true;
        if matches!(told, Told::Changed) {
            return self.refresh(keeper);
        }
        if self.album.told(id, &told, self.look.pane) {
            return;
        }
        let binned = matches!(self.at, Where::Bin);
        let Some(wait) = self.waits.get_mut(&id) else {
            return;
        };
        match (wait, told) {
            (Wait::List { at, files }, Told::Entries(entries)) => {
                let folder = match at {
                    Where::Folder(path) => path.clone(),
                    _ => self.top.clone(),
                };
                files.extend(
                    entries
                        .into_iter()
                        .map(|entry| Arc::new(File::new(entry, &folder, binned))),
                );
                // What is found is shown as it is found.
                if matches!(at, Where::Found(_)) && *at == self.at {
                    let files = files.clone();
                    self.arrived(files, 0);
                }
            }
            (Wait::Rail(files), Told::Entries(entries)) => {
                let top = self.top.clone();
                files.extend(
                    entries
                        .into_iter()
                        .map(|entry| Arc::new(File::new(entry, &top, false)))
                        .filter(|file| file.is_folder()),
                );
            }
            (Wait::Newest(files), Told::Entries(entries)) => {
                let top = self.top.clone();
                files.extend(
                    entries
                        .into_iter()
                        .map(|entry| Arc::new(File::new(entry, &top, false))),
                );
            }
            (Wait::Binned(many), Told::Entries(entries)) => *many += entries.len(),
            (Wait::Work(_), Told::Progress { bytes, of, .. }) => {
                if let Some(toast) = &mut self.toast
                    && let Some((share, asked)) = &mut toast.share
                    && *asked == id
                {
                    *share = bytes as f32 / of.max(1) as f32;
                }
            }
            (_, told) => {
                let Some(wait) = self.waits.remove(&id) else {
                    return;
                };
                self.ended(wait, id, told, keeper);
            }
        }
    }

    /// The last answer to a request.
    fn ended(&mut self, wait: Wait, id: u32, told: Told, keeper: &mut dyn Keeper) {
        match (wait, told) {
            (Wait::List { at, files }, Told::End { more }) if at == self.at => {
                self.why = None;
                self.arrived(files, more);
            }
            (Wait::List { at, .. }, Told::Failed(why)) if at == self.at => {
                // A folder that is gone gives way to the one it lay in.
                if let Where::Folder(path) = &at
                    && *path != self.top
                {
                    let up = kinds::parent(path).to_vec();
                    return self.go(Where::Folder(up), keeper);
                }
                self.why = Some(why);
                self.arrived(Vec::new(), 0);
            }
            (Wait::Rail(mut files), Told::End { .. }) => {
                files.sort_by(|a, b| kinds::order(&a.said, &b.said));
                self.rail = files;
            }
            (Wait::Newest(files), Told::End { .. }) => self.recent = files,
            (Wait::Binned(many), Told::End { more }) => self.binned = many + more,
            (Wait::Room, Told::Room { all, free }) => self.room = Some((all, free)),
            (Wait::Work(what), Told::Done { made, why }) => {
                self.worked(what, id, made, &why, keeper);
            }
            (Wait::Work(what), Told::Failed(why)) => {
                if what == What::Rename {
                    self.select.clear();
                }
                self.say(&why, true, false);
                self.refresh(keeper);
            }
            _ => {}
        }
    }

    /// Something was done: says so, and keeps how to take it back.
    fn worked(
        &mut self,
        what: What,
        id: u32,
        made: Vec<(Name, Name)>,
        why: &str,
        keeper: &mut dyn Keeper,
    ) {
        let many = made.len();
        let first = made.first().cloned().unwrap_or_default();
        let one = |path: &[u8]| format!("「{}」", kinds::shown(kinds::last(path)));
        let several = |path: &[u8]| {
            if many == 1 {
                one(path)
            } else {
                format!("{many}個")
            }
        };
        let into = |path: &[u8]| {
            let folder = kinds::parent(path);
            if folder == &self.top[..] {
                String::from("ホーム")
            } else {
                one(folder)
            }
        };
        let to: Vec<Name> = made.iter().map(|pair| pair.1.clone()).collect();
        let (said, back) = match what {
            What::Copy => (
                format!("{}を{}にコピーしました", several(&first.1), into(&first.1)),
                Some(Back::Throw(to.clone())),
            ),
            What::Move => (
                format!("{}を{}に移しました", several(&first.1), into(&first.1)),
                Some(Back::Move(
                    made.iter()
                        .map(|pair| (pair.1.clone(), pair.0.clone()))
                        .collect(),
                )),
            ),
            What::Throw => (
                format!("{}をゴミ箱に入れました", several(&first.0)),
                Some(Back::Restore(
                    to.iter().map(|path| kinds::last(path).to_vec()).collect(),
                )),
            ),
            What::Restore => (
                format!("{}を{}に戻しました", several(&first.1), into(&first.1)),
                Some(Back::Throw(to.clone())),
            ),
            What::Destroy => (format!("{many}個を完全に消しました"), None),
            What::Rename => (
                format!("名前を{}に変えました", one(&first.1)),
                Some(Back::Rename(
                    first.1.clone(),
                    kinds::shown(kinds::last(&first.0)),
                )),
            ),
            What::NewFolder => (String::new(), Some(Back::Throw(to.clone()))),
            What::Undo => (String::from("元に戻しました"), None),
        };
        for (from, to) in &made {
            self.album.moved(from, to, what == What::Copy);
        }
        if many > 0 {
            if let Some(back) = back {
                self.back.push(back);
                if self.back.len() > BACKS {
                    self.back.remove(0);
                }
            }
            // The cards go on under their new names.
            if matches!(what, What::Rename | What::Undo) {
                for (from, to) in &made {
                    self.called(from, to);
                }
            }
            if matches!(
                what,
                What::Copy | What::Move | What::NewFolder | What::Rename
            ) {
                self.select = to;
                self.name_it = what == What::NewFolder;
            }
        }
        if many == 0 && what == What::Rename {
            self.select.clear();
        }
        let undo = many > 0 && !matches!(what, What::Destroy | What::Undo);
        if !why.is_empty() {
            let done = if many > 0 {
                format!("{many}個のあとで止まりました。")
            } else {
                String::new()
            };
            self.say(&format!("{done}{why}"), true, undo);
        } else if many > 0 && !said.is_empty() {
            self.say(&said, false, undo);
        } else if self
            .toast
            .as_ref()
            .is_some_and(|toast| toast.share.is_some_and(|share| share.1 == id))
        {
            self.toast = None;
        }
        self.refresh(keeper);
    }

    fn called(&mut self, from: &[u8], to: &[u8]) {
        for slot in &mut self.slots {
            if slot.file.path == from {
                let mut file = File::clone(&slot.file);
                file.path = to.to_vec();
                file.said = Arc::from(kinds::shown(kinds::last(to)).as_str());
                slot.file = Arc::new(file);
            }
        }
        if self.picked.remove(from) {
            self.picked.insert(to.to_vec());
        }
        if self.focus.as_deref() == Some(from) {
            self.focus = Some(to.to_vec());
        }
    }

    /// The files of the place on show are these.
    fn arrived(&mut self, mut files: Vec<Arc<File>>, more: usize) {
        let order = self.order;
        files.sort_by(|a, b| order.of(a, b));
        self.more = more;
        self.waiting = false;
        self.files = files;
        if self.at == Where::Bin {
            // What was thrown away last stands beside it.
            let mut last = self.files.clone();
            last.sort_by_key(|file| core::cmp::Reverse(kinds::moment(&file.note)));
            last.truncate(NEWEST);
            self.recent = last;
        }
        let there: BTreeSet<&Name> = self.files.iter().map(|file| &file.path).collect();
        self.picked.retain(|path| there.contains(path));
        if self
            .focus
            .as_ref()
            .is_some_and(|path| !there.contains(path))
        {
            self.focus = None;
        }
        let select: Vec<Name> = self
            .select
            .iter()
            .filter(|path| there.contains(path))
            .cloned()
            .collect();
        self.arrange();
        if !select.is_empty() {
            self.select.clear();
            self.picked = select.iter().cloned().collect();
            self.anchor = select.first().cloned();
            self.focus = select.first().cloned();
            self.reveal(&select[0].clone());
            if core::mem::take(&mut self.name_it) {
                self.begin_rename();
            }
        }
        if let Some(large) = &mut self.large
            && let Some(file) = self.files.iter().find(|file| file.path == large.file.path)
        {
            large.file = file.clone();
        }
        self.way = None;
        self.home = None;
    }

    // ---- Where the cards lie.

    fn pane_size(&self) -> (f32, f32) {
        let pane = self.frame().pane;
        (pane.w() as f32, pane.h() as f32)
    }

    /// How far the pane can be scrolled. Not at all for less than a pixel:
    /// cards that are fitted into the window are as high as it is.
    pub fn deep(&self) -> f32 {
        let deep = self.high - self.pane_size().1;
        if deep < 1.0 { 0.0 } else { deep }
    }

    /// Where each file lies when nothing moves.
    fn places(&self) -> (Vec<Card>, f32) {
        let (w, h) = self.pane_size();
        let look = &self.look;
        if self.list {
            let (x0, x1) = (look.whole(mosaic::PAD), w - look.whole(mosaic::PAD));
            let cards = (0..self.files.len())
                .map(|at| {
                    let y = look.px(LIST_TOP + at as f32 * PITCH);
                    Card {
                        x: x0,
                        y,
                        w: x1 - x0,
                        h: look.px(BAND_H),
                        art: look.px(BAND_H),
                    }
                })
                .collect();
            let high = LIST_TOP + LIST_FOOT + self.files.len() as f32 * PITCH;
            return (cards, look.px(high));
        }
        let shows: Vec<Shows> = self
            .files
            .iter()
            .map(|file| match file.kind {
                Kind::Folder => Shows::Folder,
                Kind::Photo => Shows::Picture,
                _ => Shows::Other,
            })
            .collect();
        let unit = look.px(1.0);
        let laid = mosaic::lay(&shows, w / unit, h / unit);
        let caption = look.whole(mosaic::CAPTION);
        let cards = laid
            .cards
            .iter()
            .map(|card| {
                let (x, y) = (look.whole(card.x), look.whole(card.y));
                let (x1, y1) = (look.whole(card.x + card.w), look.whole(card.y + card.h));
                Card {
                    x,
                    y,
                    w: x1 - x,
                    h: y1 - y,
                    art: y1 - y - caption,
                }
            })
            .collect();
        (cards, look.px(laid.height))
    }

    /// Sends every card to its place, and those that are gone away.
    fn arrange(&mut self) {
        let (places, high) = self.places();
        self.high = high;
        let mut had: BTreeMap<Name, Slot> = BTreeMap::new();
        let mut leaving = Vec::new();
        for slot in core::mem::take(&mut self.slots) {
            if slot.stays {
                had.insert(slot.file.path.clone(), slot);
            } else {
                leaving.push(slot);
            }
        }
        let gathers = self.home.as_ref().and_then(|home| {
            let at = self.files.iter().position(|file| file.path == *home)?;
            places.get(at).copied()
        });
        let mut slots = Vec::with_capacity(self.files.len());
        for (at, file) in self.files.iter().enumerate() {
            let to = places.get(at).copied().unwrap_or_default();
            let list = self.list;
            if let Some(mut slot) = had.remove(&file.path) {
                if *slot.file != **file {
                    slot.file = file.clone();
                }
                slot.to = to;
                if !list {
                    slot.card = (to.w, to.art);
                }
                slots.push(slot);
                continue;
            }
            // Out of the folder they lie in, or up from a little below.
            let from = match self.way {
                Some(way) => {
                    let share = (way.w / to.w.max(1.0)).clamp(0.15, 0.9);
                    let (w, h) = (to.w * share, to.h * share);
                    Card {
                        x: way.x + (way.w - w) / 2.0,
                        y: way.y + (way.h - h) / 2.0,
                        w,
                        h,
                        art: to.art * share,
                    }
                }
                None => to,
            };
            slots.push(Slot {
                id: self.next_slot,
                file: file.clone(),
                at: from,
                to,
                seen: 0.0,
                stays: true,
                card: if list { (0.0, 0.0) } else { (to.w, to.art) },
                wait: at.min(16) as f32 * if self.way.is_some() { 14.0 } else { 7.0 },
                over: 0.0,
                picked: 0.0,
            });
            self.next_slot = self.next_slot.wrapping_add(1).max(1);
        }
        for (_, mut slot) in had {
            slot.stays = false;
            slot.wait = 0.0;
            if let Some(home) = gathers {
                let share = (home.w * 0.5 / slot.at.w.max(1.0)).min(1.0);
                let (w, h) = (slot.at.w * share, slot.at.h * share);
                slot.to = Card {
                    x: home.x + (home.w - w) / 2.0,
                    y: home.y + (home.h - h) / 2.0 + self.scroll,
                    w,
                    h,
                    art: slot.at.art * share,
                };
            }
            leaving.push(slot);
        }
        leaving.append(&mut slots);
        self.slots = leaving;
        if self.still {
            self.settle();
        }
        self.dirty = true;
        self.moving = true;
    }

    /// Everything is where it goes, at once.
    pub fn settle(&mut self) {
        self.slots.retain(|slot| slot.stays);
        for slot in &mut self.slots {
            slot.at = slot.to;
            slot.seen = 1.0;
            slot.wait = 0.0;
        }
        self.k = if self.list { 1.0 } else { 0.0 };
        self.wide = f32::from(u8::from(self.searching || !self.search.is_empty()));
        self.scroll = self.scroll_to;
        self.lead = self.lead_to;
    }

    /// Where the lens moves a place `y` of the list to, in units.
    pub fn bent(&self, y: f32) -> f32 {
        if self.lens.m <= 0.0 {
            return y;
        }
        let grows = (GROWS - 1.0) * self.lens.m / 2.0;
        y + swell(y - LIST_TOP - self.lens.c, grows) + self.give(self.lens.c)
    }

    /// The first row stays where it is when the lens lies over it.
    fn give(&self, c: f32) -> f32 {
        let grows = (GROWS - 1.0) * self.lens.m / 2.0;
        let long = (self.files.len() as f32 * PITCH).max(1.0);
        let room = self.pane_size().1 / self.look.px(1.0) - LIST_TOP - LIST_FOOT;
        let push = swell(c, grows);
        if long + 2.0 * grows * REACH <= room {
            push
        } else {
            push * (1.0 - c / long)
        }
    }

    /// What of the list lies under a place of the pane.
    fn under(&self, y: f32) -> f32 {
        let (mut a, mut b) = (0.0, self.files.len() as f32 * PITCH);
        for _ in 0..16 {
            let c = (a + b) / 2.0;
            if LIST_TOP + c + self.give(c) < y {
                a = c;
            } else {
                b = c;
            }
        }
        (a + b) / 2.0
    }

    // ---- Time.

    /// Goes on with everything that moves. True while something does.
    pub fn tick(&mut self, now: u64, keeper: &mut dyn Keeper) -> bool {
        let dt = (now.saturating_sub(self.last)).min(50) as f32 / 1000.0;
        self.now = now;
        let was = core::mem::replace(&mut self.last, now);
        let mut more = false;
        if self.search_at != 0 && now >= self.search_at {
            self.search_at = 0;
            self.look_up(keeper);
        }
        if self.newest_at != 0 && now >= self.newest_at {
            self.ask_newest(keeper);
        }
        if self
            .toast
            .as_ref()
            .is_some_and(|toast| toast.until != 0 && now >= toast.until + 220)
        {
            self.toast = None;
            self.dirty = true;
        }
        if was == 0 || !(self.moving || self.dirty || self.busy(now)) {
            return false;
        }
        more |= near(
            &mut self.k,
            if self.list { 1.0 } else { 0.0 },
            13.0,
            dt,
            0.004,
        );
        let written = self.searching || !self.search.is_empty();
        let wide = f32::from(u8::from(written));
        more |= near(&mut self.wide, wide, 16.0, dt, 0.004);
        let close = 0.4;
        let deep = self.deep();
        self.scroll_to = self.scroll_to.clamp(0.0, deep);
        more |= near(&mut self.scroll, self.scroll_to, 22.0, dt, close);
        more |= near(&mut self.lead, self.lead_to, 14.0, dt, close);
        more |= self.tick_lens(dt);
        let over = match self.hover {
            Zone::Card(id) | Zone::Check(id) | Zone::Name(id) if self.quiet() => Some(id),
            _ => None,
        };
        let drop = self.carry.as_ref().and_then(|carry| match carry.drop {
            Some((Zone::Card(id) | Zone::Check(id) | Zone::Name(id), _)) => Some(id),
            _ => None,
        });
        let picked = &self.picked;
        let left = self.slots.len();
        self.slots.retain_mut(|slot| {
            if slot.wait > 0.0 {
                slot.wait -= dt * 1000.0;
                more = true;
                return true;
            }
            let goes_in = slot.at != slot.to;
            for (v, to) in [
                (&mut slot.at.x, slot.to.x),
                (&mut slot.at.y, slot.to.y),
                (&mut slot.at.w, slot.to.w),
                (&mut slot.at.h, slot.to.h),
                (&mut slot.at.art, slot.to.art),
            ] {
                more |= near(v, to, if slot.stays { 14.0 } else { 13.0 }, dt, close);
            }
            let rate = if slot.stays || !goes_in { 16.0 } else { 9.0 };
            let there = if slot.stays { 1.0 } else { 0.0 };
            more |= near(&mut slot.seen, there, rate, dt, 0.01);
            let up = f32::from(u8::from(Some(slot.id) == over || Some(slot.id) == drop));
            more |= near(&mut slot.over, up, 11.0, dt, 0.004);
            let on = f32::from(u8::from(picked.contains(&slot.file.path)));
            more |= near(&mut slot.picked, on, 26.0, dt, 0.01);
            slot.stays || slot.seen > 0.0
        });
        if self.slots.len() != left {
            self.dirty = true;
        }
        let shows = self.bar_until > now || matches!(self.grip, Grip::Bar(_));
        more |= near(&mut self.bar, f32::from(u8::from(shows)), 12.0, dt, 0.01);
        if let Some(large) = &mut self.large {
            more |= near(
                &mut large.v,
                if large.closing { 0.0 } else { 1.0 },
                15.0,
                dt,
                0.004,
            );
            if large.closing && large.v == 0.0 {
                self.large = None;
                self.dirty = true;
            }
        }
        if let Some(carry) = &mut self.carry {
            more |= near(
                &mut carry.near,
                f32::from(u8::from(carry.drop.is_some())),
                16.0,
                dt,
                0.004,
            );
            if carry
                .ends
                .is_some_and(|(since, _)| now >= since + FLIGHT_MS)
            {
                self.carry = None;
                self.dirty = true;
            }
        }
        if self.still && more {
            self.settle();
            more = false;
            self.dirty = true;
        }
        self.played.retain(|(_, since)| now < since + 900);
        more |= self.busy(now);
        self.moving = more;
        more
    }

    /// Something goes by the clock: a sign, a menu that opens, a message.
    fn busy(&self, now: u64) -> bool {
        let young = |since: u64| now < since + 260;
        !self.played.is_empty()
            || self.menu.as_ref().is_some_and(|menu| young(menu.since))
            || self
                .question
                .as_ref()
                .is_some_and(|asked| young(asked.since))
            || self.toast.as_ref().is_some_and(|toast| {
                young(toast.since) || toast.until != 0 && now + 20 >= toast.until
            })
            || self
                .carry
                .as_ref()
                .is_some_and(|carry| carry.ends.is_some())
    }

    fn tick_lens(&mut self, dt: f32) -> bool {
        let pointed = self.mouse.filter(|&(x, y)| {
            matches!(self.hover, Zone::Card(_) | Zone::Check(_) | Zone::Name(_))
                && self.frame().pane.holds(x, y)
        });
        let keyed = self.by_key.then_some(self.lens.to).flatten();
        let on = self.list
            && self.quiet()
            && self.rename.is_none()
            && (pointed.is_some() && !self.by_key || keyed.is_some());
        let mut more = near(
            &mut self.lens.m,
            f32::from(u8::from(on)),
            if on { 14.0 } else { 10.0 },
            dt,
            0.004,
        );
        if !on {
            return more;
        }
        if let Some(to) = keyed {
            if self.lens.m < 0.05 {
                self.lens.c = to;
            } else {
                more |= near(&mut self.lens.c, to, 17.0, dt, 0.2);
            }
        } else if let Some((_, y)) = pointed {
            let y = (y - self.frame().pane.y0) as f32 + self.scroll;
            let c = self.under(y / self.look.px(1.0));
            if libm::fabsf(c - self.lens.c) > 0.01 {
                self.lens.c = c;
                more = true;
            }
        }
        more
    }

    /// When something is to be done by itself next.
    pub fn next_ms(&self) -> Option<u64> {
        let toast = self.toast.as_ref().map(|toast| toast.until);
        [
            Some(self.search_at),
            Some(self.newest_at),
            toast,
            (self.bar > 0.0).then_some(self.bar_until),
        ]
        .into_iter()
        .flatten()
        .filter(|&at| at > self.now)
        .min()
    }

    /// Nothing lies over the files.
    pub fn quiet(&self) -> bool {
        self.menu.is_none()
            && self.large.is_none()
            && self.question.is_none()
            && self.carry.is_none()
            && self.rubber.is_none()
    }

    // ---- Signs that move once.

    pub fn play(&mut self, zone: Zone) {
        if self.still {
            return;
        }
        self.played.retain(|(one, _)| *one != zone);
        self.played.push((zone, self.now));
        self.moving = true;
    }

    /// How long ago the pointer came there, while that is not long.
    pub fn since(&self, zone: Zone) -> Option<u64> {
        let since = self.played.iter().find(|(one, _)| *one == zone)?.1;
        Some(self.now.saturating_sub(since))
    }

    /// How long ago the sign there began to move, while it does.
    pub fn moved(&self, zone: Zone, sign: Sign) -> Option<u32> {
        let since = self.played.iter().find(|(one, _)| *one == zone)?.1;
        let ms = self.now.saturating_sub(since) as u32;
        (ms < sign.motion_ms()).then_some(ms)
    }

    // ---- Going from place to place.

    pub fn folder(&self) -> &Name {
        match &self.at {
            Where::Folder(path) => path,
            _ => &self.left,
        }
    }

    pub fn go(&mut self, to: Where, keeper: &mut dyn Keeper) {
        if to == self.at {
            return;
        }
        if let Where::Folder(path) = &self.at {
            self.left = path.clone();
        }
        self.way = None;
        self.home = None;
        if let (Where::Folder(from), Where::Folder(path)) = (&self.at, &to)
            && !self.list
        {
            if let Some(slot) = self
                .slots
                .iter()
                .find(|slot| slot.stays && slot.file.path == *path)
            {
                let art = slot.at;
                self.way = Some(Card {
                    x: art.x + art.w * 0.25,
                    y: art.y - self.scroll + art.art * 0.25,
                    w: art.w * 0.5,
                    h: art.art * 0.5,
                    art: 0.0,
                });
            } else if kinds::lies_in(from, path) {
                // The folder of `path` that was looked into.
                let deep = path.len() + 1;
                let end = from[deep.min(from.len())..]
                    .iter()
                    .position(|&byte| byte == b'/')
                    .map_or(from.len(), |at| deep + at);
                self.home = Some(from[..end].to_vec());
            }
        }
        // The cards that go keep their place on the screen.
        let scroll = self.scroll;
        for slot in &mut self.slots {
            slot.at.y -= scroll;
            slot.to.y -= scroll;
        }
        if !matches!(to, Where::Found(_)) {
            self.search.clear();
            self.searching = false;
            self.search_at = 0;
        }
        self.at = to;
        self.scroll = 0.0;
        self.scroll_to = 0.0;
        self.picked.clear();
        self.anchor = None;
        self.focus = None;
        self.rename = None;
        self.menu = None;
        self.waiting = true;
        self.more = 0;
        self.files.clear();
        self.lens.to = None;
        self.dirty = true;
        // What the last place was asked for is not wanted any more.
        let stale: Vec<u32> = self
            .waits
            .iter()
            .filter(|(_, wait)| matches!(wait, Wait::List { .. }))
            .map(|(&id, _)| id)
            .collect();
        for id in stale {
            self.waits.remove(&id);
            keeper.ask(&Ask::Stop(id));
        }
        self.list_it(keeper);
        self.watch(keeper);
        self.recent.clear();
        self.ask_newest(keeper);
    }

    pub fn can_go_up(&self) -> bool {
        self.at != Where::Folder(self.top.clone())
    }

    pub fn up(&mut self, keeper: &mut dyn Keeper) {
        let to = match &self.at {
            Where::Folder(path) if *path == self.top => return,
            Where::Folder(path) => kinds::parent(path).to_vec(),
            _ => self.left.clone(),
        };
        let from = self.folder().clone();
        self.go(Where::Folder(to), keeper);
        self.focus = Some(from);
    }

    /// The names of the folders from the top down to the one on show.
    pub fn crumbs(&self) -> Vec<(Name, String)> {
        let mut out = alloc::vec![(self.top.clone(), String::from("ホーム"))];
        if let Where::Folder(path) = &self.at {
            let mut at = self.top.clone();
            let rest = path.strip_prefix(&self.top[..]).unwrap_or_default();
            for name in rest
                .split(|&byte| byte == b'/')
                .filter(|name| !name.is_empty())
            {
                at = kinds::joined(&at, name);
                out.push((at.clone(), kinds::shown(name)));
            }
        }
        out
    }

    fn look_up(&mut self, keeper: &mut dyn Keeper) {
        let words = self.search.text();
        let to = if words.trim().is_empty() {
            Where::Folder(self.left.clone())
        } else {
            Where::Found(words)
        };
        if to == self.at {
            return;
        }
        if let (Where::Found(_), Where::Found(_)) = (&self.at, &to) {
            // The cards that are found again stay.
            self.at = to;
            self.waiting = true;
            self.list_it(keeper);
            return;
        }
        let on = self.searching;
        self.go(to, keeper);
        self.searching = on;
    }

    // ---- What is picked.

    pub fn slot(&self, id: u32) -> Option<&Slot> {
        self.slots.iter().find(|slot| slot.id == id && slot.stays)
    }

    fn place_of(&self, path: &[u8]) -> Option<usize> {
        self.files.iter().position(|file| file.path == path)
    }

    pub fn picked_files(&self) -> Vec<Arc<File>> {
        self.files
            .iter()
            .filter(|file| self.picked.contains(&file.path))
            .cloned()
            .collect()
    }

    fn pick_only(&mut self, path: &[u8]) {
        self.picked.clear();
        self.picked.insert(path.to_vec());
        self.anchor = Some(path.to_vec());
        self.focus = Some(path.to_vec());
        self.dirty = true;
    }

    fn toggle(&mut self, path: &[u8]) {
        if !self.picked.remove(path) {
            self.picked.insert(path.to_vec());
        }
        self.anchor = Some(path.to_vec());
        self.focus = Some(path.to_vec());
        self.dirty = true;
    }

    fn pick_to(&mut self, path: &[u8]) {
        let from = self.anchor.as_ref().and_then(|path| self.place_of(path));
        let (Some(a), Some(b)) = (from, self.place_of(path)) else {
            return self.pick_only(path);
        };
        self.picked = self.files[a.min(b)..=a.max(b)]
            .iter()
            .map(|file| file.path.clone())
            .collect();
        self.focus = Some(path.to_vec());
        self.dirty = true;
    }

    /// Scrolls so that a file is seen.
    fn reveal(&mut self, path: &[u8]) {
        let Some(slot) = self
            .slots
            .iter()
            .find(|slot| slot.stays && slot.file.path == path)
        else {
            return;
        };
        let (top, foot) = (slot.to.y, slot.to.y + slot.to.h);
        let (high, edge) = (self.pane_size().1, self.look.px(8.0));
        if top - edge < self.scroll_to {
            self.scroll_to = top - edge;
        } else if foot + edge > self.scroll_to + high {
            self.scroll_to = foot + edge - high;
        }
        self.scroll_to = self.scroll_to.clamp(0.0, self.deep());
        self.moving = true;
    }

    /// The file the keys go to from the one they are at.
    fn step(&mut self, key: &KeyEvent, shift: bool) {
        let many = self.files.len();
        if many == 0 {
            return;
        }
        let at = self.focus.as_ref().and_then(|path| self.place_of(path));
        let to = match (key, at) {
            (KeyEvent::Home, _) => 0,
            (KeyEvent::End, _) => many - 1,
            (_, None) => 0,
            (KeyEvent::Left, Some(at)) => at.saturating_sub(1),
            (KeyEvent::Right, Some(at)) => (at + 1).min(many - 1),
            (KeyEvent::Up, Some(at)) if self.list => at.saturating_sub(1),
            (KeyEvent::Down, Some(at)) if self.list => (at + 1).min(many - 1),
            (KeyEvent::PageUp | KeyEvent::PageDown, Some(at)) if self.list => {
                let page = (self.pane_size().1 / self.look.px(PITCH)) as usize;
                if matches!(key, KeyEvent::PageUp) {
                    at.saturating_sub(page)
                } else {
                    (at + page).min(many - 1)
                }
            }
            (_, Some(at)) => {
                let down = matches!(key, KeyEvent::Down | KeyEvent::PageDown);
                let far = if matches!(key, KeyEvent::PageUp | KeyEvent::PageDown) {
                    self.pane_size().1 * 0.8
                } else {
                    0.0
                };
                self.beside(at, down, far)
            }
        };
        let path = self.files[to].path.clone();
        if shift {
            if self.anchor.is_none() {
                self.anchor = self.focus.clone();
            }
            self.pick_to(&path);
        } else {
            self.pick_only(&path);
        }
        self.lens.to = Some((to as f32 + 0.5) * PITCH);
        self.reveal(&path);
    }

    /// The card below or above the one at `at`.
    fn beside(&self, at: usize, down: bool, far: f32) -> usize {
        let places: Vec<Card> = self.places().0;
        let me = places[at];
        let middle = me.x + me.w / 2.0;
        let mut best = (f32::MAX, at);
        for (one, card) in places.iter().enumerate() {
            let gap = if down {
                card.y - (me.y + me.h) - far
            } else {
                me.y - (card.y + card.h) - far
            };
            if one == at || gap < -1.0 {
                continue;
            }
            let off = gap * 4.0 + libm::fabsf(card.x + card.w / 2.0 - middle);
            if off < best.0 {
                best = (off, one);
            }
        }
        if best.1 == at && far > 0.0 {
            return if down { places.len() - 1 } else { 0 };
        }
        best.1
    }

    // ---- What is done with it.

    pub fn say(&mut self, text: &str, bad: bool, undo: bool) {
        self.toast = Some(Toast {
            text: Arc::from(text),
            bad,
            share: None,
            undo,
            since: self.now,
            until: self.now + if undo || bad { TOAST_UNDO_MS } else { TOAST_MS },
        });
        self.dirty = true;
        self.moving = true;
    }

    fn work(&mut self, what: What, ask: &Ask, said: &str, keeper: &mut dyn Keeper) {
        let Some(id) = keeper.ask(ask) else {
            return self.say(
                "ファイルを扱うプログラムの用意ができていません",
                true,
                false,
            );
        };
        self.waits.insert(id, Wait::Work(what));
        if !said.is_empty() {
            self.toast = Some(Toast {
                text: Arc::from(said),
                bad: false,
                share: Some((0.0, id)),
                undo: false,
                since: self.now,
                until: 0,
            });
        }
        self.dirty = true;
        self.moving = true;
    }

    /// Files go into a folder, or copies of them.
    fn put(&mut self, paths: &[Name], folder: &[u8], copies: bool, keeper: &mut dyn Keeper) {
        let pairs: Vec<(Name, Name)> = paths
            .iter()
            .map(|path| (path.clone(), kinds::joined(folder, kinds::last(path))))
            .filter(|(from, to)| copies || from != to)
            .collect();
        if pairs.is_empty() {
            return;
        }
        let many = pairs.len();
        if copies {
            let said = format!("{many}個をコピーしています");
            self.work(What::Copy, &Ask::Copy(&pairs), &said, keeper);
        } else {
            self.work(What::Move, &Ask::Move(&pairs), "", keeper);
        }
    }

    /// The deeds that can be done with what is picked, for the panel at the
    /// right.
    pub fn picked_deeds(&self) -> Vec<Deed> {
        if self.picked.is_empty() {
            return if self.at == Where::Bin && !self.files.is_empty() {
                alloc::vec![Deed::Empty]
            } else {
                Vec::new()
            };
        }
        if self.at == Where::Bin {
            return alloc::vec![Deed::Restore, Deed::Destroy];
        }
        let one = self.picked.len() == 1;
        let mut out = Vec::new();
        if one {
            out.push(Deed::Open);
        }
        if one && matches!(self.at, Where::Found(_)) {
            out.push(Deed::Show);
        }
        out.extend([Deed::Copy, Deed::Cut]);
        if one {
            out.push(Deed::Rename);
        }
        out.push(Deed::Throw);
        out
    }

    fn menu_rows(&self, on_file: bool) -> Vec<Row> {
        let row = |deed: Deed, live: bool, apart: bool| Row {
            deed,
            live,
            on: false,
            apart,
        };
        if on_file {
            return self
                .picked_deeds()
                .into_iter()
                .map(|deed| {
                    row(
                        deed,
                        true,
                        matches!(
                            deed,
                            Deed::Copy | Deed::Rename | Deed::Destroy | Deed::Throw
                        ),
                    )
                })
                .collect();
        }
        if self.at == Where::Bin {
            return alloc::vec![
                row(Deed::All, !self.files.is_empty(), false),
                row(Deed::Empty, !self.files.is_empty(), true),
            ];
        }
        let here = matches!(self.at, Where::Folder(_));
        alloc::vec![
            row(Deed::NewFolder, here, false),
            row(Deed::Paste, here && self.clip.is_some(), false),
            row(Deed::All, !self.files.is_empty(), true),
            row(Deed::Undo, !self.back.is_empty(), false),
        ]
    }

    pub fn act(&mut self, deed: Deed, keeper: &mut dyn Keeper) {
        self.menu = None;
        self.dirty = true;
        let picked: Vec<Name> = self
            .picked_files()
            .iter()
            .map(|file| file.path.clone())
            .collect();
        let top = self.top.clone();
        let keys = |paths: &[Name]| -> Vec<Name> {
            paths
                .iter()
                .map(|path| kinds::last(path).to_vec())
                .collect()
        };
        match deed {
            Deed::Open => {
                if let Some(file) = self.picked_files().first().cloned() {
                    self.open_file(&file, keeper);
                }
            }
            Deed::Show => {
                if let Some(file) = self.picked_files().first().cloned() {
                    self.show_it(&file, keeper);
                }
            }
            Deed::Copy | Deed::Cut if !picked.is_empty() && self.at != Where::Bin => {
                let said: Vec<String> = picked.iter().map(|path| kinds::shown(path)).collect();
                self.acts.push(Act::Text(said.join("\n")));
                let cut = deed == Deed::Cut;
                let what = if cut {
                    "切り取りました"
                } else {
                    "コピーしました"
                };
                let many = picked.len();
                self.clip = Some((picked, cut));
                let text = format!("{many}個を{what}。入れたい場所で貼り付けてください");
                self.say(&text, false, false);
            }
            Deed::Paste => {
                let Where::Folder(folder) = self.at.clone() else {
                    return;
                };
                if let Some((paths, cut)) = self.clip.clone() {
                    if cut {
                        self.clip = None;
                    }
                    self.put(&paths, &folder, !cut, keeper);
                }
            }
            Deed::Rename => self.begin_rename(),
            Deed::Throw if !picked.is_empty() => {
                if self.at == Where::Bin {
                    return self.act(Deed::Destroy, keeper);
                }
                let ask = Ask::Throw {
                    top: &top,
                    paths: &picked,
                };
                self.work(What::Throw, &ask, "", keeper);
            }
            Deed::Restore if !picked.is_empty() => {
                let ask = Ask::Restore {
                    top: &top,
                    keys: &keys(&picked),
                };
                self.work(What::Restore, &ask, "", keeper);
            }
            Deed::Destroy | Deed::Empty => {
                let many = if deed == Deed::Empty {
                    self.files.len()
                } else {
                    picked.len()
                };
                if many > 0 {
                    self.question = Some(Question {
                        text: format!("{many}個を完全に消しますか？"),
                        deed,
                        since: self.now,
                    });
                    self.moving = true;
                }
            }
            Deed::NewFolder => {
                let Where::Folder(folder) = self.at.clone() else {
                    return;
                };
                let ask = Ask::NewFolder {
                    folder: &folder,
                    name: "新しいフォルダー",
                };
                self.work(What::NewFolder, &ask, "", keeper);
            }
            Deed::All => {
                self.picked = self.files.iter().map(|file| file.path.clone()).collect();
            }
            Deed::None => {
                self.picked.clear();
            }
            Deed::Undo => self.undo(keeper),
            Deed::Sort(order) => {
                self.order = order;
                let files = core::mem::take(&mut self.files);
                self.arrived(files, self.more);
            }
            _ => {}
        }
    }

    /// Goes to where a file lies, and picks it there.
    fn show_it(&mut self, file: &File, keeper: &mut dyn Keeper) {
        let to = Where::Folder(file.place.clone());
        if self.at == to || self.at == Where::Bin {
            self.pick_only(&file.path);
            return self.reveal(&file.path);
        }
        self.go(to, keeper);
        self.select = alloc::vec![file.path.clone()];
    }

    /// What was asked about is done now.
    fn answered(&mut self, yes: bool, keeper: &mut dyn Keeper) {
        let Some(asked) = self.question.take() else {
            return;
        };
        self.dirty = true;
        if !yes {
            return;
        }
        let files = if asked.deed == Deed::Empty {
            self.files.clone()
        } else {
            self.picked_files()
        };
        let keys: Vec<Name> = files.iter().map(|file| file.name().to_vec()).collect();
        let top = self.top.clone();
        let ask = Ask::Destroy {
            top: &top,
            keys: &keys,
        };
        self.work(What::Destroy, &ask, "", keeper);
    }

    fn undo(&mut self, keeper: &mut dyn Keeper) {
        let Some(back) = self.back.pop() else {
            return self.say("元に戻せることはありません", false, false);
        };
        let top = self.top.clone();
        let ask = match &back {
            Back::Move(pairs) => Ask::Move(pairs),
            Back::Throw(paths) => Ask::Throw { top: &top, paths },
            Back::Restore(keys) => Ask::Restore { top: &top, keys },
            Back::Rename(path, name) => Ask::Rename { path, name },
        };
        self.work(What::Undo, &ask, "", keeper);
    }

    fn begin_rename(&mut self) {
        let [file] = &self.picked_files()[..] else {
            return;
        };
        if self.at == Where::Bin {
            return;
        }
        let mut field = Field::new(&file.said);
        let end = kinds::ending(&file.said);
        let long = file.said.chars().count();
        let stem = if end.is_empty() || file.is_folder() {
            long
        } else {
            long - end.chars().count() - 1
        };
        field.pick(0, stem);
        field.composer.set_enabled(self.search.composer.enabled());
        self.reveal(&file.path.clone());
        self.rename = Some(Rename {
            path: file.path.clone(),
            field,
        });
        self.dirty = true;
    }

    /// The file gets the name that was written. When it cannot, that is said,
    /// and with `stay` the line stays for another one.
    fn end_rename(&mut self, stay: bool, keeper: &mut dyn Keeper) {
        let Some(mut rename) = self.rename.take() else {
            return;
        };
        self.dirty = true;
        rename.field.finish();
        let name = rename.field.text();
        let name = name.trim();
        let old = kinds::shown(kinds::last(&rename.path));
        if name.is_empty() || name == old {
            return;
        }
        let to = kinds::joined(kinds::parent(&rename.path), name.as_bytes());
        let why = if name.contains('/') {
            Some(String::from("名前に「/」は使えません"))
        } else if self.files.iter().any(|file| file.path == to) {
            Some(format!("「{name}」はもうあります"))
        } else {
            None
        };
        if let Some(why) = why {
            self.say(&why, true, false);
            if stay {
                self.rename = Some(rename);
            }
            return;
        }
        // The new name shows at once; it goes back when the disk refuses it.
        for slot in &mut self.slots {
            if slot.file.path == rename.path {
                let mut file = File::clone(&slot.file);
                file.said = Arc::from(name);
                slot.file = Arc::new(file);
            }
        }
        self.select = alloc::vec![to];
        let ask = Ask::Rename {
            path: &rename.path,
            name,
        };
        self.work(What::Rename, &ask, "", keeper);
    }

    pub fn open_file(&mut self, file: &Arc<File>, keeper: &mut dyn Keeper) {
        if self.at == Where::Bin {
            return;
        }
        if file.is_folder() {
            return self.go(Where::Folder(file.path.clone()), keeper);
        }
        let pane = self.frame().pane;
        let from = self
            .slots
            .iter()
            .find(|slot| slot.stays && slot.file.path == file.path)
            .map(|slot| {
                let w = if self.list {
                    slot.at.art * 2.4
                } else {
                    slot.at.w
                };
                Place::new(
                    slot.at.x + pane.x0 as f32,
                    slot.at.y + pane.y0 as f32 - self.scroll,
                    w,
                    slot.at.art,
                )
            });
        self.large = Some(Large {
            from,
            ..Large::new(file.clone(), if self.still { 1.0 } else { 0.0 })
        });
        self.dirty = true;
        self.moving = true;
    }

    /// The file before or after the one that is looked at.
    fn turn(&mut self, by: isize) {
        let files: Vec<&Arc<File>> = self.files.iter().filter(|file| !file.is_folder()).collect();
        let Some(large) = &mut self.large else {
            return;
        };
        let Some(at) = files.iter().position(|file| file.path == large.file.path) else {
            return;
        };
        let to = (at as isize + by).rem_euclid(files.len() as isize) as usize;
        let path = files[to].path.clone();
        *large = Large::new(files[to].clone(), large.v);
        self.pick_only(&path);
        self.reveal(&path);
    }

    fn close_large(&mut self) {
        let Some(large) = &mut self.large else {
            return;
        };
        large.closing = true;
        let path = large.file.path.clone();
        let pane = self.frame().pane;
        let scroll = self.scroll;
        let from = self
            .slots
            .iter()
            .find(|slot| slot.stays && slot.file.path == path)
            .map(|slot| {
                let w = if self.list {
                    slot.at.art * 2.4
                } else {
                    slot.at.w
                };
                Place::new(
                    slot.at.x + pane.x0 as f32,
                    slot.at.y + pane.y0 as f32 - scroll,
                    w,
                    slot.at.art,
                )
            });
        if let Some(large) = &mut self.large {
            large.from = from;
        }
        if self.still {
            self.large = None;
        }
        self.dirty = true;
        self.moving = true;
    }

    // ---- Keys.

    /// Whether what is written goes into a line of the window.
    pub fn line(&mut self) -> Option<&mut Field> {
        if let Some(rename) = &mut self.rename {
            return Some(&mut rename.field);
        }
        self.searching.then_some(&mut self.search)
    }

    pub fn composing(&self) -> bool {
        let line = match &self.rename {
            Some(rename) => &rename.field,
            None => &self.search,
        };
        !line.composer.preedit().is_empty()
    }

    pub fn kana(&self) -> bool {
        match &self.rename {
            Some(rename) => rename.field.composer.enabled(),
            None => self.search.composer.enabled(),
        }
    }

    pub fn key(&mut self, key: KeyEvent, shift: bool, paste: &str, keeper: &mut dyn Keeper) {
        self.dirty = true;
        self.moving = true;
        if self.question.is_some() {
            match key {
                KeyEvent::Enter => self.answered(true, keeper),
                KeyEvent::Esc => self.answered(false, keeper),
                _ => {}
            }
            return;
        }
        if self.menu.is_some() {
            return self.menu_key(&key, keeper);
        }
        if self.rename.is_some() {
            return self.rename_key(&key, shift, paste, keeper);
        }
        if self.large.is_some() {
            return self.large_key(&key, keeper);
        }
        if self.searching && self.search_key(&key, shift, paste) {
            return;
        }
        self.by_key = true;
        match key {
            KeyEvent::Left
            | KeyEvent::Right
            | KeyEvent::Up
            | KeyEvent::Down
            | KeyEvent::Home
            | KeyEvent::End
            | KeyEvent::PageUp
            | KeyEvent::PageDown => self.step(&key, shift),
            KeyEvent::Enter => self.act(Deed::Open, keeper),
            KeyEvent::Char(' ') if !self.kana() => self.act(Deed::Open, keeper),
            KeyEvent::Esc => {
                if self.picked.is_empty() && !matches!(self.at, Where::Folder(_)) {
                    self.up(keeper);
                }
                self.picked.clear();
            }
            KeyEvent::Backspace => self.up(keeper),
            KeyEvent::Delete => self.act(Deed::Throw, keeper),
            KeyEvent::F2 => self.act(Deed::Rename, keeper),
            KeyEvent::F5 => self.refresh(keeper),
            KeyEvent::CtrlC => self.act(Deed::Copy, keeper),
            KeyEvent::CtrlX => self.act(Deed::Cut, keeper),
            KeyEvent::CtrlV => self.act(Deed::Paste, keeper),
            KeyEvent::CtrlZ => self.act(Deed::Undo, keeper),
            KeyEvent::CtrlA => self.act(Deed::All, keeper),
            KeyEvent::CtrlN => self.act(Deed::NewFolder, keeper),
            KeyEvent::CtrlF => {
                self.searching = true;
                self.play(Zone::Search);
            }
            KeyEvent::CtrlL => self.set_list(!self.list),
            KeyEvent::Char(_)
            | KeyEvent::ImeToggle
            | KeyEvent::ImeOn
            | KeyEvent::ImeOff
            | KeyEvent::ImeConvert
            | KeyEvent::ImeNonConvert => {
                // What is written with nothing to write into is looked for.
                self.searching |= matches!(key, KeyEvent::Char(_));
                self.search_key(&key, shift, paste);
            }
            _ => {}
        }
    }

    fn search_key(&mut self, key: &KeyEvent, shift: bool, paste: &str) -> bool {
        match self.search.key(key, shift) {
            Did::Changed => self.search_at = self.now + 160,
            Did::Looked => {}
            Did::Copied(text) => {
                self.acts.push(Act::Text(text));
                self.search_at = self.now + 160;
            }
            Did::Paste => {
                let chars: Vec<char> = paste.chars().collect();
                self.search.insert(&chars);
                self.search_at = self.now + 160;
            }
            Did::Entered => {
                self.search_at = self.now.max(1);
                self.searching = false;
            }
            Did::Left => {
                self.searching = false;
                self.search.clear();
                self.search_at = self.now.max(1);
            }
            Did::Nothing => {
                if matches!(key, KeyEvent::Down | KeyEvent::Up) {
                    self.searching = false;
                }
                return false;
            }
        }
        true
    }

    fn rename_key(&mut self, key: &KeyEvent, shift: bool, paste: &str, keeper: &mut dyn Keeper) {
        let Some(rename) = &mut self.rename else {
            return;
        };
        match rename.field.key(key, shift) {
            Did::Entered => self.end_rename(true, keeper),
            Did::Left => self.rename = None,
            Did::Copied(text) => self.acts.push(Act::Text(text)),
            Did::Paste => {
                let chars: Vec<char> = paste.chars().collect();
                rename.field.insert(&chars);
            }
            _ => {}
        }
    }

    fn large_key(&mut self, key: &KeyEvent, keeper: &mut dyn Keeper) {
        let by = self.look.px(60.0);
        let page = self.size.1 as f32 * 0.7;
        match key {
            KeyEvent::Esc | KeyEvent::Enter | KeyEvent::Char(' ') | KeyEvent::Backspace => {
                self.close_large();
            }
            KeyEvent::Left => self.turn(-1),
            KeyEvent::Right => self.turn(1),
            KeyEvent::Up => self.roll(-by),
            KeyEvent::Down => self.roll(by),
            KeyEvent::PageUp => self.roll(-page),
            KeyEvent::PageDown => self.roll(page),
            KeyEvent::Home => self.roll(f32::MIN),
            KeyEvent::Delete => {
                self.close_large();
                self.act(Deed::Throw, keeper);
            }
            KeyEvent::CtrlC => self.act(Deed::Copy, keeper),
            _ => {}
        }
    }

    /// Moves the text that is looked at.
    fn roll(&mut self, by: f32) {
        let deep = self.sheet_deep();
        if let Some(large) = &mut self.large {
            large.scroll = (large.scroll + by).clamp(0.0, deep);
        }
    }

    /// Where the paper lies that a text is read on.
    pub fn sheet(&self) -> Place {
        let head = self.frame().head.y1 as f32;
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let look = &self.look;
        let wide = (w - 2.0 * look.whole(70.0)).min(look.whole(860.0));
        let y = head + look.whole(8.0);
        Place::new(
            libm::roundf((w - wide) / 2.0),
            y,
            wide,
            (h - y - look.whole(54.0)).max(40.0),
        )
    }

    /// How far the text on it can be moved.
    pub fn sheet_deep(&self) -> f32 {
        let Some(large) = &self.large else {
            return 0.0;
        };
        let (_, pitch, pad) = view::sheet_text(&self.look, large.file.kind);
        (large.many() as f32 * pitch + 2.0 * pad - self.sheet().h).max(0.0)
    }

    /// Breaks the text that is looked at into lines as long as the paper is
    /// wide.
    pub fn unfold(&mut self, album: &mut Album) {
        let sheet = self.sheet();
        let look = self.look;
        let Some(large) = &mut self.large else {
            return;
        };
        if !large.file.kind.is_text() {
            return;
        }
        match album.text(&large.file) {
            Some(Ok(text)) => {
                let of = (Arc::as_ptr(&text).cast::<u8>() as usize, sheet.w as i32);
                if large.of != of {
                    let (style, _, pad) = view::sheet_text(&look, large.file.kind);
                    let room = (sheet.w - 2.0 * pad) as i32;
                    if large.file.kind == Kind::Table {
                        let cell = look.whole(12.0);
                        large.rows = art::rows(&text, usize::MAX);
                        let least = look.whole(64.0);
                        large.columns = art::columns(&large.rows, style, cell, least, sheet.w);
                    } else {
                        large.lines = art::broken(&text, style, room, usize::MAX);
                    }
                    large.of = of;
                    large.why = None;
                }
            }
            Some(Err(why)) => large.why = Some(why),
            None => {}
        }
        let deep = self.sheet_deep();
        if let Some(large) = &mut self.large {
            large.scroll = large.scroll.min(deep);
        }
    }

    fn menu_key(&mut self, key: &KeyEvent, keeper: &mut dyn Keeper) {
        let Some(menu) = &mut self.menu else {
            return;
        };
        let live: Vec<usize> = (0..menu.rows.len())
            .filter(|&at| menu.rows[at].live)
            .collect();
        let at = menu
            .over
            .and_then(|over| live.iter().position(|&one| one == over));
        match key {
            KeyEvent::Down => {
                let to = at.map_or(0, |at| (at + 1) % live.len().max(1));
                menu.over = live.get(to).copied();
            }
            KeyEvent::Up => {
                let to = at
                    .unwrap_or(0)
                    .checked_sub(1)
                    .unwrap_or(live.len().max(1) - 1);
                menu.over = live.get(to).copied();
            }
            KeyEvent::Enter | KeyEvent::Char(' ') => {
                if let Some(at) = menu.over {
                    let deed = menu.rows[at].deed;
                    self.act(deed, keeper);
                }
            }
            KeyEvent::Esc | KeyEvent::Tab => self.menu = None,
            _ => {}
        }
    }

    pub fn set_list(&mut self, list: bool) {
        if self.list == list {
            return;
        }
        self.list = list;
        self.lens = Lens::default();
        let seen = self.focus.clone();
        self.arrange();
        self.scroll_to = self.scroll_to.clamp(0.0, self.deep());
        if let Some(path) = seen {
            self.reveal(&path);
        }
        self.play(if list { Zone::List } else { Zone::Grid });
    }

    // ---- The pointer.

    pub fn zone_at(&self, x: i32, y: i32) -> Zone {
        self.zones
            .iter()
            .rev()
            .find(|(area, _)| area.holds(x, y))
            .map_or(Zone::Nothing, |(_, zone)| *zone)
    }

    /// The pointer is here with no button held.
    pub fn hover(&mut self, x: i32, y: i32) {
        if self.mouse == Some((x, y)) {
            return;
        }
        self.mouse = Some((x, y));
        self.by_key = false;
        self.settle_hover(x, y);
        if self.list && self.quiet() {
            self.moving = true;
        }
    }

    fn settle_hover(&mut self, x: i32, y: i32) {
        let zone = self.zone_at(x, y);
        if zone == self.hover {
            return;
        }
        let was = core::mem::replace(&mut self.hover, zone);
        let same = |a: Zone, b: Zone| match (a, b) {
            (
                Zone::Card(a) | Zone::Check(a) | Zone::Name(a),
                Zone::Card(b) | Zone::Check(b) | Zone::Name(b),
            ) => a == b,
            _ => false,
        };
        if !same(was, zone) || matches!(zone, Zone::Check(_)) {
            self.play(zone);
        }
        if let (Zone::Menu(at), Some(menu)) = (zone, &mut self.menu) {
            menu.over = menu.rows[usize::from(at)].live.then_some(usize::from(at));
        }
        if zone == Zone::Bar {
            self.bar_until = self.now + 1200;
        }
        self.dirty = true;
        self.moving = true;
    }

    /// The pointer went away.
    pub fn leave(&mut self) {
        if self.mouse.take().is_some() {
            self.hover = Zone::Nothing;
            self.dirty = true;
            self.moving = true;
        }
    }

    pub fn press(
        &mut self,
        (x, y): (i32, i32),
        clicks: u8,
        shift: bool,
        ctrl: bool,
        keeper: &mut dyn Keeper,
    ) {
        self.hover(x, y);
        self.settle_hover(x, y);
        self.pressed = (x, y);
        self.by_key = false;
        self.dirty = true;
        self.moving = true;
        let zone = self.hover;
        self.grip = Grip::None;
        if clicks < 2 {
            self.first = zone;
        } else if zone != self.first {
            // The first press took away what was there: a folder opened, a
            // menu closed. The second was not meant for what came instead.
            return;
        }
        if self.question.is_some() {
            if let Zone::Answer(at) = zone {
                self.answered(at == 1, keeper);
            }
            return;
        }
        if self.menu.is_some() && !matches!(zone, Zone::Menu(_)) {
            self.menu = None;
            // The button that opened it closes it.
            if zone == Zone::Sort {
                return;
            }
        }
        if self.rename.is_some() && !matches!(zone, Zone::Name(_)) {
            self.end_rename(false, keeper);
        }
        if self.searching && !matches!(zone, Zone::Search | Zone::Clear) {
            self.search.finish();
            self.searching = false;
        }
        match zone {
            Zone::Head => {
                if clicks == 2 {
                    self.acts.push(Act::Grow);
                } else {
                    self.grip = Grip::Head;
                }
            }
            Zone::Back if self.large.is_some() => self.close_large(),
            Zone::Back => self.up(keeper),
            Zone::Crumb(at) => {
                if let Some((path, _)) = self.crumbs().get(usize::from(at)).cloned() {
                    self.go(Where::Folder(path), keeper);
                }
            }
            Zone::NewFolder => self.act(Deed::NewFolder, keeper),
            Zone::Sort => self.open_sort(),
            Zone::Grid => self.set_list(false),
            Zone::List => self.set_list(true),
            Zone::Search => {
                if !self.searching {
                    self.searching = true;
                    self.play(Zone::Search);
                }
                self.caret_at(x, clicks, shift);
                self.grip = Grip::Line(true);
            }
            Zone::Clear => {
                self.search.clear();
                self.search_at = self.now.max(1);
                self.searching = false;
            }
            Zone::Shrink => self.acts.push(Act::Shrink),
            Zone::Grow => self.acts.push(Act::Grow),
            Zone::Close => self.acts.push(Act::Close),
            Zone::Home => self.go(Where::Folder(self.top.clone()), keeper),
            Zone::Bin => self.go(Where::Bin, keeper),
            Zone::Rail(at) => {
                if let Some(file) = self.rail.get(usize::from(at)).cloned() {
                    self.go(Where::Folder(file.path.clone()), keeper);
                }
            }
            Zone::Pane => {
                let had = if ctrl || shift {
                    self.picked.clone()
                } else {
                    self.picked.clear();
                    BTreeSet::new()
                };
                let pane = self.frame().pane;
                let from = ((x - pane.x0) as f32, (y - pane.y0) as f32 + self.scroll);
                self.grip = Grip::Rubber { from, had };
            }
            Zone::Bar => {
                let (at, high) = self.thumb();
                let y = (y - self.frame().pane.y0) as f32;
                let off = if y >= at && y < at + high {
                    y - at
                } else {
                    high / 2.0
                };
                self.grip = Grip::Bar(off);
                self.drag(x, self.pressed.1, false);
            }
            Zone::Name(id) if self.rename.is_some() => {
                if self.slot(id).is_some_and(|slot| {
                    Some(&slot.file.path) == self.rename.as_ref().map(|r| &r.path)
                }) {
                    self.caret_at(x, clicks, shift);
                    self.grip = Grip::Line(false);
                }
            }
            Zone::Check(id) => {
                if let Some(path) = self.slot(id).map(|slot| slot.file.path.clone()) {
                    self.toggle(&path);
                    self.play(Zone::Check(id));
                }
            }
            Zone::Card(id) | Zone::Name(id) => self.press_card(id, clicks, shift, ctrl, keeper),
            Zone::Kind(kind) => {
                self.picked = self
                    .files
                    .iter()
                    .filter(|file| file.kind == kind)
                    .map(|file| file.path.clone())
                    .collect();
                self.anchor = None;
            }
            Zone::Recent(at) => {
                if let Some(file) = self.recent.get(usize::from(at)).cloned() {
                    self.show_it(&file, keeper);
                }
            }
            Zone::Picked(at) => {
                if let Some(file) = self.picked_files().get(usize::from(at)).cloned() {
                    self.toggle(&file.path);
                }
            }
            Zone::Held(at) => {
                let file = self.picked_files().first().and_then(|file| file.holds(at));
                if let Some(file) = file {
                    self.show_it(&file, keeper);
                }
            }
            Zone::Menu(at) => {
                let row = self
                    .menu
                    .as_ref()
                    .and_then(|menu| menu.rows.get(usize::from(at)).copied());
                if let Some(row) = row.filter(|row| row.live) {
                    self.act(row.deed, keeper);
                }
            }
            Zone::Deed(at) => {
                if let Some(deed) = self.deeds.get(usize::from(at)).copied() {
                    self.act(deed, keeper);
                }
            }
            Zone::Toast => {
                let toast = self.toast.as_ref().map(|toast| (toast.share, toast.undo));
                match toast {
                    Some((Some((_, id)), _)) => {
                        keeper.ask(&Ask::Stop(id));
                    }
                    Some((None, true)) => {
                        self.toast = None;
                        self.undo(keeper);
                    }
                    _ => self.toast = None,
                }
            }
            Zone::Veil | Zone::LargeClose => self.close_large(),
            Zone::LargeBack => self.turn(-1),
            Zone::LargeNext => self.turn(1),
            Zone::Answer(_) | Zone::Side | Zone::Nothing => {}
        }
    }

    fn press_card(
        &mut self,
        id: u32,
        clicks: u8,
        shift: bool,
        ctrl: bool,
        keeper: &mut dyn Keeper,
    ) {
        let Some(file) = self.slot(id).map(|slot| slot.file.clone()) else {
            return;
        };
        let path = file.path.clone();
        if ctrl {
            return self.toggle(&path);
        }
        if shift {
            return self.pick_to(&path);
        }
        if clicks >= 2 && !file.is_folder() {
            self.pick_only(&path);
            return self.open_file(&file, keeper);
        }
        let opens = file.is_folder() && self.at != Where::Bin;
        let had = self.picked.contains(&path);
        if !had && !opens {
            self.pick_only(&path);
        }
        self.grip = Grip::Card {
            path,
            alone: had && self.picked.len() > 1,
            open: opens,
        };
    }

    fn open_sort(&mut self) {
        let head = self.frame().head;
        let at = self
            .zones
            .iter()
            .find(|(_, zone)| *zone == Zone::Sort)
            .map_or((head.x1, head.y1), |(area, _)| (area.x0, area.y1));
        self.menu = Some(Menu {
            at: (at.0, at.1 + self.look.px(4.0) as i32),
            rows: Order::ALL
                .iter()
                .map(|&order| Row {
                    deed: Deed::Sort(order),
                    live: true,
                    on: order == self.order,
                    apart: false,
                })
                .collect(),
            over: None,
            since: self.now,
        });
    }

    /// The other button: what can be done with what lies there.
    pub fn menu_at(&mut self, x: i32, y: i32, keeper: &mut dyn Keeper) {
        if self.question.is_some() || self.large.is_some() {
            return;
        }
        self.menu = None;
        if self.rename.is_some() {
            self.end_rename(false, keeper);
        }
        self.hover(x, y);
        let on_file = match self.zone_at(x, y) {
            Zone::Card(id) | Zone::Check(id) | Zone::Name(id) => {
                let path = self.slot(id).map(|slot| slot.file.path.clone());
                if let Some(path) = path.filter(|path| !self.picked.contains(path)) {
                    self.pick_only(&path);
                }
                true
            }
            Zone::Pane | Zone::Bar | Zone::Side => {
                self.picked.clear();
                false
            }
            _ => return,
        };
        self.menu = Some(Menu {
            at: (x, y),
            rows: self.menu_rows(on_file),
            over: None,
            since: self.now,
        });
        self.dirty = true;
        self.moving = true;
    }

    /// The pointer moves with the button held.
    pub fn drag(&mut self, x: i32, y: i32, ctrl: bool) {
        self.mouse = Some((x, y));
        let slack = self.look.px(5.0) as i32;
        let far = (x - self.pressed.0).abs().max((y - self.pressed.1).abs()) > slack;
        let pane = self.frame().pane;
        match &self.grip {
            Grip::Head if (x, y) != self.pressed => {
                self.grip = Grip::None;
                self.acts.push(Act::Carry);
            }
            Grip::Card { path, .. } if far && self.at != Where::Bin => {
                let path = path.clone();
                if !self.picked.contains(&path) {
                    self.pick_only(&path);
                }
                let files = self.picked_files();
                // The one that is held lies on top.
                let mut shown: Vec<Arc<File>> = files
                    .iter()
                    .filter(|file| file.path != path)
                    .take(2)
                    .cloned()
                    .collect();
                shown.extend(files.iter().find(|file| file.path == path).cloned());
                self.carry = Some(Carry {
                    many: files.len(),
                    paths: files.iter().map(|file| file.path.clone()).collect(),
                    files: shown,
                    at: (x as f32, y as f32),
                    near: 0.0,
                    drop: None,
                    copies: ctrl,
                    ends: None,
                });
                self.grip = Grip::Carry;
            }
            Grip::Rubber { from, had } if far || self.rubber.is_some() => {
                let to = ((x - pane.x0) as f32, (y - pane.y0) as f32 + self.scroll);
                let (x0, x1) = (from.0.min(to.0), from.0.max(to.0));
                let (y0, y1) = (from.1.min(to.1), from.1.max(to.1));
                let had = had.clone();
                self.rubber = Some(Place::new(x0, y0, x1 - x0, y1 - y0));
                self.picked = self
                    .slots
                    .iter()
                    .filter(|slot| {
                        let at = slot.to;
                        slot.stays && at.x < x1 && at.x + at.w > x0 && at.y < y1 && at.y + at.h > y0
                    })
                    .map(|slot| slot.file.path.clone())
                    .chain(had)
                    .collect();
                self.pull(y);
            }
            Grip::Bar(off) => {
                let high = self.thumb().1;
                let room = (pane.h() as f32 - high).max(1.0);
                let at = ((y - pane.y0) as f32 - off).clamp(0.0, room);
                self.scroll_to = at / room * self.deep();
                self.scroll = self.scroll_to;
            }
            Grip::Line(_) => self.caret_at(x, 1, true),
            Grip::Carry => {
                let zone = self.zone_at(x, y);
                let drop = self.drop_at(zone);
                if let Some(carry) = &mut self.carry {
                    carry.at = (x as f32, y as f32);
                    carry.copies = ctrl;
                    carry.drop = drop.map(|drop| (zone, drop));
                }
                self.pull(y);
            }
            _ => return,
        }
        self.dirty = true;
        self.moving = true;
    }

    /// Near its edges the pane comes along.
    fn pull(&mut self, y: i32) {
        let pane = self.frame().pane;
        let edge = self.look.px(36.0) as i32;
        let by = if y < pane.y0 + edge {
            (y - pane.y0 - edge) as f32
        } else if y > pane.y1 - edge {
            (y - pane.y1 + edge) as f32
        } else {
            return;
        };
        self.scroll_to = (self.scroll_to + by * 0.35).clamp(0.0, self.deep());
    }

    /// What becomes of the carried files when they are let go there.
    fn drop_at(&self, zone: Zone) -> Option<Drop> {
        let carry = self.carry.as_ref()?;
        let folder = match zone {
            Zone::Card(id) | Zone::Check(id) | Zone::Name(id) => {
                let slot = self.slot(id)?;
                slot.file.is_folder().then(|| slot.file.path.clone())?
            }
            Zone::Rail(at) => self.rail.get(usize::from(at))?.path.clone(),
            Zone::Home => self.top.clone(),
            Zone::Crumb(at) => self.crumbs().get(usize::from(at))?.0.clone(),
            Zone::Bin => return Some(Drop::Bin),
            _ => return None,
        };
        let fits = carry.paths.iter().all(|path| {
            !kinds::lies_in(&folder, path) && (carry.copies || kinds::parent(path) != &folder[..])
        });
        fits.then_some(Drop::Folder(folder))
    }

    /// The button is let go.
    pub fn release(&mut self, x: i32, y: i32, keeper: &mut dyn Keeper) {
        let grip = core::mem::replace(&mut self.grip, Grip::None);
        self.rubber = None;
        self.dirty = true;
        self.moving = true;
        match grip {
            Grip::Card { path, alone, open } => {
                if open {
                    self.go(Where::Folder(path), keeper);
                } else if alone {
                    self.pick_only(&path);
                }
            }
            Grip::Carry => {
                let now = self.now;
                let Some(carry) = &mut self.carry else {
                    return;
                };
                let drop = carry.drop.take();
                let target = drop
                    .as_ref()
                    .and_then(|(zone, _)| self.zones.iter().rev().find(|one| one.1 == *zone))
                    .map(|(area, _)| {
                        (
                            (area.x0 + area.x1) as f32 / 2.0,
                            (area.y0 + area.y1) as f32 / 2.0,
                        )
                    });
                let home = (self.pressed.0 as f32, self.pressed.1 as f32);
                carry.ends = Some((now, target.unwrap_or(home)));
                let (paths, copies) = (carry.paths.clone(), carry.copies);
                if self.still {
                    self.carry = None;
                }
                match drop {
                    Some((zone, Drop::Folder(folder))) => {
                        self.play(zone);
                        self.put(&paths, &folder, copies, keeper);
                    }
                    Some((zone, Drop::Bin)) => {
                        self.play(zone);
                        self.act(Deed::Throw, keeper);
                    }
                    None => {}
                }
            }
            _ => {}
        }
        self.settle_hover(x, y);
    }

    /// The button was taken away by something else.
    pub fn let_go(&mut self) {
        self.grip = Grip::None;
        self.rubber = None;
        self.carry = None;
        self.dirty = true;
    }

    pub fn holds(&self) -> bool {
        !matches!(self.grip, Grip::None)
    }

    pub fn wheel(&mut self, by: f32) {
        if self.large.is_some() {
            self.roll(by);
        } else if self.menu.is_none() && self.question.is_none() {
            self.scroll_to = (self.scroll_to + by).clamp(0.0, self.deep());
            if self.deep() > 0.0 {
                self.bar_until = self.now + 900;
            }
        }
        self.dirty = true;
        self.moving = true;
    }

    /// Where the scroll bar's thumb begins in the pane, and how high it is.
    pub fn thumb(&self) -> (f32, f32) {
        let high = self.pane_size().1;
        let long = (high * high / self.high.max(1.0)).clamp(self.look.px(36.0).min(high), high);
        let room = high - long;
        (room * self.scroll / self.deep().max(1.0), long)
    }

    /// The letter of the line that is written whose left edge is nearest.
    fn letter_at(&mut self, x: i32) -> Option<usize> {
        let written = self.written?;
        let text = self.line()?.seen().text;
        let style = written.style;
        let (at, mut pen) = ((x - written.x) * 64, 0);
        for (letter, &ch) in text.iter().enumerate().skip(written.first) {
            let step = vector::advance_q6(ch, style.face, style.px);
            if at < pen + step / 2 {
                return Some(letter);
            }
            pen += step;
        }
        Some(text.len())
    }

    /// Something else may lie under the pointer now, though it stays.
    pub fn look_again(&mut self) {
        if let Some((x, y)) = self.mouse
            && !self.holds()
        {
            self.settle_hover(x, y);
        }
    }

    /// Puts the caret of the line that is written where the pointer is.
    fn caret_at(&mut self, x: i32, clicks: u8, more: bool) {
        let Some(at) = self.letter_at(x) else {
            return;
        };
        if let Some(line) = self.line() {
            line.finish();
            if clicks >= 2 {
                line.pick(0, usize::MAX);
            } else {
                line.go(at, more);
            }
        }
    }
}

/// How long let-go files are on their way.
pub const FLIGHT_MS: u64 = 210;
