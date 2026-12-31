//! The pictures of what is on show. They are asked for one after the other,
//! those on show first, and kept while there is room.

use super::art::{self, Face, Folder, Side, Stuff};
use super::desk::Keeper;
use super::kinds::{self, File, Kind};
use super::paint::Held;
use crate::runtime::files_core::{Ask, Name, Told};
use crate::ui::shell::{Image, Place, reduced};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// What a picture is made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Use {
    Card,
    /// The band of a row.
    Row,
    /// One of the papers in a folder: on its card, in its row, and at the
    /// right of the window.
    Paper,
    Strip,
    Lead,
    /// At the right of the window: small, and as large as that allows.
    Small,
    Stage,
    /// One of several that lie there.
    Leaf,
    New,
    /// One of the papers of a folder in the place of such a small one.
    SmallPaper,
    NewPaper,
    /// To be looked at alone.
    Large,
    /// How a text begins, for its pictures.
    Text,
    /// And more of it, to be read.
    Long,
}

impl Use {
    fn is_text(self) -> bool {
        matches!(self, Self::Text | Self::Long)
    }
}

const USES: [Use; 14] = [
    Use::Large,
    Use::Stage,
    Use::Leaf,
    Use::Card,
    Use::Row,
    Use::Small,
    Use::Paper,
    Use::Strip,
    Use::Lead,
    Use::New,
    Use::SmallPaper,
    Use::NewPaper,
    Use::Text,
    Use::Long,
];

type Key = (Name, Use);

#[derive(Clone)]
enum State {
    Asked(u32),
    Here(Held<Face>),
    Text(Arc<str>),
    /// There is none, and why.
    Not(Arc<str>),
}

#[derive(Clone)]
struct Leaf {
    /// When the file was written, as far as this shows it.
    when_ms: i64,
    size: (u32, u32),
    state: State,
    /// Of the file itself.
    own: (u32, u32),
    used: u64,
    /// An older one, to be shown until this is here.
    before: Option<Held<Face>>,
}

/// Something drawn here.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Drawn {
    /// Of a text, by its file.
    Text(Name, bool, (u32, u32)),
    Kind(Kind, String, bool, (u32, u32)),
    Back((u32, u32)),
    Glass(Name, (u32, u32)),
    Several(Name, (u32, u32)),
    /// Of a larger picture of the same file.
    Less(Name, (u32, u32)),
    /// Plain paper.
    Sheet,
}

enum Work {
    Face(Held<Face>),
    Image(Held<Image>),
}

struct Made {
    work: Work,
    /// What it was made of; made again when that is another.
    of: Vec<usize>,
    used: u64,
}

struct Want {
    key: Key,
    when_ms: i64,
    size: (u32, u32),
}

/// What a folder shows.
#[derive(Clone)]
pub struct Shelf {
    pub back: Held<Image>,
    /// The front one first; those without a picture are plain paper.
    pub papers: Vec<Option<Held<Face>>>,
    pub front: Held<Image>,
}

pub struct Album {
    leaves: BTreeMap<Key, Leaf>,
    made: BTreeMap<Drawn, Made>,
    wants: Vec<Want>,
    turn: u64,
    pub stuff: Stuff,
    pub unit: f32,
}

/// So many answers are awaited at a time: the keeper goes on with the next
/// one while what it made is put on the screen.
const AT_ONCE: usize = 6;
/// Bytes of pictures that are kept when they are not on show.
const KEEP: usize = 96 << 20;
/// How much of a text its picture may need.
const HEAD: usize = 3000;
/// And how much of it can be read here.
pub const LONG_HEAD: usize = 64_000;

impl Album {
    pub fn new(stuff: Stuff, unit: f32) -> Self {
        Self {
            leaves: BTreeMap::new(),
            made: BTreeMap::new(),
            wants: Vec::new(),
            turn: 0,
            stuff,
            unit,
        }
    }

