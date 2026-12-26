//! inotify: who watches which file, and telling them what happened to it.
//!
//! Every change of a shared file is an operation this server runs, for
//! whichever program asked. A mount writes down in its [`Journal`] what an
//! operation that succeeded did; [`Watches`] then sends each event to the
//! inotifies that watch the file or its directory, before the program that
//! asked hears its answer. Nothing is looked for: no directory is read again,
//! and a mount that nobody watches spends one load an operation.
//!
//! What the two sides send each other is `watch_wire`'s (the libOS's own file
//! `linux_libos/src/watch.rs`).
//!
//! A watch is kept by the file's number in its mount, so it follows the file
//! through a rename, as Linux's does. A file only the boot archive has is
//! kept by its name until a change copies it up and gives it a number. Only a
//! program that could open the file for reading gets a watch on it: what a
//! watch on a directory tells is what its listing tells.
use alloc::{
    boxed::Box,
    collections::{BTreeMap, VecDeque},
    sync::Arc,
    vec::Vec,
};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use libos_common::ipc::channel::{Channels, Refused};
use spin::Mutex;

use super::watch_wire::*;
use abi::{channel as wire, linux_workspace::TimeChange, withheld::Place};

/// Watches of one inotify, and of all together.
const EACH: usize = 8192;
const ALL: usize = 16384;
/// Bytes of the names of watched files that only the boot archive has.
const NAMES: usize = 1 << 20;
/// Bytes of events an inotify's channel holds for its reader.
const QUEUE: u64 = 64 << 10;
/// Bytes of events kept here for an inotify whose channel is full, and for all
/// together. Past either, one `IN_Q_OVERFLOW` stands for what is lost.
const KEPT: usize = 256 << 10;
const ALL_KEPT: usize = 2 << 20;
/// Changes a mount writes down before they are told.
const NOTED: usize = 4096;
/// Numbers sent through an inotify and not asked with yet.
const PROOFS: usize = 64;
/// Rounds between two looks for inotifies whose last holder is gone.
const LOOK: u32 = 256;

/// A name in a directory: where an open file or a changed name hangs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct At {
    pub directory: u64,
    pub name: Box<[u8]>,
    /// The name is no longer the file's (`IN_EXCL_UNLINK`).
    pub gone: bool,
}

impl At {
    pub(super) fn new(directory: u64, name: &[u8]) -> Self {
        Self {
            directory,
            name: name.into(),
            gone: false,
        }
    }

    fn is(&self, (directory, name): (u64, &[u8])) -> bool {
        self.directory == directory && *self.name == *name
    }
}

/// `from` is now `to`, or removed: the names the open files are known by.
pub(super) fn renamed<'a>(
    open: impl Iterator<Item = &'a mut At>,
    from: (u64, &[u8]),
    to: Option<(u64, &[u8])>,
) {
    for at in open.filter(|at| !at.gone) {
        if at.is(from) {
            match to {
                Some((directory, name)) => *at = At::new(directory, name),
                None => at.gone = true,
            }
        } else if to.is_some_and(|to| at.is(to)) {
            at.gone = true;
        }
    }
}

/// What a change of a file's times is: of both, `touch`'s, of its attributes;
/// of the second alone, as if it was written to.
pub(super) fn of_times(accessed: TimeChange, modified: TimeChange) -> Option<u32> {
    match (accessed, modified) {
        (_, TimeChange::Keep) => None,
        (TimeChange::Keep, _) => Some(IN_MODIFY),
        _ => Some(IN_ATTRIB),
    }
}

enum Change {
    Event {
        mask: u32,
        cookie: u32,
        at: Option<At>,
        node: Option<u64>,
    },
    /// A file of the boot archive has a number from now on.
    Raised(Vec<u8>, u64),
    /// A name of the boot archive no longer shows; `mask` is what a watch on
    /// it hears.
    Hidden(Vec<u8>, u32),
    /// These files are in another place now, which not everyone may see.
    Crossed(Vec<u64>, Place),
}

