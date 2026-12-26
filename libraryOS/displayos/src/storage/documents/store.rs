use super::index::{
    Entry, INDEX_FILE, Index, Kept, MAX_PIECES, MAX_TEXT, PIECE_BYTES, PIECES, piece_file, sum_of,
    title_of,
};
use abi::storage_channel::file_payload_digest;
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use publication::{Change, Publication};

/// Confirmed index writes since boot, last generation, owner of each role
/// (four bits each, low first), changed content and parity bytes,
/// then source and minimized state counts for the confirmed protocol.
/// A diagnostic observation only. It never supplies a plan or a receipt.
pub fn write_observation() -> [u64; 7] {
    *publication::CONFIRMED.lock()
}

/// Jobs that wait at once. A person does not get there; a caller that does
/// is told so instead of being queued without end.
const MAX_JOBS: usize = 16;

/// Who asked, and so who is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asker {
    /// The command line of a terminal session.
    Terminal(u8),
    Memo,
    Palette,
}

/// The document a job is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Which {
    Id(u16),
    Titled(String),
    /// One that is not in the index yet.
    New(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    /// Only read the index.
    List,
    /// Read a document: its saved text, or what was typed after it.
    Read {
        doc: Which,
        draft: bool,
    },
    /// Save `text`. With `base`, only over that version.
    Write {
        doc: Which,
        text: String,
        base: Option<u32>,
    },
    /// Add a line at the end of the saved text and save that.
    Add {
        title: String,
        line: String,
    },
    /// Keep text that is not saved, typed over version `base`.
    Keep {
        doc: Which,
        text: String,
        base: u32,
    },
    /// Let go of the text kept for a document that is not saved.
    Forget {
        id: u16,
    },
    Rename {
        doc: Which,
        title: String,
    },
    Trash {
        doc: Which,
    },
    Restore {
        doc: Which,
    },
    /// Take one document out of the trash for good, or all of them.
    Remove {
        id: Option<u16>,
    },
}

impl Job {
    /// Whether the disk is written to.
    pub fn writes(&self) -> bool {
        !matches!(self, Self::List | Self::Read { .. })
    }
}

/// Why a job was not done, in the words a person is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    NoChannel,
    NoDisk,
    /// The disk has no room for it.
    Full,
    /// Too many documents, or titles too long, for the index.
    ListFull,
    /// Every content file is in use.
    NoRoom,
    TooLong,
    NotConfirmed,
    Stopped,
    /// The channel took no request for long.
    Silent,
    Damaged,
    NotFound,
    Exists,
    BadTitle,
    /// It was saved by something else since it was opened.
    Changed,
    Busy,
    /// Another save would reuse the last version of this document.
    VersionLimit,
}

impl Why {
    pub const fn words(self) -> &'static str {
        match self {
            Self::NoChannel => "この起動には保存先がありません",
            Self::NoDisk => "ディスクがありません",
            Self::Full => "ディスクがいっぱいです",
            Self::ListFull => "ノートの一覧がいっぱいです",
            Self::NoRoom => "これ以上の文を置けません。ゴミ箱を空にしてください",
            Self::TooLong => "ノートの長さ（64 KB）を超えています",
            Self::NotConfirmed => "確かめられませんでした。開き直すとディスクにあるものが見えます",
            Self::Stopped => "次の起動まで保存が止まっています",
            Self::Silent => "保存先が応えません",
            Self::Damaged => "ディスクから読めません",
            Self::NotFound => "そのノートはありません",
            Self::Exists => "その名前のノートがあります",
            Self::BadTitle => "名前は 1〜60 バイトで、制御文字は使えません",
            Self::Changed => "開いたあとで別の所から変えられました",
            Self::Busy => "保存を待つものが多すぎます",
            Self::VersionLimit => "保存回数の上限です。新しいノートにコピーしてください",
        }
    }
}

/// What StorageOS answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Saved,
    Loaded(Vec<u8>),
    NotFound,
    NoDisk,
    Full,
    /// Written, but not confirmed as committed, or not answered in time.
    NotConfirmed,
    /// The store takes nothing until the next start.
    Stopped,
    Damaged,
}