    /// The window has other colors or another scale: what was drawn for it is
    /// drawn again.
    pub fn restyle(&mut self, stuff: Stuff, unit: f32) {
        if (self.stuff, self.unit) != (stuff, unit) {
            (self.stuff, self.unit) = (stuff, unit);
            self.made.clear();
        }
    }

    /// Before a scene is built: nothing is wanted yet.
    pub fn begin(&mut self) {
        self.turn += 1;
        self.wants.clear();
    }

    /// A file, or a folder with all that lies in it, is called `to` now, or
    /// has a copy called so when it `stays`. An empty name is none.
    pub fn moved(&mut self, from: &[u8], to: &[u8], stays: bool) {
        let below = |key: &Key, path: &[u8]| !path.is_empty() && kinds::lies_in(&key.0, path);
        self.leaves.retain(|key, _| !below(key, to));
        let mut theirs: Vec<(Key, Leaf)> = Vec::new();
        for (key, leaf) in &self.leaves {
            // What is on its way was asked for by the old name.
            if below(key, from)
                && !to.is_empty()
                && let State::Here(_) | State::Text(_) | State::Not(_) = leaf.state
            {
                let mut path = to.to_vec();
                path.extend_from_slice(&key.0[from.len()..]);
                theirs.push(((path, key.1), leaf.clone()));
            }
        }
        if !stays {
            self.leaves.retain(|key, _| !below(key, from));
        }
        self.leaves.extend(theirs);
    }

    /// Whatever there is of a picture, the largest first: for as long as
    /// the right one is on its way.
    pub fn any(&self, path: &[u8]) -> Option<Held<Face>> {
        USES.into_iter()
            .filter_map(|used| self.leaves.get(&(path.to_vec(), used)))
            .find_map(|leaf| match &leaf.state {
                State::Here(face) => Some(face.clone()),
                _ => leaf.before.clone(),
            })
    }

    /// Asks for what the scene wanted and has not, and no longer for what it
    /// does not want.
    pub fn ask(&mut self, keeper: &mut dyn Keeper) {
        let turn = self.turn;
        let mut open = 0;
        self.leaves.retain(|_, leaf| match leaf.state {
            State::Asked(id) if leaf.used != turn => {
                keeper.ask(&Ask::Stop(id));
                false
            }
            State::Asked(_) => {
                open += 1;
                true
            }
            _ => true,
        });
        for want in core::mem::take(&mut self.wants) {
            if open >= AT_ONCE {
                break;
            }
            let Want { key, when_ms, size } = want;
            let ask = match key.1 {
                used if used.is_text() => Ask::Head {
                    path: &key.0,
                    most: size.0 as usize,
                },
                used => Ask::Picture {
                    path: &key.0,
                    wide: size.0,
                    high: size.1,
                    whole: used == Use::Large,
                },
            };
            let Some(id) = keeper.ask(&ask) else {
                break;
            };
            open += 1;
            let old = self.leaves.remove(&key);
            let own = old.as_ref().map_or((0, 0), |old| old.own);
            let before = old.and_then(|old| match old.state {
                State::Here(face) => Some(face),
                _ => old.before,
            });
            self.leaves.insert(
                key,
                Leaf {
                    when_ms,
                    size,
                    state: State::Asked(id),
                    own,
                    used: turn,
                    before,
                },
            );
        }
        self.tidy();
    }

    /// Takes an answer. False when it is not one to this.
    pub fn told(&mut self, id: u32, told: &Told, ground: art::Rgb) -> bool {
        let Some(leaf) = self
            .leaves
            .values_mut()
            .find(|leaf| matches!(leaf.state, State::Asked(asked) if asked == id))
        else {
            return false;
        };
        leaf.before = None;
        leaf.state = match told {
            Told::Picture {
                wide,
                high,
                size,
                rgba,
            } => {
                leaf.own = *size;
                let image = art::opaque(*wide as usize, *high as usize, rgba, ground);
                State::Here(Held::new(Face::new(image)))
            }
            Told::Head(text) => State::Text(Arc::from(text.as_str())),
            Told::Failed(why) => State::Not(Arc::from(why.as_str())),
            _ => State::Not(Arc::from("")),
        };
        true
    }

