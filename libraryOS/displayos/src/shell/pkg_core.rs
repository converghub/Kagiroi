//! The desktop's own code, and the Kernel's, at the package store's current
//! generation.
//!
//! The package of a [`Part`] holds one file: code linked to go on with the
//! data of that part as it was started (`kagiroi_pkg_format::live_code`,
//! `abi::kernel_code`). When the generation in use has a version that does not
//! run yet, [`Core`] reads it piece by piece, one per shell step, next to the
//! running code, and lets the step after the last piece run the new one.
//! Nothing is closed, saved or started again. The new version is on trial for
//! [`TRIAL_MS`]; when the desktop panics there, the version before it goes on.
//!
//! Where a version of the desktop lays data out differently, the main loop
//! rebuilds what the desktop holds before that version runs
//! (`runtime::loop::live`, `kagiroi_pkg_format::live_data`). Whether that can
//! be done is known here first, from the shapes both versions came with.
//!
//! The Kernel checks and holds its code itself; it is handed the file and told
//! which version to run. A panic of the Kernel ends every program, also on
//! trial. The Kernel is told to start the machine again then, whenever the
//! start after it knows not to try that version once more, so that a version
//! that falls at once cannot do so for ever ([`Change::again`]).
//!
//! A version that hangs, or takes the machine with it, cannot say so. What is
//! being tried therefore stands on the disk while it is ([`Note`]): a start
//! that finds such a note does not try that version again.
//!
//! A version already in memory comes back at once: `update undo` waits for
//! nothing. The started version's own code always stays.
//!
//! Pure code: [`Ground`] is what it needs of the machine.

use super::{Disk, DiskImage, SECTOR};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use ioos::image_digest::Sha256Stream;
use kagiroi_pkg_format::Sha256Digest;
use kagiroi_pkg_format::image_read::ReadAt as _;
use kagiroi_pkg_format::live_code::{BLOCK, LiveCode, PAGE, Segment};
use kagiroi_pkg_format::live_data::{Plan, Shapes};
use kagiroi_pkg_format::trial_note::{self, TrialNote, TrialState};

/// What can go on with newer code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Desktop,
    Kernel,
}

impl Part {
    pub(crate) const ALL: [Self; 2] = [Self::Desktop, Self::Kernel];

    /// Its package and the file in it.
    pub(crate) const fn package(self) -> &'static str {
        match self {
            Self::Desktop => "kagiroi-desktop",
            Self::Kernel => "kagiroi-kernel",
        }
    }

    pub(crate) const fn file(self) -> &'static str {
        match self {
            Self::Desktop => "desktop.live",
            Self::Kernel => "kernel.live",
        }
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Desktop => "デスクトップ本体",
            Self::Kernel => "カーネル",
        }
    }

    pub(crate) fn of(package: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|part| part.package() == package)
    }
}

/// How long a new version has to prove itself.
pub(crate) const TRIAL_MS: u64 = 20_000;
/// What the desktop calls the code it was started with.
pub(crate) const STARTED: &str = "起動した版";
/// Read from the disk in one step.
const READ: u64 = 256 * 1024;
/// Hashed of the running code in one step.
const OWN_PART: u64 = 1024 * 1024;
/// Blocks taken in one step; the kernel clears each.
const BLOCKS: usize = 2;

/// One version's code in memory, as the main loop needs it. It stays for the
/// whole run: what the version made may lead back to it.
#[derive(Debug, Default)]
pub(crate) struct Code {
    /// 0 is the code the program was started with.
    pub(crate) entry: u64,
    /// The places that say "held" (`live_code::word`).
    pub(crate) words: &'static [u64],
    /// `live_data::Shapes`, encoded.
    pub(crate) shapes: &'static [u8],
    /// Its code and its constants: start and length.
    pub(crate) fixed: [(u64, u64); 2],
    /// The one that came before it.
    pub(crate) older: Option<&'static Code>,
}