/// What became of a job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    /// The index was read: `Store::index` has it.
    Listed {
        asker: Asker,
    },
    Text {
        asker: Asker,
        id: u16,
        title: String,
        version: u32,
        /// It is text that was never saved, typed over this version.
        draft: Option<u32>,
        text: String,
    },
    Saved {
        asker: Asker,
        id: u16,
        title: String,
        version: u32,
        bytes: usize,
    },
    /// Unsaved text was kept; it is not a save.
    Kept {
        asker: Asker,
        id: u16,
        doc: Which,
    },
    /// Keeping unsaved text gave way to something a person asked for.
    Deferred {
        asker: Asker,
        doc: Which,
    },
    Forgotten {
        asker: Asker,
        id: u16,
    },
    Renamed {
        asker: Asker,
        id: u16,
        title: String,
    },
    Trashed {
        asker: Asker,
        id: u16,
        title: String,
    },
    Restored {
        asker: Asker,
        id: u16,
        title: String,
    },
    Removed {
        asker: Asker,
        count: usize,
    },
    Failed {
        asker: Asker,
        job: Job,
        why: Why,
    },
}

impl News {
    pub fn asker(&self) -> Asker {
        match self {
            Self::Listed { asker }
            | Self::Text { asker, .. }
            | Self::Saved { asker, .. }
            | Self::Kept { asker, .. }
            | Self::Deferred { asker, .. }
            | Self::Forgotten { asker, .. }
            | Self::Renamed { asker, .. }
            | Self::Trashed { asker, .. }
            | Self::Restored { asker, .. }
            | Self::Removed { asker, .. }
            | Self::Failed { asker, .. } => *asker,
        }
    }
}

/// A request for the storage channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub file: String,
    /// What to save; a load without it.
    pub content: Option<Vec<u8>>,
    /// A person asked for exactly this file's content to be saved or shown.
    /// The index and unsaved text are not reported as storage events.
    pub report: bool,
}

/// What the channel said instead of taking a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Something else has the channel, or StorageOS is not there yet: the
    /// same request is offered again.
    Later,
    /// `Later` went on for too long.
    Silent,
    NoChannel,
    Invalid,
}

enum Step {
    /// The index has to be read first.
    Index,
    Read {
        id: u16,
        kept: Kept,
        draft: Option<u32>,
        text: Vec<u8>,
        at: usize,
    },
    /// Content files to write, then the index that names them.
    Write { publication: Box<Publication> },
}

struct Work {
    asker: Asker,
    job: Job,
    step: Step,
}

pub struct Store {
    /// The index on the disk, as StorageOS last confirmed it.
    index: Option<Index>,
    jobs: VecDeque<(Asker, Job)>,
    work: Option<Work>,
    /// A request is with StorageOS.
    out: bool,
    /// What each content file is known to hold, so that a piece that did
    /// not change is not written again.
    known: [Option<[u8; 32]>; PIECES],
    news: VecDeque<News>,
}

/// What a store was asked for and has not done, and what it has not told.
pub struct Unfinished {
    jobs: VecDeque<(Asker, Job)>,
    news: VecDeque<News>,
}

impl Store {
    /// A store that goes on with `left`, after a version of the desktop fell
    /// in the middle of a change to it. What it held of the disk may be half
    /// changed: the index is read again, and each job done from its start.
    pub fn again(left: Unfinished) -> Self {
        Self {
            jobs: left.jobs,
            news: left.news,
            ..Self::new()
        }
    }

    pub fn unfinished(&self) -> Unfinished {
        let under_way = self.work.iter().map(|work| (work.asker, work.job.clone()));
        Unfinished {
            jobs: under_way.chain(self.jobs.iter().cloned()).collect(),
            news: self.news.clone(),
        }
    }

    pub const fn new() -> Self {
        Self {
            index: None,
            jobs: VecDeque::new(),
            work: None,
            out: false,
            known: [None; PIECES],
            news: VecDeque::new(),
        }
    }

    pub fn index(&self) -> Option<&Index> {
        self.index.as_ref()
    }