    /// The keeper is gone, and with it what it was asked for.
    pub fn lost(&mut self) {
        self.leaves
            .retain(|_, leaf| !matches!(leaf.state, State::Asked(_)));
    }

    /// Whether what there is under `key` shows the file as it is now, in this
    /// size.
    fn fits(&self, key: &Key, when_ms: i64, size: (u32, u32)) -> bool {
        self.leaves.get(key).is_some_and(|leaf| {
            let near = |a: u32, b: u32| a.abs_diff(b) <= b / 40;
            let large = if key.1.is_text() {
                leaf.size.0 >= size.0
            } else {
                near(leaf.size.0, size.0) && near(leaf.size.1, size.1)
            };
            leaf.when_ms >= when_ms && (large || matches!(leaf.state, State::Not(_)))
        })
    }

    fn leaf(&mut self, path: &[u8], used: Use, when_ms: i64, size: (u32, u32)) -> Option<&Leaf> {
        let key = (path.to_vec(), used);
        let turn = self.turn;
        if !self.fits(&key, when_ms, size) && size.0 > 0 && size.1 > 0 {
            let asked = self
                .leaves
                .get(&key)
                .is_some_and(|leaf| matches!(leaf.state, State::Asked(_)));
            // One that is on its way may come, and a text is wanted once for
            // all of its pictures.
            if !asked && self.wants.iter().all(|want| want.key != key) {
                let first = if used == Use::Large {
                    0
                } else {
                    self.wants.len()
                };
                let want = Want {
                    key: key.clone(),
                    when_ms,
                    size,
                };
                self.wants.insert(first, want);
            }
        }
        let leaf = self.leaves.get_mut(&key)?;
        leaf.used = turn;
        Some(leaf)
    }

    fn picture(
        &mut self,
        path: &[u8],
        used: Use,
        when_ms: i64,
        size: (u32, u32),
    ) -> Option<Held<Face>> {
        let leaf = self.leaf(path, used, when_ms, size)?;
        match &leaf.state {
            State::Here(face) => Some(face.clone()),
            _ => leaf.before.clone(),
        }
    }

    /// A picture of the same file that one of `size` can be made of. `None`
    /// inside while that is on its way.
    fn larger(&self, path: &[u8], when_ms: i64, size: (u32, u32)) -> Option<Option<Held<Face>>> {
        let pictures = USES.into_iter().filter(|used| !used.is_text());
        let keys: Vec<Key> = pictures.map(|used| (path.to_vec(), used)).collect();
        let serves =
            |when: i64, own: (u32, u32)| when >= when_ms && own.0 >= size.0 && own.1 >= size.1;
        let mut comes = self
            .wants
            .iter()
            .any(|want| keys.contains(&want.key) && serves(want.when_ms, want.size));
        for leaf in keys.iter().filter_map(|key| self.leaves.get(key)) {
            match &leaf.state {
                _ if !serves(leaf.when_ms, leaf.size) => {}
                State::Here(face) => return Some(Some(face.clone())),
                State::Asked(_) => comes |= leaf.used == self.turn,
                _ => {}
            }
        }
        comes.then_some(None)
    }

    /// `face` made as small as fills `size`, when that is much smaller.
    fn less(&mut self, path: &[u8], face: Held<Face>, size: (u32, u32)) -> Held<Face> {
        let (w, h) = (face.image.w, face.image.h);
        let by = (size.0 as f32 / w as f32).max(size.1 as f32 / h as f32);
        if by > 0.6 {
            return face;
        }
        let to = [w, h].map(|side| libm::ceilf(side as f32 * by) as usize);
        let key = Drawn::Less(path.to_vec(), (to[0] as u32, to[1] as u32));
        let of = alloc::vec![Arc::as_ptr(&face.0) as usize];
        self.drawn(key, of, |_, _| {
            Face::new(reduced(&face.image.px, w, (w, h), (to[0], to[1])))
        })
    }