/// Why a version is not tried that was being tried when the machine ended.
pub(crate) const FELL: &str = "前に試したとき、終わらないうちに止まった";

/// The next step runs `to`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Change {
    pub(crate) from: &'static Code,
    pub(crate) to: &'static Code,
    /// The last one that came.
    pub(crate) newest: &'static Code,
    /// A panic brings `from` back. Without a trial, `to` ran before: values
    /// it cannot hold then begin anew.
    pub(crate) trial: bool,
    /// A machine that stops in `to` may start again by itself: `to` passed
    /// its trial, or the disk says that it is being tried.
    pub(crate) again: bool,
}

/// What became of a [`Change`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// It runs.
    Went(Rebuilt),
    /// It does not, and nothing is changed.
    Stayed(String),
    /// It ran on trial and was left.
    Left { why: String, rebuilt: Rebuilt },
}

/// What the main loop did to the values the desktop holds.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Rebuilt {
    /// Values that got a new place.
    pub(crate) made: usize,
    /// How long nothing else ran.
    pub(crate) ms: u64,
    /// What began anew, and why.
    pub(crate) anew: Vec<String>,
}

/// What the disk says of the version a generation asks for, in one block of
/// the store's free part. Each [`Part`] has a block of its own.
struct Note;

impl Note {
    /// The sectors it may lie at.
    fn places(part: Part, wanted: &Wanted, base: u64) -> impl Iterator<Item = u64> {
        trial_note::places(wanted.free, part as u64).map(move |at| (base + at) / SECTOR)
    }

    fn find(part: Part, wanted: &Wanted, disk: &mut dyn Disk, base: u64) -> Option<TrialState> {
        Self::places(part, wanted, base).find_map(|at| {
            let note = TrialNote::decode(&disk.read(at, (PAGE / SECTOR) as u32)?)?;
            (note.id == wanted.id && note.generation == wanted.generation).then_some(note.state)
        })
    }

    fn write(
        part: Part,
        wanted: &Wanted,
        (state, why): (TrialState, &str),
        disk: &mut dyn Disk,
        base: u64,
    ) -> bool {
        let block = TrialNote {
            id: wanted.id,
            generation: wanted.generation,
            state,
            why: why.to_string(),
        }
        .encode();
        Self::places(part, wanted, base).any(|at| disk.write(at, &block).is_ok())
    }
}

/// What [`Core`] needs of the machine for one [`Part`]: `begin` and `hand` for
/// the Kernel, which places its code itself, `own` to `give_back` for the
/// desktop, and the rest for both.
pub(crate) trait Ground {
    /// Hands over the head's page; gives the entry.
    fn begin(&mut self, _page: &[u8]) -> Result<u64, String> {
        Err(String::new())
    }
    /// Hands over the next bytes of the file.
    fn hand(&mut self, _bytes: &[u8]) -> Result<(), String> {
        Err(String::new())
    }
    /// This program's own memory.
    fn own(&self, _start: u64, _length: u64) -> Option<&[u8]> {
        None
    }
    /// A cleared block of memory at `address`, for writing.
    fn take(&mut self, _address: u64) -> bool {
        false
    }
    /// Writes to blocks taken before.
    fn fill(&mut self, _address: u64, _bytes: &[u8]) {}
    /// The blocks of a filled segment get their access for good.
    fn settle(&mut self, _segment: &Segment) -> bool {
        false
    }
    fn give_back(&mut self, _address: u64) {}
    /// The next step's [`Ground::outcome`] tells how it went.
    fn switch(&mut self, change: Change);
    /// The version on trial stays.
    fn keep(&mut self) {}
    /// What happened between the last step and this one, once.
    fn outcome(&mut self) -> Option<Outcome>;
}

/// The image was made anew since: the update names other code, or addresses
/// where this image has nothing.
const ANOTHER: &str = "この更新は、いま起動している版のために作られたものではない";