    /// Whether a job waits or is under way.
    pub fn idle(&self) -> bool {
        self.work.is_none() && self.jobs.is_empty()
    }

    /// The jobs not done yet that write to the disk.
    pub fn pending_writes(&self) -> usize {
        self.jobs.iter().filter(|(_, job)| job.writes()).count()
            + usize::from(self.work.as_ref().is_some_and(|work| work.job.writes()))
    }

    pub fn request(&mut self, asker: Asker, job: Job) -> Result<(), Why> {
        // Of unsaved text only the newest is worth keeping.
        if let Job::Keep { doc, .. } = &job {
            self.jobs
                .retain(|(_, old)| !matches!(old, Job::Keep { doc: old, .. } if old == doc));
        }
        // Reading the index once serves everyone who waits for it.
        if job == Job::List && self.jobs.contains(&(asker, Job::List)) {
            return Ok(());
        }
        // One save asked for twice: the version of the desktop that asked fell
        // before it knew that it had.
        let same = |&(who, old): &(Asker, &Job)| who == asker && *old == job;
        let under_way = self.work.iter().map(|work| (work.asker, &work.job));
        let waiting = self.jobs.iter().map(|(who, old)| (*who, old));
        if after(&job).is_some() && under_way.chain(waiting).any(|one| same(&one)) {
            return Ok(());
        }
        if self.jobs.len() >= MAX_JOBS {
            return Err(Why::Busy);
        }
        self.jobs.push_back((asker, job));
        Ok(())
    }

    /// What is to be told next. It stays until `take_news`.
    pub fn news(&self) -> Option<&News> {
        self.news.front()
    }

    pub fn take_news(&mut self) -> Option<News> {
        self.news.pop_front()
    }

    /// Whether the next request is only for keeping unsaved text, which
    /// gives way to everything else that wants the channel.
    pub fn next_is_unhurried(&self) -> bool {
        match &self.work {
            Some(work) => matches!(work.job, Job::Keep { .. }),
            None => matches!(self.jobs.front(), Some((_, Job::Keep { .. }))),
        }
    }

    /// The request to give to the channel now. The same one is returned
    /// until `accepted` or `refused` says what became of it.
    pub fn next(&mut self) -> Option<Request> {
        if self.out {
            return None;
        }
        if self
            .work
            .as_ref()
            .is_some_and(|work| matches!(work.job, Job::Keep { .. }))
            && self
                .jobs
                .iter()
                .any(|(_, job)| !matches!(job, Job::Keep { .. }))
            && let Some(work) = self.work.take()
        {
            // The pieces written so far lie in files nothing names.
            if let Job::Keep { doc, .. } = work.job {
                self.news.push_back(News::Deferred {
                    asker: work.asker,
                    doc,
                });
            }
        }
        loop {
            if let Some(work) = &mut self.work {
                if let Some(request) = request_of(work) {
                    return Some(request);
                }
                // No index has been published. Any staged content is in
                // files the confirmed index does not name.
                self.fail(Why::Damaged);
                continue;
            }
            // What a person asked for goes before unsaved text.
            let at = self
                .jobs
                .iter()
                .position(|(_, job)| !matches!(job, Job::Keep { .. }))
                .unwrap_or(0);
            let (asker, job) = self.jobs.remove(at)?;
            self.begin(asker, job);
        }
    }

    /// The channel took the request `next` gave.
    pub fn accepted(&mut self) {
        if !self.out {
            self.out = match self.work.as_mut().map(|work| &mut work.step) {
                Some(Step::Write { publication }) => publication.submit(),
                other => other.is_some(),
            };
        }
    }

    pub fn refused(&mut self, why: Refused) {
        if self.out {
            return;
        }
        match why {
            Refused::Later => {
                if let Some(Work {
                    step: Step::Write { publication },
                    ..
                }) = self.work.as_mut()
                {
                    publication.busy();
                }
            }
            Refused::Silent => self.fail(Why::Silent),
            Refused::NoChannel => self.fail(Why::NoChannel),
            Refused::Invalid => self.fail(Why::Stopped),
        }
    }