    /// When a file was written that shows on a card, or in the folder there.
    fn written(&self, path: &[u8]) -> Option<i64> {
        [Use::Card, Use::Paper].into_iter().find_map(|used| {
            let key = (path.to_vec(), used);
            let wanted = self.wants.iter().find(|want| want.key == key);
            let leaf = self.leaves.get(&key).filter(|leaf| leaf.used == self.turn);
            wanted
                .map(|want| want.when_ms)
                .or(leaf.map(|leaf| leaf.when_ms))
        })
    }

    /// Of a picture file: how large it is itself.
    pub fn own_size(&self, path: &[u8]) -> Option<(u32, u32)> {
        USES.into_iter()
            .filter_map(|used| self.leaves.get(&(path.to_vec(), used)))
            .map(|leaf| leaf.own)
            .find(|own| own.0 > 0)
    }

    /// What a file that is no folder shows on a card or in a row of this
    /// size, in pixels. `None` while its picture is on the way.
    pub fn face(&mut self, file: &File, side: Side, size: (u32, u32)) -> Option<Held<Face>> {
        let used = match side {
            Side::Card => Use::Card,
            Side::Row => Use::Row,
        };
        self.face_for(file, side, size, used)
    }

    /// The same as a small picture beside a word.
    pub fn small(&mut self, file: &File, size: (u32, u32)) -> Option<Held<Face>> {
        self.face_for(file, Side::Row, size, Use::Small)
    }

    /// The same as one of a few leaves on a table: a text fills all of it.
    pub fn leaf_of(&mut self, file: &File, size: (u32, u32)) -> Option<Held<Face>> {
        let side = if file.kind.is_text() {
            Side::Row
        } else {
            Side::Card
        };
        self.face_for(file, side, size, Use::New)
    }

    /// The same as one of several that lie at the right of the window.
    pub fn loose(&mut self, file: &File, size: (u32, u32)) -> Option<Held<Face>> {
        self.face_for(file, Side::Card, size, Use::Leaf)
    }

    /// The same as large as the right of the window lets it be.
    pub fn stage(&mut self, file: &File, size: (u32, u32)) -> Option<Held<Face>> {
        self.face_for(file, Side::Card, size, Use::Stage)
    }

    fn face_for(
        &mut self,
        file: &File,
        side: Side,
        size: (u32, u32),
        used: Use,
    ) -> Option<Held<Face>> {
        if file.kind == Kind::Photo {
            let wanted = match side {
                Side::Card => size,
                // A row shows a slice of it.
                Side::Row => (size.0, size.1.max(size.0 * 2 / 3)),
            };
            let key = (file.path.clone(), used);
            let small = !matches!(used, Use::Card | Use::Stage);
            if small && !self.fits(&key, file.when_ms, wanted) {
                match self.larger(&file.path, file.when_ms, wanted) {
                    Some(Some(face)) => return Some(self.less(&file.path, face, wanted)),
                    Some(None) => return self.any(&file.path),
                    None => {}
                }
            }
            let found = self.picture(&file.path, used, file.when_ms, wanted);
            let refused = self
                .leaves
                .get(&key)
                .is_some_and(|leaf| matches!(leaf.state, State::Not(_)));
            if !refused {
                // One of another size is better than none.
                return found.or_else(|| self.any(&file.path));
            }
        }
        if size.0 < 4 || size.1 < 4 {
            return None;
        }
        let row = side == Side::Row;
        if file.kind.is_text() {
            let most = (HEAD as u32, 1);
            let head = match self.leaf(&file.path, Use::Text, file.when_ms, most)?.state {
                State::Text(ref head) => Some(head.clone()),
                State::Not(_) => None,
                _ => return None,
            };
            if let Some(head) = head {
                let of = alloc::vec![Arc::as_ptr(&head).cast::<u8>() as usize];
                let key = Drawn::Text(file.path.clone(), row, size);
                return Some(self.drawn(key, of, |stuff, unit| {
                    let size = (size.0 as usize, size.1 as usize);
                    art::of_kind(file.kind, &file.said, Some(&head), size, unit, side, stuff)
                }));
            }
        }
        Some(self.of_kind(file, side, size))
    }