/// A version the generation in use has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Wanted {
    pub(crate) id: Sha256Digest,
    pub(crate) version: String,
    pub(crate) file: Sha256Digest,
    /// Where the file lies in the store's region.
    pub(crate) offset: u64,
    pub(crate) size: u64,
    /// The generation that asks for it.
    pub(crate) generation: u64,
    /// Where the free part of the store's region begins.
    pub(crate) free: u64,
}

struct InMemory {
    id: Sha256Digest,
    version: String,
    generation: u64,
    code: &'static Code,
    blocks: Vec<u64>,
}

/// Asked of the main loop, which has not told yet how it went.
struct Going {
    /// As [`Core::runs`].
    to: Option<usize>,
    /// Of a version on trial, and whether the disk says that it is tried.
    trial: Option<(Wanted, bool)>,
    load_ms: u64,
}

struct Loading {
    part: Part,
    wanted: Wanted,
    /// Of the desktop.
    head: Option<LiveCode>,
    /// Of the Kernel, which holds its head itself.
    entry: Option<u64>,
    whole: Sha256Stream,
    done: u64,
    own: Sha256Stream,
    own_done: u64,
    /// Blocks to take, and those taken.
    blocks: Vec<u64>,
    taken: Vec<u64>,
    /// The file from the marks of locks on.
    tail: Vec<u8>,
    /// What the version comes with, once all of it is there.
    code: Option<Code>,
    /// The same of the version this program was started with.
    started: Option<Code>,
    since_ms: u64,
    /// All of it is there.
    ready: bool,
    note: Option<TrialState>,
}

/// What [`Core::step`] has to tell.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum News {
    /// `to` runs.
    Changed {
        from: String,
        to: String,
        load_ms: u64,
        rebuilt: Rebuilt,
    },
    Kept {
        version: String,
    },
    /// `version` failed its trial; `to` runs again, the started code if none.
    Failed {
        id: Sha256Digest,
        version: String,
        generation: u64,
        to: Option<String>,
        why: String,
        rebuilt: Rebuilt,
    },
    /// `version` does not go in.
    Refused {
        version: String,
        why: String,
    },
}

pub(crate) struct Core {
    pub(crate) part: Part,
    /// The code this program was started with, once a version came.
    started: Option<&'static Code>,
    memory: Vec<InMemory>,
    runs: Option<usize>,
    before: Option<usize>,
    going: Option<Going>,
    /// Wanted while a change was under way.
    later: Option<Option<Wanted>>,
    trial_until_ms: Option<u64>,
    loading: Option<Box<Loading>>,
    /// Checked against the running code already.
    fits: Option<[u8; 32]>,
    /// Not tried again in this run.
    failed: Vec<Sha256Digest>,
    /// What the disk does not say yet: that a version passed, or why it did
    /// not go in.
    unsaid: Vec<(Wanted, TrialState, String)>,
    on_trial: Option<Wanted>,
    /// The version last asked for did not go in, and why.
    refused: Option<(String, String)>,
}

impl Core {
    pub(crate) const fn new(part: Part) -> Self {
        Self {
            part,
            started: None,
            memory: Vec::new(),
            runs: None,
            before: None,
            going: None,
            later: None,
            trial_until_ms: None,
            loading: None,
            fits: None,
            failed: Vec::new(),
            unsaid: Vec::new(),
            on_trial: None,
            refused: None,
        }
    }

    fn name(&self, which: Option<usize>) -> String {
        which.map_or_else(
            || STARTED.to_string(),
            |index| self.memory[index].version.clone(),
        )
    }

    /// The version that runs.
    pub(crate) fn version(&self) -> String {
        self.name(self.runs)
    }

    pub(crate) fn on_trial(&self) -> bool {
        self.trial_until_ms.is_some()
    }

    /// Why `version` did not go in, when it was the last one asked for.
    pub(crate) fn refused(&self, version: &str) -> Option<&str> {
        let (of, why) = self.refused.as_ref()?;
        (of == version).then_some(why)
    }

    /// When the version on trial has proved itself.
    pub(crate) fn trial_until(&self) -> Option<u64> {
        self.trial_until_ms
    }