    fn fail(&mut self, why: Why) {
        if let Some(Work { asker, job, .. }) = self.work.take() {
            self.news.push_back(News::Failed { asker, job, why });
        }
    }

    /// Starts a job, as far as what is known of the index allows.
    fn begin(&mut self, asker: Asker, job: Job) {
        let Some(index) = &self.index else {
            self.work = Some(Work {
                asker,
                job,
                step: Step::Index,
            });
            return;
        };
        match plan(index, &self.known, asker, &job) {
            Ok(Plan::Done(news)) => self.news.push_back(news),
            Ok(Plan::Step(step)) => self.work = Some(Work { asker, job, step }),
            Ok(Plan::Save(save)) => self.begin(asker, save),
            Err(why) => self.news.push_back(News::Failed { asker, job, why }),
        }
    }

    /// What StorageOS answered to the request that was accepted.
    pub fn answered(&mut self, answer: Answer) {
        // A repeated answer between requests must never advance the
        // next piece or confirm the index before it has been offered.
        if !core::mem::take(&mut self.out) {
            return;
        }
        let Some(Work { asker, job, step }) = self.work.take() else {
            return;
        };
        let why = match (step, answer) {
            (Step::Index, Answer::Loaded(bytes)) => match Index::parse(&bytes) {
                Some(index) => {
                    self.index = Some(index);
                    return self.begin(asker, job);
                }
                None => Why::Damaged,
            },
            // A fresh disk: there is no list yet.
            (Step::Index, Answer::NotFound) => {
                self.index = Some(Index::new());
                return self.begin(asker, job);
            }
            (
                Step::Read {
                    id,
                    kept,
                    draft,
                    mut text,
                    at,
                },
                Answer::Loaded(bytes),
            ) => {
                if let Some(piece) = kept.pieces.get(at) {
                    self.known[usize::from(*piece)] = Some(file_payload_digest(&bytes));
                }
                text.extend_from_slice(&bytes);
                if at + 1 < kept.pieces.len() {
                    self.work = Some(Work {
                        asker,
                        job,
                        step: Step::Read {
                            id,
                            kept,
                            draft,
                            text,
                            at: at + 1,
                        },
                    });
                    return;
                }
                match self.read_done(asker, &job, id, &kept, draft, text) {
                    Ok(Some(save)) => return self.begin(asker, save),
                    Ok(None) => return,
                    Err(why) => why,
                }
            }
            (Step::Write { mut publication }, answer) => {
                let Some(at) = publication.reply(answer == Answer::Saved) else {
                    self.index = None;
                    self.news.push_back(News::Failed {
                        asker,
                        job,
                        why: Why::Damaged,
                    });
                    return;
                };
                if let Some(change) = publication.changes.get(at) {
                    let known = &mut self.known[usize::from(change.piece)];
                    if answer == Answer::Saved {
                        *known = Some(change.digest);
                        self.work = Some(Work {
                            asker,
                            job,
                            step: Step::Write { publication },
                        });
                        return;
                    }
                    // These pieces are still unpublished.
                    *known = None;
                    why_of(&answer)
                } else {
                    match answer {
                        Answer::Saved if at == publication.changes.len() => {
                            #[cfg(feature = "live-sentence-trial")]
                            if matches!(job, Job::Write { .. }) {
                                use crate::runtime::live_trial::{Place, comes_to};
                                comes_to(Place::Answered);
                            }
                            let (next, done) = publication.confirmed();
                            self.index = Some(next);
                            self.news.push_back(done);
                            return;
                        }
                        Answer::Full | Answer::NoDisk => why_of(&answer),
                        _ => {
                            // A lost acknowledgement may have committed.
                            self.index = None;
                            why_of(&answer)
                        }
                    }
                }
            }
            // A document the index names but whose file is not there.
            (Step::Read { .. }, Answer::NotFound) => Why::Damaged,
            (_, answer) => why_of(&answer),
        };
        self.news.push_back(News::Failed { asker, job, why });
    }