    fn of_kind(&mut self, file: &File, side: Side, size: (u32, u32)) -> Held<Face> {
        let end = String::from(kinds::ending(&file.said));
        let key = Drawn::Kind(file.kind, end, side == Side::Row, size);
        self.drawn(key, Vec::new(), |stuff, unit| {
            let size = (size.0 as usize, size.1 as usize);
            art::of_kind(file.kind, &file.said, None, size, unit, side, stuff)
        })
    }

    /// The sign of its kind, whatever is in it.
    pub fn plain(&mut self, file: &File, size: (u32, u32)) -> Held<Face> {
        self.of_kind(file, Side::Card, size)
    }

    /// Plain paper.
    pub fn sheet(&mut self) -> Held<Face> {
        self.drawn(Drawn::Sheet, Vec::new(), |stuff, _| art::sheet(stuff))
    }

    /// The text of a file, as much of it as is worth reading here, or why
    /// there is none. How it begins, for as long as the rest is on its way.
    pub fn text(&mut self, file: &File) -> Option<Result<Arc<str>, Arc<str>>> {
        let begins = self.words(file, Use::Text, HEAD);
        if file.bytes <= HEAD as u64 {
            return begins;
        }
        self.words(file, Use::Long, LONG_HEAD).or(begins)
    }

    fn words(&mut self, file: &File, used: Use, most: usize) -> Option<Result<Arc<str>, Arc<str>>> {
        let leaf = self.leaf(&file.path, used, file.when_ms, (most as u32, 1))?;
        match &leaf.state {
            State::Text(text) => Some(Ok(text.clone())),
            State::Not(why) => Some(Err(why.clone())),
            _ => None,
        }
    }

    /// A picture as large as `size` holds, or why there is none.
    pub fn large(&mut self, file: &File, size: (u32, u32)) -> Option<Result<Held<Face>, Arc<str>>> {
        let leaf = self.leaf(&file.path, Use::Large, file.when_ms, size)?;
        match &leaf.state {
            State::Here(face) => Some(Ok(face.clone())),
            State::Not(why) => Some(Err(why.clone())),
            _ => leaf.before.clone().map(Ok),
        }
    }

    fn paper_size(&self, size: (u32, u32)) -> (u32, u32) {
        let folder = Folder::new(Place::new(0.0, 0.0, size.0 as f32, size.1 as f32));
        let (paper, _, _) = folder.paper(0, 0.0);
        (paper.w as u32, paper.h as u32)
    }

    /// What lies in a folder, as far as it is here.
    fn papers(&mut self, folder: &File, size: (u32, u32), used: Use) -> Vec<Option<Held<Face>>> {
        let many = (folder.count as usize).min(3).max(folder.held.len());
        (0..many)
            .map(|at| {
                let path = kinds::joined(&folder.path, folder.held.get(at)?);
                let when_ms = self.written(&path).unwrap_or(folder.when_ms);
                let file = File::at(path, when_ms);
                let side = if file.kind.is_text() {
                    Side::Row
                } else {
                    Side::Card
                };
                self.face_for(&file, side, size, used)
            })
            .collect()
    }

    /// What a folder shows on a card of this size, in pixels. What lies in it
    /// is made for a card of the size `most`, the largest it gets there.
    pub fn shelf(&mut self, folder: &File, size: (u32, u32), most: (u32, u32), used: Use) -> Shelf {
        let papers = self.papers(folder, self.paper_size(most), used);
        let (w, h) = (size.0 as usize, size.1 as usize);
        let back = self.image(Drawn::Back(size), Vec::new(), |stuff, unit| {
            art::back(w, h, unit, stuff)
        });
        let first = papers.first().cloned().flatten();
        let of = first
            .iter()
            .map(|face| Arc::as_ptr(&face.0) as usize)
            .collect();
        let plain = papers.first().is_some_and(Option::is_none);
        let front = self.image(
            Drawn::Glass(folder.path.clone(), size),
            of,
            |stuff, unit| {
                let at = Folder::new(Place::new(0.0, 0.0, w as f32, h as f32));
                let sheet = plain.then(|| art::sheet(stuff));
                art::glass(&at, unit, first.as_deref().or(sheet.as_ref()), stuff)
            },
        );
        Shelf {
            back,
            papers,
            front,
        }
    }