    /// How much of the version being read is there, in thousandths.
    pub(crate) fn read(&self) -> Option<u16> {
        let loading = self.loading.as_ref()?;
        Some((loading.done * 1000 / loading.wanted.size.max(1)).min(1000) as u16)
    }

    /// Reading has begun, or what was read is on trial.
    pub(crate) fn under_way(&self) -> bool {
        self.on_trial()
            || self.going.is_some()
            || self.loading.as_ref().is_some_and(|one| one.done != 0)
    }

    /// [`Core::step`] has work: call it again without waiting.
    pub(crate) fn busy(&self) -> bool {
        self.loading.is_some() || self.going.is_some() || !self.unsaid.is_empty()
    }

    /// The version of the generation in use; `None` is the one started with.
    pub(crate) fn want(&mut self, wanted: Option<Wanted>, now_ms: u64, ground: &mut dyn Ground) {
        if self.going.is_some() {
            self.later = Some(wanted);
            return;
        }
        if let Some(loading) = &self.loading
            && wanted.as_ref().map(|wanted| wanted.id) == Some(loading.wanted.id)
        {
            return;
        }
        self.drop_loading(ground);
        let running = self.runs.map(|index| self.memory[index].id);
        let keeps = wanted.as_ref().is_some_and(|w| self.failed.contains(&w.id));
        if !keeps {
            self.refused = None;
        }
        let Some(wanted) = wanted else {
            if running.is_some() {
                self.go(None, None, 0, ground);
            }
            return;
        };
        if running == Some(wanted.id) || self.failed.contains(&wanted.id) {
            return;
        }
        if let Some(index) = self.memory.iter().position(|one| one.id == wanted.id) {
            self.memory[index].generation = wanted.generation;
            return self.go(Some(index), None, 0, ground);
        }
        self.loading = Some(Box::new(Loading {
            part: self.part,
            wanted,
            head: None,
            entry: None,
            whole: Sha256Stream::new(),
            done: 0,
            own: Sha256Stream::new(),
            own_done: 0,
            blocks: Vec::new(),
            taken: Vec::new(),
            tail: Vec::new(),
            code: None,
            started: None,
            since_ms: now_ms,
            ready: false,
            note: None,
        }));
    }