struct Noted {
    id: u64,
    watched: AtomicBool,
    list: Mutex<(Vec<Change>, bool)>,
}

/// What happened to the files of one filesystem since it was last told. The
/// mounts of one filesystem share it.
#[derive(Clone)]
pub(super) struct Journal(Arc<Noted>);

impl Default for Journal {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(Arc::new(Noted {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            watched: AtomicBool::new(false),
            list: Mutex::new((Vec::new(), false)),
        }))
    }
}

impl Journal {
    /// Whether anybody watches a file here: nothing is written down else.
    pub(super) fn watched(&self) -> bool {
        self.0.watched.load(Ordering::Relaxed)
    }

    fn note(&self, change: impl FnOnce() -> Change) {
        if !self.watched() {
            return;
        }
        let (list, lost) = &mut *self.0.list.lock();
        if list.len() < NOTED && list.try_reserve(1).is_ok() {
            list.push(change());
        } else {
            *lost = true;
        }
    }

    /// `mask` happened to the file `node` (for the watches on it) that is
    /// known as `at` (for the watches on that directory).
    pub(super) fn event(&self, mask: u32, node: Option<u64>, at: Option<&At>) {
        self.note(|| Change::Event {
            mask,
            cookie: 0,
            at: at.cloned(),
            node,
        });
    }

    /// A file took the name `to` for `from`; `kind` says that it is a
    /// directory.
    pub(super) fn moved(&self, kind: u32, from: At, to: At) {
        static COOKIE: AtomicU64 = AtomicU64::new(1);
        let cookie = (COOKIE.fetch_add(1, Ordering::Relaxed) as u32).max(1);
        for (mask, at) in [(IN_MOVED_FROM, from), (IN_MOVED_TO, to)] {
            self.note(|| Change::Event {
                mask: mask | kind,
                cookie,
                at: Some(at),
                node: None,
            });
        }
    }

    pub(super) fn raised(&self, path: impl FnOnce() -> Vec<u8>, node: u64) {
        self.note(|| Change::Raised(path(), node));
    }

    pub(super) fn crossed(&self, nodes: Vec<u64>, place: Place) {
        self.note(|| Change::Crossed(nodes, place));
    }

    pub(super) fn hidden(&self, path: impl FnOnce() -> Vec<u8>, is_directory: bool) {
        let first = if is_directory { 0 } else { IN_ATTRIB };
        self.note(|| Change::Hidden(path(), first | IN_DELETE_SELF));
    }
}

/// What is watched in a filesystem (`Noted::id`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Target {
    Node(u64),
    /// The absolute name of a file only the boot archive has.
    Lower(Vec<u8>),
}

impl Target {
    fn name_bytes(&self) -> usize {
        match self {
            Self::Node(_) => 0,
            Self::Lower(name) => name.len(),
        }
    }
}

type Key = (u64, Target);

struct Watch {
    key: Key,
    mask: u32,
    /// What the group that asked for it does without (`abi::withheld`).
    withheld: u32,
}

struct Inotify {
    next: i32,
    watches: BTreeMap<i32, Watch>,
    proofs: VecDeque<u64>,
    /// Events the channel had no room for, in the order they came.
    kept: VecDeque<u8>,
    /// The last of `kept` says that some were lost.
    lost: bool,
    /// The event sent last: the same once more is not sent while the reader
    /// has not taken it.
    last: Vec<u8>,
    /// Nobody holds the other end.
    dead: bool,
}

struct Table {
    channels: Channels,
    /// This server's end by slot. A server cannot close a number: a new
    /// inotify takes the one of the slot's last.
    ends: [i32; SLOTS],
    inotifies: BTreeMap<usize, Inotify>,
    index: BTreeMap<Key, Vec<(usize, i32)>>,
    journals: Vec<Journal>,
    count: usize,
    names: usize,
    kept: usize,
    rounds: u32,
}