    /// What lies in a folder, in the band of its row.
    pub fn several(
        &mut self,
        folder: &File,
        size: (u32, u32),
        used: Use,
        ground: art::Rgb,
    ) -> Held<Face> {
        let each = (size.0 * 5 / 8, size.0 * 5 / 12);
        let papers: Vec<Held<Face>> = self
            .papers(folder, (each.0, each.1.max(size.1)), used)
            .into_iter()
            .flatten()
            .collect();
        let of: Vec<usize> = papers
            .iter()
            .map(|face| Arc::as_ptr(&face.0) as usize)
            .collect();
        self.drawn(
            Drawn::Several(folder.path.clone(), size),
            of,
            |stuff, unit| {
                let size = (size.0 as usize, size.1 as usize);
                if papers.is_empty() {
                    art::empty_folder(size, unit, folder.count > 0, stuff)
                } else {
                    let faces: Vec<&Face> = papers.iter().map(|face| &**face).collect();
                    art::several(&faces, size, unit, ground)
                }
            },
        )
    }

    fn work(
        &mut self,
        key: Drawn,
        of: Vec<usize>,
        make: impl FnOnce(&Stuff, f32) -> Work,
    ) -> &Work {
        let turn = self.turn;
        if self.made.get(&key).is_none_or(|made| made.of != of) {
            let work = make(&self.stuff, self.unit);
            self.made.insert(
                key.clone(),
                Made {
                    work,
                    of,
                    used: turn,
                },
            );
        }
        let made = self.made.get_mut(&key).expect("it was just put there");
        made.used = turn;
        &made.work
    }

    fn drawn(
        &mut self,
        key: Drawn,
        of: Vec<usize>,
        make: impl FnOnce(&Stuff, f32) -> Face,
    ) -> Held<Face> {
        match self.work(key, of, |stuff, unit| {
            Work::Face(Held::new(make(stuff, unit)))
        }) {
            Work::Face(face) => face.clone(),
            Work::Image(_) => Held::default(),
        }
    }

    fn image(
        &mut self,
        key: Drawn,
        of: Vec<usize>,
        make: impl FnOnce(&Stuff, f32) -> Image,
    ) -> Held<Image> {
        match self.work(key, of, |stuff, unit| {
            Work::Image(Held::new(make(stuff, unit)))
        }) {
            Work::Image(image) => image.clone(),
            Work::Face(_) => Held::default(),
        }
    }

    /// Lets go of what was not on show for the longest time, as far as all of
    /// it takes more than there is room for.
    fn tidy(&mut self) {
        let turn = self.turn;
        let of_leaf = |leaf: &Leaf| match &leaf.state {
            State::Here(face) => face.image.px.len() * 4,
            State::Text(text) => text.len(),
            _ => 0,
        };
        let of_made = |made: &Made| match &made.work {
            Work::Face(face) => face.image.px.len() * 4,
            Work::Image(image) => image.px.len() * 4,
        };
        let mut sizes: Vec<(u64, usize)> = self
            .leaves
            .values()
            .map(|leaf| (leaf.used, of_leaf(leaf)))
            .chain(self.made.values().map(|made| (made.used, of_made(made))))
            .filter(|(used, _)| *used != turn)
            .collect();
        let all: usize = sizes.iter().map(|one| one.1).sum();
        if all <= KEEP {
            return;
        }
        sizes.sort_unstable();
        let (mut left, mut until) = (all, 0);
        for (used, size) in sizes {
            if left <= KEEP * 3 / 4 {
                break;
            }
            left -= size;
            until = used;
        }
        self.leaves
            .retain(|_, leaf| leaf.used > until || matches!(leaf.state, State::Asked(_)));
        self.made.retain(|_, made| made.used > until);
    }
}