    fn code(&self, which: Option<usize>) -> &'static Code {
        const NONE: &Code = &Code {
            entry: 0,
            words: &[],
            shapes: &[],
            fixed: [(0, 0); 2],
            older: None,
        };
        match which {
            Some(index) => self.memory[index].code,
            None => self.started.unwrap_or(NONE),
        }
    }

    fn go(
        &mut self,
        to: Option<usize>,
        trial: Option<(Wanted, bool)>,
        load_ms: u64,
        ground: &mut dyn Ground,
    ) {
        ground.switch(Change {
            from: self.code(self.runs),
            to: self.code(to),
            newest: self.code(self.memory.len().checked_sub(1)),
            trial: trial.is_some(),
            again: trial.as_ref().map_or(to.is_some(), |(_, noted)| *noted),
        });
        self.going = Some(Going { to, trial, load_ms });
    }

    /// The main loop did what [`Core::go`] asked, or left the version on trial.
    fn went(&mut self, outcome: Outcome, now_ms: u64, ground: &mut dyn Ground) -> Option<News> {
        let going = self.going.take();
        match outcome {
            Outcome::Went(rebuilt) => {
                let Going { to, trial, load_ms } = going?;
                let from = self.version();
                // Left before it failed: a person went on to another version.
                if let Some(passed) = self.on_trial.take() {
                    self.unsaid.push((passed, TrialState::Kept, String::new()));
                }
                self.before = self.runs;
                self.runs = to;
                self.trial_until_ms = trial.is_some().then(|| now_ms.saturating_add(TRIAL_MS));
                self.on_trial = trial.map(|(wanted, _)| wanted);
                Some(News::Changed {
                    from,
                    to: self.version(),
                    load_ms,
                    rebuilt,
                })
            }
            Outcome::Stayed(why) => {
                let Going { to, trial, .. } = going?;
                let version = self.name(to);
                if let Some(index) = to {
                    self.failed.push(self.memory[index].id);
                }
                if let Some((wanted, noted)) = trial {
                    // It never ran: the next start may try it, and its place
                    // is free.
                    if noted {
                        self.unsaid.push((wanted, TrialState::Refused, why.clone()));
                    }
                    let left = self.memory.pop()?;
                    left.blocks.into_iter().for_each(|at| ground.give_back(at));
                }
                self.refused = Some((version.clone(), why.clone()));
                Some(News::Refused { version, why })
            }
            Outcome::Left { why, rebuilt } => {
                // It may have failed before it could tell that it runs.
                let left = match going {
                    Some(going) => {
                        // The one before it is back, and had not failed.
                        if let Some(passed) = self.on_trial.take() {
                            self.unsaid.push((passed, TrialState::Kept, String::new()));
                        }
                        going.to
                    }
                    None => core::mem::replace(&mut self.runs, self.before),
                };
                self.trial_until_ms = None;
                self.on_trial = None;
                let left = &self.memory[left?];
                self.failed.push(left.id);
                Some(News::Failed {
                    id: left.id,
                    version: left.version.clone(),
                    generation: left.generation,
                    to: self.runs.map(|index| self.memory[index].version.clone()),
                    // A panic says where and why on lines of their own.
                    why: why.split_whitespace().collect::<Vec<_>>().join(" "),
                    rebuilt,
                })
            }
        }
    }

    fn drop_loading(&mut self, ground: &mut dyn Ground) {
        if let Some(loading) = self.loading.take() {
            for address in loading.taken {
                ground.give_back(address);
            }
        }
    }

    /// Once per shell step. `disk` with the start of the store's region when
    /// it is free now.
    pub(crate) fn step(
        &mut self,
        now_ms: u64,
        mut disk: Option<(&mut dyn Disk, u64)>,
        ground: &mut dyn Ground,
    ) -> Option<News> {
        if let Some(outcome) = ground.outcome() {
            let news = self.went(outcome, now_ms, ground);
            if let Some(wanted) = self.later.take() {
                self.want(wanted, now_ms, ground);
            }
            return news;
        }
        if self.trial_until_ms.is_some_and(|until| now_ms >= until) {
            self.trial_until_ms = None;
            if let Some(passed) = self.on_trial.take() {
                self.unsaid.push((passed, TrialState::Kept, String::new()));
            }
            ground.keep();
            return Some(News::Kept {
                version: self.version(),
            });
        }
        if let (Some((wanted, state, why)), Some((disk, base))) = (self.unsaid.last(), &mut disk) {
            // Without a note the next start tries it once more.
            let _ = Note::write(self.part, wanted, (*state, why), &mut **disk, *base);
            self.unsaid.pop();
            return None;
        }
        let held = self
            .runs
            .map(|index| self.memory[index].code)
            .or(self.started);
        let loading = self.loading.as_mut()?;
        let done = match loading.go_on(&mut self.fits, held, disk, ground) {
            Ok(_) if loading.note == Some(TrialState::Trying) && !loading.ready => {
                let Wanted {
                    id,
                    version,
                    generation,
                    ..
                } = loading.wanted.clone();
                self.failed.push(id);
                self.drop_loading(ground);
                return Some(News::Failed {
                    id,
                    version,
                    generation,
                    to: None,
                    why: FELL.to_string(),
                    rebuilt: Rebuilt::default(),
                });
            }
            Ok(done) => done,
            Err(why) => {
                let wanted = loading.wanted.clone();
                let version = wanted.version.clone();
                // What passed before has nothing said against it.
                let noted = loading.note != Some(TrialState::Kept);
                self.failed.push(wanted.id);
                self.refused = Some((version.clone(), why.clone()));
                if noted {
                    self.unsaid.push((wanted, TrialState::Refused, why.clone()));
                }
                self.drop_loading(ground);
                return Some(News::Refused { version, why });
            }
        };
        if !done {
            return None;
        }
        let loading = self.loading.take()?;
        let load_ms = now_ms.saturating_sub(loading.since_ms);
        if self.started.is_none()
            && let Some(started) = loading.started
        {
            self.started = Some(Box::leak(Box::new(started)));
        }
        let code = Code {
            entry: loading.entry.unwrap_or(0),
            older: self.memory.last().map(|one| one.code).or(self.started),
            ..loading.code.unwrap_or_default()
        };
        self.memory.push(InMemory {
            id: loading.wanted.id,
            version: loading.wanted.version.clone(),
            generation: loading.wanted.generation,
            code: Box::leak(Box::new(code)),
            blocks: loading.taken,
        });
        let noted = loading.note != Some(TrialState::Kept);
        let trial = Some((loading.wanted, noted));
        self.go(Some(self.memory.len() - 1), trial, load_ms, ground);
        None
    }
}