    /// The whole text was read: hand it out, or go on with what was to be
    /// done with it.
    fn read_done(
        &mut self,
        asker: Asker,
        job: &Job,
        id: u16,
        kept: &Kept,
        draft: Option<u32>,
        text: Vec<u8>,
    ) -> Result<Option<Job>, Why> {
        let index = self.index.as_ref().ok_or(Why::Damaged)?;
        let entry = index.get(id).ok_or(Why::NotFound)?;
        if !kept.holds(&text) {
            return Err(Why::Damaged);
        }
        let text = String::from_utf8(text).map_err(|_| Why::Damaged)?;
        if let Job::Add { line, .. } = job {
            return Ok(Some(added(&entry.title, Some(entry), text, line)));
        }
        self.news.push_back(News::Text {
            asker,
            id,
            title: entry.title.clone(),
            version: entry.version,
            draft,
            text,
        });
        Ok(None)
    }
}

/// The save of `text` with `line` as its last line. It names what it is typed
/// over, so that the line is not added twice.
fn added(title: &str, entry: Option<&Entry>, mut text: String, line: &str) -> Job {
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(line);
    text.push('\n');
    let title = String::from(title);
    Job::Write {
        doc: match entry {
            Some(_) => Which::Titled(title),
            None => Which::New(title),
        },
        text,
        base: Some(entry.map_or(0, |entry| entry.version)),
    }
}

fn why_of(answer: &Answer) -> Why {
    match answer {
        Answer::NotFound => Why::NotFound,
        Answer::NoDisk => Why::NoDisk,
        Answer::Full => Why::Full,
        Answer::Stopped => Why::Stopped,
        Answer::Damaged => Why::Damaged,
        Answer::Saved | Answer::Loaded(_) | Answer::NotConfirmed => Why::NotConfirmed,
    }
}

fn request_of(work: &mut Work) -> Option<Request> {
    Some(match &mut work.step {
        Step::Index => Request {
            file: String::from(INDEX_FILE),
            content: None,
            report: false,
        },
        Step::Read { kept, at, .. } => Request {
            file: piece_file(kept.pieces.get(*at).copied().unwrap_or(0)),
            content: None,
            report: matches!(
                (work.asker, &work.job),
                (Asker::Terminal(_), Job::Read { .. })
            ),
        },
        Step::Write { publication } => {
            return publication.request(!matches!(work.job, Job::Keep { .. }));
        }
    })
}

enum Plan {
    Done(News),
    Step(Step),
    /// What is left of the job is this save.
    Save(Job),
}

/// The live document meant, whichever way it is named.
fn live(index: &Index, doc: &Which) -> Result<u16, Why> {
    match doc {
        Which::Id(id) => index.get(*id).map(|entry| entry.id),
        Which::Titled(title) | Which::New(title) => index
            .titled(title_of(title).ok_or(Why::BadTitle)?)
            .map(|entry| entry.id),
    }
    .ok_or(Why::NotFound)
}