/// The inotifies of the programs that share files.
#[derive(Clone)]
pub(super) struct Watches(Arc<Mutex<Table>>);

impl Watches {
    pub(super) fn new(channels: Channels) -> Self {
        Self(Arc::new(Mutex::new(Table {
            channels,
            ends: [-1; SLOTS],
            inotifies: BTreeMap::new(),
            index: BTreeMap::new(),
            journals: Vec::new(),
            count: 0,
            names: 0,
            kept: 0,
            rounds: 0,
        })))
    }

    /// Sends what the mounts wrote down.
    pub(super) fn tell(&self) {
        self.0.lock().tell();
    }

    /// Once a round of the server: what other programs changed, and the
    /// events a reader now has room for. Report progress only when a
    /// previously held event was sent, so a full channel can still sleep.
    pub(super) fn round(&self) -> bool {
        let mut table = self.0.lock();
        if table.inotifies.is_empty() {
            return false;
        }
        table.tell();
        let full: Vec<usize> = table
            .inotifies
            .iter()
            .filter(|(_, inotify)| !inotify.kept.is_empty())
            .map(|(&slot, _)| slot)
            .collect();
        let mut progressed = false;
        for slot in full {
            progressed |= table.send_kept(slot);
        }
        table.rounds = table.rounds.wrapping_add(1);
        if table.rounds.is_multiple_of(LOOK) {
            table.look();
        }
        progressed
    }

    /// A new inotify, its end offered to the end that `key` names.
    pub(super) fn init(&self, key: &[u8], check: u64, flags: u32) -> Result<i64, isize> {
        self.0.lock().init(key, check, flags)
    }

    /// Whether the number `proof` came through the inotify in `slot`.
    pub(super) fn holds(&self, slot: usize, proof: u64) -> bool {
        self.0.lock().holds(slot, proof)
    }

    /// The watch of the inotify in `slot` on `target` of `journal`'s files,
    /// for a group that does without `withheld`.
    pub(super) fn add(
        &self,
        (slot, mask): (usize, u32),
        withheld: u32,
        journal: &Journal,
        target: Target,
    ) -> Result<i64, isize> {
        let mut table = self.0.lock();
        // What happened before is not told to a new watch.
        table.tell();
        table.add((slot, mask), withheld, journal, target)
    }

    pub(super) fn remove(&self, slot: usize, wd: i32) -> Result<i64, isize> {
        let mut table = self.0.lock();
        table.tell();
        if !table.drop_watch(slot, wd) {
            return Err(-abi::errno::EINVAL);
        }
        table.push(slot, wd, IN_IGNORED, 0, b"");
        Ok(0)
    }
}

impl Table {
    fn init(&mut self, key: &[u8], check: u64, flags: u32) -> Result<i64, isize> {
        if key.len() != KEY_BYTES || key[0] != KEY || flags & !NONBLOCK != 0 {
            return Err(-abi::errno::EINVAL);
        }
        if self.inotifies.len() == SLOTS {
            self.look();
        }
        let slot = (0..SLOTS)
            .find(|slot| !self.inotifies.contains_key(slot))
            .ok_or(-abi::errno::EMFILE)?;
        let check = check.to_le_bytes();
        let offer = wire::OfferV1 {
            capacity: [PROOFS as u64 * 8, QUEUE],
            records: wire::MAX_RECORDS_V1,
            flags: wire::CREATE_CLOEXEC_V1,
            words: wire::create_words_v1(0, word(slot) | flags),
            number: (self.ends[slot] + 1) as u64,
            bytes: check.as_ptr() as u64,
            length: check.len() as u64,
        };
        self.ends[slot] = self.channels.offer(key, &offer).map_err(errno)?;
        self.inotifies.insert(
            slot,
            Inotify {
                next: 1,
                watches: BTreeMap::new(),
                proofs: VecDeque::new(),
                kept: VecDeque::new(),
                lost: false,
                last: Vec::new(),
                dead: false,
            },
        );
        Ok(0)
    }