impl Loading {
    /// One part more. True when the new code is ready to run.
    fn go_on(
        &mut self,
        fits: &mut Option<[u8; 32]>,
        held: Option<&'static Code>,
        disk: Option<(&mut dyn Disk, u64)>,
        ground: &mut dyn Ground,
    ) -> Result<bool, String> {
        if self.ready {
            let Some((disk, base)) = disk else {
                return Ok(false);
            };
            let trying = (TrialState::Trying, "");
            return match Note::write(self.part, &self.wanted, trying, disk, base) {
                true => Ok(true),
                false => Err("試していることをディスクに残せない".to_string()),
            };
        }
        if self.done == 0 {
            let mut disk = disk;
            if let Some((disk, base)) = &mut disk {
                self.note = Note::find(self.part, &self.wanted, &mut **disk, *base);
                if self.note == Some(TrialState::Trying) {
                    return Ok(false);
                }
            }
            let Some(page) = self.read(disk, PAGE)? else {
                return Ok(false);
            };
            if self.part == Part::Kernel {
                self.entry = Some(ground.begin(&page)?);
                return Ok(false);
            }
            let head = LiveCode::decode(&page).map_err(|why| why.to_string())?;
            if head.bytes() != self.wanted.size {
                return Err("見出しの長さとファイルの長さが違う".to_string());
            }
            for segment in &head.segments {
                self.blocks.extend(segment.blocks().step_by(BLOCK as usize));
            }
            self.entry = Some(head.entry);
            self.head = Some(head);
            return Ok(false);
        }
        if self.part == Part::Kernel {
            let Some(bytes) = self.read(disk, READ)? else {
                return Ok(false);
            };
            ground.hand(&bytes)?;
            return self.end();
        }
        let head = self.head.as_ref().ok_or("見出しが無い")?;
        if *fits != Some(head.base_digest) {
            if self.own_done < head.base.iter().map(|(_, length)| length).sum() {
                // One range follows the other.
                let mut skip = self.own_done;
                for (start, length) in head.base {
                    if skip < length {
                        let part = (length - skip).min(OWN_PART);
                        let bytes = ground.own(start + skip, part).ok_or(ANOTHER)?;
                        self.own.update(bytes);
                        self.own_done += part;
                        return Ok(false);
                    }
                    skip -= length;
                }
            }
            let own = core::mem::replace(&mut self.own, Sha256Stream::new());
            if own.finalize() != head.base_digest {
                return Err(ANOTHER.to_string());
            }
            *fits = Some(head.base_digest);
        }
        for _ in 0..BLOCKS {
            let Some(address) = self.blocks.pop() else {
                break;
            };
            if !ground.take(address) {
                return Err("新しいコードを置く場所が足りない（再起動すると入る）".to_string());
            }
            self.taken.push(address);
        }
        if !self.blocks.is_empty() {
            return Ok(false);
        }
        let start = self.done;
        let Some(bytes) = self.read(disk, READ)? else {
            return Ok(false);
        };
        let head = self.head.as_ref().ok_or("見出しが無い")?;
        let end = start + bytes.len() as u64;
        for segment in &head.segments {
            let (from, to) = (
                segment.offset.max(start),
                (segment.offset + segment.file).min(end),
            );
            if from < to {
                ground.fill(
                    segment.address + (from - segment.offset),
                    &bytes[(from - start) as usize..(to - start) as usize],
                );
            }
        }
        let tail = head.words_offset().max(start);
        if tail < end {
            self.tail
                .extend_from_slice(&bytes[(tail - start) as usize..]);
        }
        let done = self.end()?;
        if self.ready {
            self.fitting(held)?;
            let head = self.head.as_ref().ok_or("見出しが無い")?;
            for segment in &head.segments {
                if !ground.settle(segment) {
                    return Err("新しいコードのメモリーを固定できない".to_string());
                }
            }
        }
        Ok(done)
    }