fn plan(
    index: &Index,
    known: &[Option<[u8; 32]>; PIECES],
    asker: Asker,
    job: &Job,
) -> Result<Plan, Why> {
    // Every change of the index alone is one write.
    let switch = |mut next: Index, done: News| {
        next.generation = next.generation.wrapping_add(1);
        Publication::stage(next, done, &[], Vec::new()).map(Plan::Step)
    };
    if let Some(news) = done_before(index, asker, job) {
        return Ok(Plan::Done(news));
    }
    match job {
        Job::List => Ok(Plan::Done(News::Listed { asker })),
        Job::Read { doc, draft } => {
            let entry = index.get(live(index, doc)?).ok_or(Why::NotFound)?;
            let (kept, base) = match (&entry.draft, *draft) {
                (Some((base, kept)), true) => (Some(kept), Some(*base)),
                _ => (entry.saved.as_ref(), None),
            };
            match kept {
                Some(kept) if !kept.pieces.is_empty() => Ok(Plan::Step(Step::Read {
                    id: entry.id,
                    kept: kept.clone(),
                    draft: base,
                    text: Vec::new(),
                    at: 0,
                })),
                _ => Ok(Plan::Done(News::Text {
                    asker,
                    id: entry.id,
                    title: entry.title.clone(),
                    version: entry.version,
                    draft: base,
                    text: String::new(),
                })),
            }
        }
        Job::Write { doc, text, base } => {
            let mut next = index.clone();
            let id = match doc {
                Which::New(title) => create(&mut next, title)?,
                doc => live(index, doc)?,
            };
            let version = next.get(id).ok_or(Why::NotFound)?.version;
            if base.is_some_and(|base| base != version) {
                return Err(Why::Changed);
            }
            save(&next, known, asker, id, text, None).map(Plan::Step)
        }
        Job::Add { title, line } => {
            let title = title_of(title).ok_or(Why::BadTitle)?;
            match index.titled(title) {
                Some(entry) if entry.saved.as_ref().is_some_and(|kept| kept.bytes > 0) => {
                    let kept = entry.saved.clone().ok_or(Why::NotFound)?;
                    Ok(Plan::Step(Step::Read {
                        id: entry.id,
                        kept,
                        draft: None,
                        text: Vec::new(),
                        at: 0,
                    }))
                }
                found => Ok(Plan::Save(added(title, found, String::new(), line))),
            }
        }
        Job::Keep { doc, text, base } => {
            let mut next = index.clone();
            let id = match doc {
                Which::New(title) => create(&mut next, title)?,
                doc => live(index, doc)?,
            };
            // Text equal to what is saved is not worth keeping twice.
            let entry = next.get_mut(id).ok_or(Why::NotFound)?;
            if entry
                .saved
                .as_ref()
                .is_some_and(|kept| kept.holds(text.as_bytes()))
            {
                if entry.draft.take().is_none() {
                    return Ok(Plan::Done(News::Kept {
                        asker,
                        id,
                        doc: doc.clone(),
                    }));
                }
                return switch(
                    next,
                    News::Kept {
                        asker,
                        id,
                        doc: doc.clone(),
                    },
                );
            }
            save(&next, known, asker, id, text, Some((*base, doc))).map(Plan::Step)
        }
        Job::Forget { id } => {
            let mut next = index.clone();
            let entry = next.get_mut(*id).ok_or(Why::NotFound)?;
            if entry.draft.take().is_none() {
                return Ok(Plan::Done(News::Forgotten { asker, id: *id }));
            }
            // Without a saved text there is nothing left of it.
            if entry.version == 0 {
                next.entries.retain(|entry| entry.id != *id);
            }
            switch(next, News::Forgotten { asker, id: *id })
        }
        Job::Rename { doc, title } => {
            let title = title_of(title).ok_or(Why::BadTitle)?;
            let id = live(index, doc)?;
            let other = |title: &str| index.titled(title).is_some_and(|entry| entry.id != id);
            if other(title) {
                return Err(Why::Exists);
            }
            let mut next = index.clone();
            next.get_mut(id).ok_or(Why::NotFound)?.title = String::from(title);
            let title = String::from(title);
            switch(next, News::Renamed { asker, id, title })
        }
        Job::Trash { doc } => {
            let id = live(index, doc)?;
            let mut next = index.clone();
            let entry = next.get_mut(id).ok_or(Why::NotFound)?;
            entry.trashed = true;
            let title = entry.title.clone();
            switch(next, News::Trashed { asker, id, title })
        }
        Job::Restore { doc } => {
            let entry = match doc {
                Which::Id(id) => index.get(*id).filter(|entry| entry.trashed),
                Which::Titled(title) | Which::New(title) => {
                    index.trashed(title_of(title).ok_or(Why::BadTitle)?)
                }
            }
            .ok_or(Why::NotFound)?;
            if index.titled(&entry.title).is_some() {
                return Err(Why::Exists);
            }
            let (id, title) = (entry.id, entry.title.clone());
            let mut next = index.clone();
            next.get_mut(id).ok_or(Why::NotFound)?.trashed = false;
            next.touch(id);
            switch(next, News::Restored { asker, id, title })
        }
        Job::Remove { id } => {
            let mut next = index.clone();
            next.entries
                .retain(|entry| !entry.trashed || id.is_some_and(|id| entry.id != id));
            let count = index.entries.len() - next.entries.len();
            if count == 0 {
                return Err(Why::NotFound);
            }
            switch(next, News::Removed { asker, count })
        }
    }
}