    fn holds(&mut self, slot: usize, proof: u64) -> bool {
        let Some(inotify) = self.inotifies.get_mut(&slot) else {
            return false;
        };
        let mut raw = [0; 8];
        for _ in 0..wire::MAX_RECORDS_V1 {
            match self
                .channels
                .recv::<0>(self.ends[slot], &mut raw, wire::RECV_TRUNCATE_V1)
            {
                Ok(got) if got.info.flags & wire::RECV_RECORD_V1 != 0 => {
                    if inotify.proofs.len() == PROOFS {
                        inotify.proofs.pop_front();
                    }
                    inotify.proofs.push_back(u64::from_le_bytes(raw));
                }
                _ => break,
            }
        }
        let at = inotify.proofs.iter().position(|&known| known == proof);
        at.and_then(|at| inotify.proofs.remove(at)).is_some()
    }

    fn add(
        &mut self,
        (slot, mask): (usize, u32),
        withheld: u32,
        journal: &Journal,
        target: Target,
    ) -> Result<i64, isize> {
        if !valid(mask) {
            return Err(-abi::errno::EINVAL);
        }
        let inotify = self.inotifies.get_mut(&slot).ok_or(-abi::errno::EINVAL)?;
        let key = (journal.0.id, target);
        let kept = mask & (EVENTS | IN_EXCL_UNLINK | IN_ONESHOT);
        let same = self
            .index
            .get(&key)
            .and_then(|watchers| watchers.iter().find(|(other, _)| *other == slot));
        if let Some(&(_, wd)) = same {
            if mask & IN_MASK_CREATE != 0 {
                return Err(-abi::errno::EEXIST);
            }
            if let Some(watch) = inotify.watches.get_mut(&wd) {
                let before = if mask & IN_MASK_ADD != 0 {
                    watch.mask
                } else {
                    0
                };
                watch.mask = before | kept;
                watch.withheld |= withheld;
            }
            return Ok(wd.into());
        }
        let name = key.1.name_bytes();
        if inotify.watches.len() >= EACH || self.count >= ALL || self.names + name > NAMES {
            return Err(-abi::errno::ENOSPC);
        }
        let wd = inotify.next;
        inotify.next = wd.checked_add(1).ok_or(-abi::errno::ENOSPC)?;
        let watch = Watch {
            key: key.clone(),
            mask: kept,
            withheld,
        };
        inotify.watches.insert(wd, watch);
        self.index.entry(key).or_default().push((slot, wd));
        self.count += 1;
        self.names += name;
        if !self.journals.iter().any(|known| known.0.id == journal.0.id) {
            // Left from the last time somebody watched here.
            *journal.0.list.lock() = Default::default();
            journal.0.watched.store(true, Ordering::Relaxed);
            self.journals.push(journal.clone());
        }
        Ok(wd.into())
    }

    /// The watch `wd` is no more, which its inotify hears.
    fn end(&mut self, slot: usize, wd: i32) {
        if self.drop_watch(slot, wd) {
            self.push(slot, wd, IN_IGNORED, 0, b"");
        }
    }

    /// Whether there was one.
    fn drop_watch(&mut self, slot: usize, wd: i32) -> bool {
        let Some(watch) = self
            .inotifies
            .get_mut(&slot)
            .and_then(|inotify| inotify.watches.remove(&wd))
        else {
            return false;
        };
        self.count -= 1;
        self.names -= watch.key.1.name_bytes();
        if let Some(watchers) = self.index.get_mut(&watch.key) {
            watchers.retain(|&(other, _)| other != slot);
            if watchers.is_empty() {
                self.index.remove(&watch.key);
            }
        }
        // The last watch of a filesystem: its mounts write nothing down.
        let id = watch.key.0;
        let first = (id, Target::Node(0));
        if self
            .index
            .range(first..)
            .next()
            .is_none_or(|(key, _)| key.0 != id)
        {
            self.journals.retain(|journal| {
                let kept = journal.0.id != id;
                journal.0.watched.fetch_and(kept, Ordering::Relaxed);
                kept
            });
        }
        true
    }