    /// What the file brings beside the code, and whether that code can go on
    /// with what the version in charge holds.
    fn fitting(&mut self, held: Option<&'static Code>) -> Result<(), String> {
        let head = self.head.as_ref().ok_or("見出しが無い")?;
        let mut tail = core::mem::take(&mut self.tail);
        let mut shapes = tail.split_off(head.words * 8);
        let now = shapes.split_off(head.shapes[0] as usize);
        let read = |bytes: &[u8]| Shapes::decode(bytes).ok_or("データの形の表を読めない");
        let new = read(&now)?;
        let was = read(held.map_or(&shapes, |held| held.shapes))?;
        let troubles = Plan::new(&was, &new).troubles();
        if let Some(first) = troubles.first() {
            let more = match troubles.len() - 1 {
                0 => String::new(),
                more => format!("（ほかに {more} か所）"),
            };
            return Err(format!(
                "いま持っているデータの形から組み替えられない: {first}{more}"
            ));
        }
        if held.is_none() {
            self.started = Some(Code {
                shapes: Vec::leak(shapes),
                fixed: head.base,
                ..Code::default()
            });
        }
        let words: Vec<u64> = tail
            .chunks_exact(8)
            .map(|word| {
                u64::from_le_bytes([
                    word[0], word[1], word[2], word[3], word[4], word[5], word[6], word[7],
                ])
            })
            .collect();
        let fixed = [head.segments[0], head.segments[1]];
        self.code = Some(Code {
            words: Vec::leak(words),
            shapes: Vec::leak(now),
            fixed: fixed.map(|segment| (segment.address, segment.size)),
            ..Code::default()
        });
        Ok(())
    }

    /// After a part: when it was the last, whether all is as it was signed.
    fn end(&mut self) -> Result<bool, String> {
        if self.done < self.wanted.size {
            return Ok(false);
        }
        let whole = core::mem::replace(&mut self.whole, Sha256Stream::new());
        if whole.finalize() != self.wanted.file.0 {
            return Err("届いたコードの中身が、署名された物と違う".to_string());
        }
        // One that passed before goes in without a new note: a machine that is
        // turned off soon after its start says nothing against it.
        self.ready = true;
        Ok(self.note == Some(TrialState::Kept))
    }

    /// The next `most` bytes of the file; `None` while the disk is taken.
    fn read(
        &mut self,
        disk: Option<(&mut dyn Disk, u64)>,
        most: u64,
    ) -> Result<Option<Vec<u8>>, String> {
        let Some((disk, base)) = disk else {
            return Ok(None);
        };
        let mut bytes = vec![0; (self.wanted.size - self.done).min(most) as usize];
        DiskImage { disk, base }
            .read_exact_at(self.wanted.offset + self.done, &mut bytes)
            .map_err(|why| format!("置き場を読めない: {why}"))?;
        self.whole.update(&bytes);
        self.done += bytes.len() as u64;
        Ok(Some(bytes))
    }
}