/// The version a save makes, when it names the one it is typed over: such a
/// save can be done only once.
fn after(job: &Job) -> Option<u32> {
    match job {
        Job::Write {
            doc: Which::New(_), ..
        } => Some(1),
        Job::Write { base, .. } => base.and_then(|base| base.checked_add(1)),
        _ => None,
    }
}

/// What became of `job` when the disk has it already: it is begun once more
/// after a version of the desktop fell with it.
fn done_before(index: &Index, asker: Asker, job: &Job) -> Option<News> {
    let (Job::Write { doc, text, .. } | Job::Keep { doc, text, .. }) = job else {
        return None;
    };
    let entry = index.get(live(index, doc).ok()?)?;
    let holds = |kept: &Kept| kept.holds(text.as_bytes());
    let id = entry.id;
    match (job, &entry.saved, &entry.draft) {
        (Job::Write { .. }, Some(kept), _) if after(job) == Some(entry.version) && holds(kept) => {
            Some(News::Saved {
                asker,
                id,
                title: entry.title.clone(),
                version: entry.version,
                bytes: text.len(),
            })
        }
        (Job::Keep { base, doc, .. }, _, Some((old, kept))) if old == base && holds(kept) => {
            Some(News::Kept {
                asker,
                id,
                doc: doc.clone(),
            })
        }
        _ => None,
    }
}

fn create(next: &mut Index, title: &str) -> Result<u16, Why> {
    let title = title_of(title).ok_or(Why::BadTitle)?;
    if next.titled(title).is_some() {
        return Err(Why::Exists);
    }
    next.create(title).ok_or(Why::ListFull)
}

/// The steps that save `text` as the next version of document `id`, or, for
/// text typed over version `base`, that keep it without saving it.
fn save(
    index: &Index,
    known: &[Option<[u8; 32]>; PIECES],
    asker: Asker,
    id: u16,
    text: &str,
    draft: Option<(u32, &Which)>,
) -> Result<Step, Why> {
    let text = text.as_bytes();
    if text.len() > MAX_TEXT {
        return Err(Why::TooLong);
    }
    let mut used = index.used();
    let mut next = index.clone();
    next.generation = next.generation.wrapping_add(1);
    next.touch(id);
    let entry = next.get_mut(id).ok_or(Why::NotFound)?;
    // The index generation can cycle. A saved version is a conflict token
    // held by open editors and drafts, so it may never repeat on this note.
    if draft.is_none() {
        entry.version = entry.version.checked_add(1).ok_or(Why::VersionLimit)?;
    }
    let mut kept = Kept {
        bytes: text.len() as u32,
        sum: sum_of(text),
        pieces: Vec::with_capacity(MAX_PIECES.min(text.len() / PIECE_BYTES + 1)),
    };
    let mut changes = Vec::new();
    for (at, content) in text.chunks(PIECE_BYTES).enumerate() {
        let digest = file_payload_digest(content);
        // The same piece of the text before, or of what was kept of it, is
        // already on the disk when its content is.
        let same = entry
            .draft
            .iter()
            .map(|(_, kept)| kept)
            .chain(&entry.saved)
            .filter_map(|kept| kept.pieces.get(at).copied())
            .find(|piece| known[usize::from(*piece)] == Some(digest));
        let piece = match same {
            Some(piece) => piece,
            None => {
                let free = used.iter().position(|used| !used).ok_or(Why::NoRoom)?;
                used[free] = true;
                let start = at * PIECE_BYTES;
                changes.push(Change {
                    piece: free as u8,
                    range: start..start + content.len(),
                    digest,
                });
                free as u8
            }
        };
        kept.pieces.push(piece);
    }
    let done = match draft {
        None => {
            entry.saved = Some(kept);
            entry.draft = None;
            News::Saved {
                asker,
                id,
                title: entry.title.clone(),
                version: entry.version,
                bytes: text.len(),
            }
        }
        Some((base, doc)) => {
            entry.draft = Some((base, kept));
            News::Kept {
                asker,
                id,
                doc: doc.clone(),
            }
        }
    };
    Publication::stage(next, done, text, changes)
}