    /// Forgets the inotifies nobody holds.
    fn look(&mut self) {
        let gone: Vec<usize> = self
            .inotifies
            .iter()
            .filter(|&(&slot, inotify)| {
                inotify.dead
                    || self
                        .channels
                        .query(self.ends[slot])
                        .is_ok_and(|info| info.peer & wire::PEER_HELD_V1 == 0)
            })
            .map(|(&slot, _)| slot)
            .collect();
        for slot in gone {
            while let Some((&wd, _)) = self.inotifies[&slot].watches.first_key_value() {
                self.drop_watch(slot, wd);
            }
            if let Some(inotify) = self.inotifies.remove(&slot) {
                self.kept -= inotify.kept.len();
            }
        }
    }

    fn tell(&mut self) {
        let mut next = 0;
        while let Some(journal) = self.journals.get(next).cloned() {
            next += 1;
            let (list, lost) = core::mem::take(&mut *journal.0.list.lock());
            for change in list {
                self.tell_one(journal.0.id, change);
            }
            if lost {
                let all: Vec<usize> = self.inotifies.keys().copied().collect();
                all.into_iter().for_each(|slot| self.overflow(slot));
            }
        }
    }

    fn watchers(&self, id: u64, target: Target) -> Vec<(usize, i32)> {
        self.index.get(&(id, target)).cloned().unwrap_or_default()
    }

    fn tell_one(&mut self, id: u64, change: Change) {
        match change {
            Change::Event {
                mask,
                cookie,
                at,
                node,
            } => {
                if let Some(at) = &at {
                    for (slot, wd) in self.watchers(id, Target::Node(at.directory)) {
                        self.report(slot, wd, mask, cookie, &at.name, at.gone);
                    }
                }
                if let Some(node) = node {
                    for (slot, wd) in self.watchers(id, Target::Node(node)) {
                        self.report(slot, wd, mask, cookie, b"", false);
                        if mask & IN_DELETE_SELF != 0 {
                            self.end(slot, wd);
                        }
                    }
                }
            }
            Change::Raised(path, node) => {
                let old = (id, Target::Lower(path));
                let new = (id, Target::Node(node));
                let Some(watchers) = self.index.remove(&old) else {
                    return;
                };
                self.names -= old.1.name_bytes() * watchers.len();
                for (slot, wd) in &watchers {
                    if let Some(watch) = self
                        .inotifies
                        .get_mut(slot)
                        .and_then(|inotify| inotify.watches.get_mut(wd))
                    {
                        watch.key = new.clone();
                    }
                }
                self.index.insert(new, watchers);
            }
            Change::Crossed(nodes, place) => {
                for node in nodes {
                    for (slot, wd) in self.watchers(id, Target::Node(node)) {
                        let watches = self.inotifies.get(&slot).map(|i| &i.watches);
                        let watch = watches.and_then(|watches| watches.get(&wd));
                        if watch.is_some_and(|w| place.admits(w.withheld, false).is_err()) {
                            self.end(slot, wd);
                        }
                    }
                }
            }
            Change::Hidden(path, masks) => {
                for (slot, wd) in self.watchers(id, Target::Lower(path)) {
                    for mask in [IN_ATTRIB, IN_DELETE_SELF] {
                        self.report(slot, wd, masks & mask, 0, b"", false);
                    }
                    self.end(slot, wd);
                }
            }
        }
    }

    /// `mask` happened to what the watch is on, or to `name` in it (`gone`:
    /// no longer its name).
    fn report(&mut self, slot: usize, wd: i32, mask: u32, cookie: u32, name: &[u8], gone: bool) {
        let watched = self
            .inotifies
            .get(&slot)
            .and_then(|inotify| inotify.watches.get(&wd))
            .map_or(0, |watch| watch.mask);
        if watched & mask & EVENTS == 0 || gone && watched & IN_EXCL_UNLINK != 0 {
            return;
        }
        // Linux says that it is a directory of all but these two.
        let mask = match mask & (IN_DELETE_SELF | IN_MOVE_SELF) {
            0 => mask,
            _ => mask & !IN_ISDIR,
        };
        self.push(slot, wd, mask, cookie, name);
        if watched & IN_ONESHOT != 0 {
            self.end(slot, wd);
        }
    }

    fn push(&mut self, slot: usize, wd: i32, mask: u32, cookie: u32, name: &[u8]) {
        let end = self.ends[slot];
        let mut raw = [0; EVENT_MAX];
        let length = event(wd, mask, cookie, name, &mut raw);
        let raw = &raw[..length];
        let Some(inotify) = self.inotifies.get_mut(&slot).filter(|i| !i.dead) else {
            return;
        };
        if inotify.last == raw {
            let unread = !inotify.kept.is_empty()
                || self.channels.query(end).is_ok_and(|info| info.room < QUEUE);
            if unread {
                return;
            }
        }
        if inotify.kept.is_empty() {
            match self.channels.send(end, raw, WHOLE, &[]) {
                Ok(_) => {
                    inotify.last = raw.to_vec();
                    return;
                }
                Err(Refused::WouldBlock) => {}
                Err(Refused::Errno(_)) => {
                    inotify.dead = true;
                    return;
                }
            }
        }
        if inotify.lost {
            return;
        }
        if inotify.kept.len() + length > KEPT
            || self.kept + length > ALL_KEPT
            || inotify.kept.try_reserve(length).is_err()
        {
            return self.overflow(slot);
        }
        inotify.kept.extend(raw);
        self.kept += length;
        inotify.last = raw.to_vec();
    }

    /// Events of the inotify in `slot` are lost.
    fn overflow(&mut self, slot: usize) {
        let mut raw = [0; EVENT_MAX];
        let length = event(-1, IN_Q_OVERFLOW, 0, b"", &mut raw);
        let Some(inotify) = self.inotifies.get_mut(&slot).filter(|i| !i.lost) else {
            return;
        };
        inotify.lost = true;
        inotify.kept.extend(&raw[..length]);
        inotify.last = raw[..length].to_vec();
        self.kept += length;
    }

    fn send_kept(&mut self, slot: usize) -> bool {
        let Some(inotify) = self.inotifies.get_mut(&slot) else {
            return false;
        };
        let mut progressed = false;
        let mut raw = [0; EVENT_MAX];
        while !inotify.kept.is_empty() {
            for (to, from) in raw.iter_mut().zip(&inotify.kept) {
                *to = *from;
            }
            let name = u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]);
            let length = HEAD + name as usize;
            match self
                .channels
                .send(self.ends[slot], &raw[..length], WHOLE, &[])
            {
                Ok(_) => progressed = true,
                Err(Refused::WouldBlock) => return progressed,
                Err(Refused::Errno(_)) => {
                    inotify.dead = true;
                    return progressed;
                }
            }
            inotify.kept.drain(..length);
            self.kept -= length;
        }
        inotify.kept = VecDeque::new();
        inotify.lost = false;
        progressed
    }
}

const NONBLOCK: u32 = 0x800;
const WHOLE: u64 = wire::SEND_RECORD_V1 | wire::SEND_ALL_OR_NOTHING_V1;

fn errno(refused: Refused) -> isize {
    match refused {
        Refused::WouldBlock => -abi::errno::EAGAIN,
        Refused::Errno(errno) => errno,
    }
}
