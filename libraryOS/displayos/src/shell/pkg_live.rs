//! The running desktop at the package store's current generation.
//!
//! A new version comes into use without a restart in one of three ways:
//!
//! - A program or an application is read from the mounted store by name, so
//!   its next start is the new version (LinuxCompat follows a switch of the
//!   generation; what is open keeps the version it was opened with).
//! - A `live-swap` server keeps running: the supervisor
//!   (`apps/live_swap/swapd.py`) hands its state to the new version and goes
//!   back by itself when the new version does not prove healthy.
//! - The desktop's own code and the Kernel's go on with everything they hold
//!   ([`super::core_code`]).
//!
//! [`Live`] looks at the store every [`LOOK_MS`]. When the generation in use
//! changed, whoever changed it (`update`, `pkg`, a rollback), it tells the
//! supervisor which servers and versions belong to it; the supervisor starts,
//! swaps or stops them, and ignores what is already so. When the host staged
//! an update, [`Live`] judges it (`kagiroi_pkg_format::policy`), applies it
//! if the policy or the person's standing `update auto on` allows it, and
//! otherwise says that it waits for the person ([`Ask`], `update apply`).
//!
//! Pure code: [`Desk`] is what it needs of the desktop.

use super::board::{self, Stored};
use super::core_code::{self, Core, Ground, News, Part, Wanted};
use super::rollback::{self, StoreRequest};
use super::{
    Disk, DiskView, IMAGE_BLOCK_BYTES, Proposal, Proposed, Refusal, SECTOR, SUPERVISOR_JOB,
    StorePlace, View, coded, deploy_line, disk_region, js, no_disk, open_disk, propose, shelf,
    switched, write_slot,
};
use crate::ui::shell::{
    ShellInstalledV1, ShellPackageStateV1, ShellPackageV1, ShellStoreyV1, ShellUpdateMakingV1,
    ShellUpdatesV1,
};
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use kagiroi_pkg_format::host_note::{self, HostNote, HostWork};
use kagiroi_pkg_format::image::Superblock;
use kagiroi_pkg_format::image_read::{ReadAt as _, check_slot_update};
use kagiroi_pkg_format::policy::Decision;
use kagiroi_pkg_format::{
    Apply, GenerationPackage, Layout, Manifest, PackageKind, Profile, Runtime, Sha256Digest,
    TreeEntryKind,
};

/// How often the store is looked at. One look reads three blocks, or four
/// while an update waits.
pub(crate) const LOOK_MS: u64 = 2_000;
/// `BEAT_SECS` of `kagiroi_update.py` with room: a tool that was stopped says
/// nothing more.
const MAC_QUIET_MS: u64 = 15_000;
/// Given to the supervisor at once; its input takes 16 KiB.
const FEED_BYTES: usize = 4 * 1024;
/// Starts of the supervisor before giving up until the store changes.
const STARTS_MAX: u32 = 5;
/// A program that fell is told of without the store when that has not
/// answered by then.
const FALL_WAIT_MS: u64 = 2_000;
/// What `update` tells of the past.
const PAST_MAX: usize = 8;
/// The start of a line the supervisor writes for the desktop:
/// `<event> <service> <from|-> <to|-> <stopped ms|-> <reason>`.
pub(crate) const LIVE_EVENT: &str = "\u{1}kagiroi-live ";
/// How the command is used.
pub(crate) const FORMS: &str = "[status | status --json | status --name <名前> | status --name <名前> --json | apply | undo | auto <on|off>]";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Info,
    Ok,
    Attention,
}

/// What a notice's button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Leads {
    Nowhere,
    /// The updates view says more about it.
    Look,
    /// The update told of goes in ([`Ask::Apply`]).
    Apply(u64),
    /// The program of this launch opens again, or first goes back to this
    /// generation ([`Ask::Back`]).
    Again {
        launch: u64,
        back: Option<(bool, u64)>,
    },
}

/// What a person pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ask {
    /// The update marked so goes in, not one that came since.
    Apply(u64),
    Undo,
    Auto(bool),
    /// This generation becomes the one in use.
    Go(Profile, u64),
    /// The same for the program of this launch, which fell; it opens again.
    Back(Profile, u64, u64),
    /// This package of the shelf goes in.
    Put(u64),
    /// This package in use goes out.
    Take(u64),
}

/// What the supervisor last told of a server.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Runs {
    Version(String),
    /// On trial: the version before it comes back when it does not work.
    Trial(String),
    /// Why it does not run.
    Stopped(String),
}

/// A program of the store fell when it was last open.
struct Fallen {
    package: String,
    why: String,
    /// The version that fell, once the store was asked.
    version: Option<String>,
    /// To be told of: its launch, and until when the store is waited for.
    told: Option<(u64, u64)>,
}

/// What [`Live`] needs of the desktop.
pub(crate) trait Desk {
    /// The desktop disk; `None` while another request has its channel.
    fn disk(&mut self) -> Option<&mut dyn Disk>;
    /// What newer code of `part` goes to, with the disk when it is free;
    /// `None` where that code does not change while it runs.
    fn machine(&mut self, part: Part) -> Option<(Option<&mut dyn Disk>, &mut dyn Ground)>;
    fn supervisor_runs(&mut self) -> bool;
    /// Starts the supervisor's program (a path in the mounted store) without
    /// a terminal.
    fn start_supervisor(&mut self, program: &str) -> Result<(), String>;
    /// False when its input has no room now.
    fn feed_supervisor(&mut self, bytes: &[u8]) -> bool;
    /// The next [`LIVE_EVENT`] line of the supervisor.
    fn next_event(&mut self) -> Option<String>;
    fn notice(&mut self, tone: Tone, text: &str, leads: Leads);
    /// One line of JSON for the serial log.
    fn record(&mut self, line: &str);
    /// The desktop's clock, such as `14:02`.
    fn clock(&mut self) -> String;
    /// The programs of the store that can be opened, anew.
    fn programs(&mut self, programs: Vec<ShellInstalledV1>);
    /// Opens the program of this launch again.
    fn open_again(&mut self, launch: u64);
}

/// One whole line the background supervisor wrote.
pub(crate) enum Said<'a> {
    /// The words of a request to the store (`super::rollback`).
    Store(&'a str),
    /// A [`LIVE_EVENT`] line, for [`Desk::next_event`].
    Event(&'a str),
    /// Anything else: for the serial log.
    Text(&'a str),
}

/// Puts the supervisor's output together to lines.
#[derive(Debug, Default)]
pub(crate) struct Lines(Vec<u8>);

impl Lines {
    const LONGEST: usize = 4096;

    pub(crate) fn feed(&mut self, bytes: &[u8], said: &mut dyn FnMut(Said<'_>)) {
        for &byte in bytes {
            if byte != b'\n' && self.0.len() < Self::LONGEST {
                self.0.push(byte);
                continue;
            }
            let text = String::from_utf8_lossy(&self.0);
            if let Some(words) = text.strip_prefix(super::rollback::STORE_REQUEST) {
                said(Said::Store(words));
            } else if text.starts_with(LIVE_EVENT) {
                said(Said::Event(&text));
            } else {
                said(Said::Text(&text));
            }
            self.0.clear();
            if byte != b'\n' {
                self.0.push(byte);
            }
        }
    }
}

/// What a look at the store finds without reading its index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Glance {
    sequence: u64,
    staged: Option<Sha256Digest>,
}

/// What the Mac last said of its work.
struct Mac {
    note: HostNote,
    since_ms: u64,
    /// When it last said something else than before.
    heard_ms: u64,
}

pub(crate) struct Live {
    base: Option<u64>,
    next_look_ms: u64,
    seen: Option<Glance>,
    /// The generation whose programs the desktop offers.
    offered: Option<u64>,
    /// The supervisor was told of the generation in `seen`.
    told_supervisor: bool,
    /// It ran when it was told, so that its end is noticed.
    supervised: bool,
    /// One ended unasked and is not running again yet.
    lost: bool,
    /// The one that runs knows no limits; said once.
    unlimited: bool,
    /// For the supervisor, not taken yet.
    input: VecDeque<u8>,
    /// Starts of the supervisor since it last did something.
    starts: u32,
    start_after_ms: u64,
    /// The confirmation of the staged update the person was told of.
    shown: Option<String>,
    /// What it brings, kept while a choice from the shelf moves the update
    /// to another confirmation.
    moved: Option<String>,
    /// Pressed, and not done yet: the disk was not free.
    asked: Option<Ask>,
    /// The person's standing word for this run of the desktop.
    auto: bool,
    servers: Vec<(String, Runs)>,
    past: VecDeque<String>,
    /// As [`Part::ALL`].
    cores: [Core; 2],
    /// The person asked for their version in this run; at its start the
    /// desktop only goes on where it was.
    core_asked: bool,
    /// A version of a core that failed, until the store says so.
    core_failed: Option<StoreRequest>,
    /// The store as the updates view last read it.
    stored: Option<(Glance, Stored)>,
    mac: Option<Mac>,
    /// One entry for a package.
    fallen: Vec<Fallen>,
}

impl Live {
    pub(crate) const fn new() -> Self {
        Self {
            base: None,
            next_look_ms: 0,
            seen: None,
            offered: None,
            told_supervisor: false,
            supervised: false,
            lost: false,
            unlimited: false,
            input: VecDeque::new(),
            starts: 0,
            start_after_ms: 0,
            shown: None,
            moved: None,
            asked: None,
            auto: false,
            servers: Vec::new(),
            past: VecDeque::new(),
            cores: [Core::new(Part::Desktop), Core::new(Part::Kernel)],
            core_asked: false,
            core_failed: None,
            stored: None,
            mac: None,
            fallen: Vec::new(),
        }
    }

    /// The program of `package`, opened as `launch`, ended; `fell` says why,
    /// when nobody ended it.
    pub(crate) fn ended(&mut self, package: &str, launch: u64, fell: Option<String>, now_ms: u64) {
        self.fallen.retain(|known| known.package != package);
        if let Some(why) = fell {
            self.fallen.push(Fallen {
                package: package.to_string(),
                why,
                version: None,
                told: Some((launch, now_ms.saturating_add(FALL_WAIT_MS))),
            });
        }
    }

    /// Tells of the programs that fell, with what the store knows of them.
    fn tell_falls(&mut self, now_ms: u64, desk: &mut dyn Desk) {
        for at in 0..self.fallen.len() {
            let Some((launch, until)) = self.fallen[at].told else {
                continue;
            };
            let known = match desk.disk() {
                Some(disk) => open_disk(disk).ok().flatten().and_then(|mut view| {
                    board::fell(&mut view, &self.fallen[at].package)
                        .ok()
                        .flatten()
                }),
                None if now_ms < until => continue,
                None => None,
            };
            let one = &mut self.fallen[at];
            one.told = None;
            let (name, back) = match known {
                Some(known) => {
                    let name = format!("{} {}", known.name, known.version);
                    one.version = Some(known.version);
                    (name, known.back)
                }
                None => (one.package.clone(), None),
            };
            let said = format!("{name} が止まりました（{}）", one.why);
            desk.record(&record("fell", &one.package, &one.why));
            desk.notice(Tone::Attention, &said, Leads::Again { launch, back });
        }
    }

    /// When the desktop should call [`Live::step`] again.
    pub(crate) fn next_look(&self, now_ms: u64) -> Option<u64> {
        let falls = self.fallen.iter().any(|one| one.told.is_some());
        if self.asked.is_some() || self.core_failed.is_some() || falls {
            Some(now_ms + 10) // the disk was not free
        } else if self.input.is_empty() && !self.cores[self.turn()].busy() {
            let trial = self.cores.iter().filter_map(Core::trial_until).min();
            let next = trial.map_or(self.next_look_ms, |end| end.min(self.next_look_ms));
            Some(next.max(now_ms))
        } else {
            Some(now_ms)
        }
    }

    /// How much of new code was read, in thousandths.
    #[cfg(feature = "live-sentence-trial")]
    pub(crate) fn read(&self) -> Option<u16> {
        self.cores.iter().find_map(Core::read)
    }

    /// The core that may go on: one is tried at a time, so that what goes
    /// wrong is its doing.
    fn turn(&self) -> usize {
        let [desktop, kernel] = &self.cores;
        usize::from(kernel.under_way() || !(desktop.busy() || desktop.on_trial()))
    }

    /// Once per shell step.
    pub(crate) fn step(&mut self, now_ms: u64, desk: &mut dyn Desk) {
        while let Some(line) = desk.next_event() {
            self.event(&line, desk);
        }
        while !self.input.is_empty() {
            let part: Vec<u8> = self.input.iter().copied().take(FEED_BYTES).collect();
            if !desk.supervisor_runs() || !desk.feed_supervisor(&part) {
                break;
            }
            self.input.drain(..part.len());
        }
        self.tell_falls(now_ms, desk);
        if let Some(ask) = self.asked
            && desk.disk().is_some()
        {
            self.asked = None;
            self.carry_out(ask, desk);
        }
        if let Some(failed) = &self.core_failed
            && let Some(disk) = desk.disk()
        {
            let result = rollback::apply(failed, disk);
            let said = match &result {
                Ok(outcome) => outcome.state.to_string(),
                Err(why) => why.message(),
            };
            self.core_failed = None;
            self.next_look_ms = 0;
            desk.record(&record("core_store", "marked", &said));
        }
        let base = self.base;
        let core = &mut self.cores[self.turn()];
        let part = core.part;
        let news = desk
            .machine(part)
            .and_then(|(disk, ground)| core.step(now_ms, disk.zip(base), ground));
        if let Some(news) = news {
            self.core_news(part, news, desk);
        }
        if now_ms < self.next_look_ms {
            return;
        }
        self.next_look_ms = now_ms.saturating_add(LOOK_MS);
        self.look(now_ms, desk);
    }

    fn look(&mut self, now_ms: u64, desk: &mut dyn Desk) {
        let runs = desk.supervisor_runs();
        if !runs && self.supervised {
            // It ended. What it had not taken goes with it; the services go
            // on from the progress it kept (`swapd.py`, `save_progress`).
            self.supervised = false;
            self.lost = true;
            self.told_supervisor = false;
            self.input.clear();
            self.servers.clear();
            self.start_after_ms = now_ms.saturating_add(LOOK_MS << self.starts.min(5));
            if self.starts == STARTS_MAX {
                desk.notice(
                    Tone::Attention,
                    "サービスの監督が続けて止まりました。サービスは動いていません",
                    Leads::Look,
                );
            }
        }
        let Some(disk) = desk.disk() else {
            return;
        };
        let Some((glance, note)) = self.glance(disk) else {
            return;
        };
        self.hear(note, now_ms, desk);
        let switched = self
            .seen
            .is_none_or(|seen| seen.sequence != glance.sequence);
        let staged = glance.staged.is_some()
            && (switched || self.seen.is_none_or(|seen| seen.staged != glance.staged));
        if switched {
            self.told_supervisor = false;
            self.starts = 0;
            self.start_after_ms = now_ms;
        }
        self.core_asked |= switched && self.seen.is_some();
        let supply =
            !self.told_supervisor && now_ms >= self.start_after_ms && self.starts < STARTS_MAX;
        self.seen = Some(glance);
        if glance.staged.is_none() {
            self.shown = None;
        }
        if supply {
            self.supply(runs, now_ms, desk);
        }
        if self.offered != Some(glance.sequence)
            && let Some(disk) = desk.disk()
        {
            self.offered = Some(glance.sequence);
            // A store that can not be read is told of by whoever needs it.
            let programs = open_disk(disk)
                .and_then(|view| board::programs(&mut view.ok_or_else(no_disk)?))
                .unwrap_or_default();
            desk.programs(programs);
        }
        if staged {
            self.consider(desk);
        }
    }

    /// The two superblocks and the block behind the used range.
    fn glance(&mut self, disk: &mut dyn Disk) -> Option<(Glance, Option<HostNote>)> {
        if self.base.is_none() {
            self.base = disk_region(disk).ok().flatten();
        }
        let base = self.base?;
        let block = IMAGE_BLOCK_BYTES as usize;
        let sectors = IMAGE_BLOCK_BYTES / SECTOR;
        let slots = disk.read_span(base / SECTOR, 2 * sectors)?;
        let current = slots
            .chunks(block)
            .filter_map(|bytes| Superblock::decode(bytes).ok())
            .max_by_key(|superblock| superblock.sequence)?;
        let mut behind = |staged: Option<&Superblock>| {
            let place = host_note::place(&current, staged);
            disk.read_span((base + place) / SECTOR, sectors)
        };
        let next = behind(None);
        let staged = next
            .as_ref()
            .and_then(|bytes| check_slot_update(&current, bytes).ok());
        let note = match &staged {
            None => next.as_deref().and_then(HostNote::decode),
            Some(_) => behind(staged.as_ref()).and_then(|bytes| HostNote::decode(&bytes)),
        };
        let glance = Glance {
            sequence: current.sequence,
            staged: next
                .filter(|_| staged.is_some())
                .map(|bytes| Sha256Digest::of(&bytes)),
        };
        Some((glance, note))
    }

    /// Takes in what the Mac says of its work. The person is told once when
    /// a version could not be made; the updates view shows the rest.
    fn hear(&mut self, note: Option<HostNote>, now_ms: u64, desk: &mut dyn Desk) {
        let old = self.mac.take();
        self.mac = note.map(|note| match old {
            Some(old) if old.note == note => old,
            Some(old) if old.note.work == note.work && old.note.package == note.package => Mac {
                since_ms: old.since_ms,
                heard_ms: now_ms,
                note,
            },
            _ => {
                if note.work == HostWork::Failed {
                    let name = Part::of(&note.package).map_or(&*note.package, |part| part.name());
                    let text = format!("{name} の新しい版を、Mac で作れませんでした");
                    desk.notice(Tone::Attention, &text, Leads::Look);
                }
                Mac {
                    since_ms: now_ms,
                    heard_ms: now_ms,
                    note,
                }
            }
        });
    }

    /// The Mac's work as the updates view shows it.
    fn mac(&self, stored: &Stored) -> Option<ShellUpdateMakingV1> {
        // A version that is being made says so again and again.
        let mac = self.mac.as_ref().filter(|mac| {
            mac.note.work == HostWork::Failed
                || self.next_look_ms.saturating_sub(mac.heard_ms) < MAC_QUIET_MS
        })?;
        let known = stored
            .packages
            .iter()
            .find(|(name, _)| *name == mac.note.package);
        let (storey, name) = match (Part::of(&mac.note.package), known) {
            (Some(Part::Desktop), _) => (ShellStoreyV1::Desktop, Part::Desktop.name().to_string()),
            (Some(Part::Kernel), _) => (ShellStoreyV1::Kernel, Part::Kernel.name().to_string()),
            (None, Some((_, package))) => (package.storey, package.name.clone()),
            (None, None) => (ShellStoreyV1::Programs, mac.note.package.clone()),
        };
        Some(ShellUpdateMakingV1 {
            storey,
            name,
            since_ms: (mac.note.work == HostWork::Making).then_some(mac.since_ms),
            usual_ms: u64::from(mac.note.usual_secs) * 1_000,
            text: mac.note.text.clone(),
        })
    }

    /// Tells the supervisor what the generation in use holds, and starts it
    /// first when it is needed.
    fn supply(&mut self, runs: bool, now_ms: u64, desk: &mut dyn Desk) {
        let plan = match desk.disk().map(|disk| open_disk(disk)) {
            Some(Ok(Some(mut view))) => plan(&mut view),
            Some(Err(why)) => Err(why),
            Some(Ok(None)) | None => return,
        };
        let plan = match plan {
            Ok(plan) => plan,
            Err(why) => {
                self.told_supervisor = true; // until the store changes
                desk.record(&record("supply", "failed", &why.message()));
                return;
            }
        };
        for (part, wanted) in Part::ALL.into_iter().zip(plan.cores) {
            let core = &mut self.cores[part as usize];
            if let Some((_, ground)) = desk.machine(part) {
                core.want(wanted, now_ms, ground);
            }
        }
        if !runs {
            if plan.servers == 0 {
                self.told_supervisor = true;
                return;
            }
            let Some(program) = &plan.program else {
                self.told_supervisor = true;
                desk.notice(
                    Tone::Attention,
                    "サービスを動かせません。サービスの監督（kagiroi-live-swap）がありません",
                    Leads::Nowhere,
                );
                return;
            };
            if core::mem::take(&mut self.lost) {
                self.remember("監督が止まっていたので起動し直した", desk);
            }
            self.starts += 1;
            self.unlimited = false;
            if let Err(why) = desk.start_supervisor(program) {
                self.start_after_ms = 0;
                desk.record(&record("start", "failed", &why));
                return;
            }
        }
        self.told_supervisor = true;
        self.supervised = true;
        self.input.clear();
        self.input.extend(plan.lines.as_bytes());
        desk.record(&record(
            "supply",
            "sent",
            &format!("servers={}", plan.servers),
        ));
    }

    /// Judges the staged update: applies it or says that it waits.
    fn consider(&mut self, desk: &mut dyn Desk) {
        let moved = self.moved.take();
        let result = match desk.disk().map(|disk| open_disk(disk)) {
            Some(Ok(Some(mut view))) => propose(&mut view).and_then(|proposal| {
                let goes = goes_in(&proposal, self.auto, false);
                if goes {
                    proposal.write(&mut view)?;
                }
                Ok((proposal, goes))
            }),
            Some(Err(why)) => Err(why),
            Some(Ok(None)) | None => return,
        };
        match result {
            Ok((proposal, true)) => self.applied(&proposal, "自動で", desk),
            Ok((proposal, false)) if proposal.decision == Decision::Refuse => {
                self.shown = None;
                desk.notice(
                    Tone::Attention,
                    &format!(
                        "届いた更新は、安全を確かめられないので入れていません: {}",
                        told(&proposal)
                    ),
                    Leads::Look,
                );
                desk.record(&record("staged", "refused", &summary(&proposal)));
            }
            Ok((proposal, false)) if moved.is_some_and(|what| what == summary(&proposal)) => {
                self.shown = Some(proposal.confirm());
            }
            Ok((proposal, false)) => {
                let confirm = proposal.confirm();
                // One that asks for more than usual is looked at first.
                let leads = match mark(&confirm) {
                    Some(mark) if goes_in(&proposal, true, true) => Leads::Apply(mark),
                    _ => Leads::Look,
                };
                self.shown = Some(confirm);
                desk.notice(
                    Tone::Info,
                    &match proposal.changes.as_slice() {
                        [
                            Proposed {
                                news: Some(news), ..
                            },
                        ] => format!("更新が届きました: {}（{news}）", told(&proposal)),
                        _ => format!("更新が届きました: {}", told(&proposal)),
                    },
                    leads,
                );
                desk.record(&record("staged", "waits", &summary(&proposal)));
            }
            Err(why) => {
                self.shown = None;
                desk.notice(
                    Tone::Attention,
                    &format!("届いた更新を読めませんでした: {}", why.told()),
                    Leads::Look,
                );
                desk.record(&record("staged", "failed", &why.message()));
            }
        }
    }

    fn applied(&mut self, proposal: &Proposal, how: &str, desk: &mut dyn Desk) {
        self.shown = None;
        self.next_look_ms = 0; // the supervisor is told in the next step
        let (what, called) = (summary(proposal), told(proposal));
        // A swap is told when it is done; the rest is in place now.
        let core = |c: &Proposed| Part::of(&c.name).is_some();
        let swaps = |c: &Proposed| c.apply == Apply::LiveSwap && c.from.is_some() || core(c);
        if !(desk.supervisor_runs() || proposal.changes.iter().all(core))
            || !proposal.removed.is_empty()
            || !proposal.changes.iter().all(swaps)
        {
            self.remember(&format!("{called} を{how}入れた"), desk);
            desk.notice(Tone::Ok, &format!("更新しました: {called}"), Leads::Look);
        }
        desk.record(&record(
            "applied",
            if how.is_empty() { "asked" } else { "auto" },
            &what,
        ));
    }

    fn remember(&mut self, text: &str, desk: &mut dyn Desk) {
        if self.past.len() >= PAST_MAX {
            self.past.pop_front();
        }
        self.past.push_back(format!("{} {text}", desk.clock()));
    }

    /// What became of a version of the desktop's own code or the Kernel's.
    fn core_news(&mut self, part: Part, news: News, desk: &mut dyn Desk) {
        let name = part.name();
        let asked = self.core_asked;
        let (tone, state, notice, line) = match news {
            News::Changed {
                from,
                to,
                load_ms,
                rebuilt,
            } => {
                let ms = rebuilt.ms;
                (
                    Tone::Ok,
                    "changed",
                    format!(
                        "{name}を {to} に替えました。開いている物はそのままです{}",
                        rebuilt_told(&rebuilt)
                    ),
                    format!(
                        "{name} {from} → {to}  動かしたまま（読み込み {load_ms} ミリ秒、切り替え {ms} ミリ秒）{}",
                        rebuilt_said(&rebuilt)
                    ),
                )
            }
            News::Kept { version } => {
                desk.record(&record(
                    "core",
                    "kept",
                    &format!("{} {version}", part.package()),
                ));
                return;
            }
            News::Failed {
                id,
                version,
                generation,
                to,
                why,
                rebuilt,
            } => {
                let back_to = to.as_deref().unwrap_or(core_code::STARTED);
                let said = (
                    Tone::Attention,
                    "failed",
                    if why == core_code::FELL {
                        format!(
                            "{name} {version} を試している間に止まったので、前の版で起動し直しました"
                        )
                    } else {
                        let back = match &to {
                            Some(to) => format!("{to} に"),
                            None => String::from("もとの版に"),
                        };
                        format!("{name} {version} はうまく動かなかったので、{back}戻しました")
                    },
                    format!(
                        "{name} {version} → {back_to} に戻した: {why}{}",
                        rebuilt_said(&rebuilt)
                    ),
                );
                let session: String = id.to_hex().chars().take(32).collect();
                self.core_failed = Some(StoreRequest {
                    service: part.package().to_string(),
                    version,
                    back_to: to.unwrap_or_else(|| "started".to_string()),
                    profile: Profile::System,
                    generation,
                    session,
                    seq: generation,
                    at_unix_ms: None,
                    reason: "panic".to_string(),
                    by: Part::Desktop.package(),
                });
                self.core_asked = true;
                said
            }
            News::Refused { version, why } => (
                Tone::Attention,
                "refused",
                format!("{name} {version} を入れられませんでした: {why}"),
                format!("{name} {version} を入れられなかった: {why}"),
            ),
        };
        desk.record(&record("core", state, &line));
        if asked || state == "failed" {
            desk.notice(tone, &notice, Leads::Look);
        }
        self.remember(&line, desk);
    }

    /// A change of a running server, from the supervisor.
    fn event(&mut self, line: &str, desk: &mut dyn Desk) {
        let line = line.strip_prefix(LIVE_EVENT).unwrap_or(line);
        let words: Vec<&str> = line.trim_end().split(' ').collect();
        let [event, service, from, to, stopped, reason] = words.as_slice() else {
            return;
        };
        desk.record(&record("service", event, line.trim_end()));
        let mut now_runs = None;
        let why = plain(reason);
        // What the notice says, and the line of `update` about it.
        let said = match *event {
            "started" => {
                now_runs = Some(match *reason {
                    "live_swap" => Runs::Trial(to.to_string()),
                    _ => Runs::Version(to.to_string()),
                });
                // Every start of the desktop has these: no notice.
                if *reason == "resumed" {
                    self.remember(&format!("{service} {to} を前の続きから動かした"), desk);
                }
                None
            }
            "applied" => {
                now_runs = Some(Runs::Version(to.to_string()));
                let pause = match *stopped {
                    "-" => String::new(),
                    ms => format!("（止まったのは {ms} ミリ秒）"),
                };
                let told = match *stopped {
                    "-" => String::from("動かしたまま替えました"),
                    ms => format!("動かしたまま替えました。止まったのは {ms} ミリ秒"),
                };
                Some((
                    Tone::Ok,
                    format!("{service} を {to} に更新しました（{told}）"),
                    format!("{service} {from} → {to}  動かしたまま{pause}"),
                ))
            }
            "supervisor_applied" => {
                // What the one before it refused, or began without limits,
                // is for this one: it is told of everything again.
                self.told_supervisor = false;
                self.unlimited = false;
                Some((
                    Tone::Ok,
                    format!("サービスの監督を {to} に更新しました。サービスは動いたままです"),
                    format!("監督 {from} → {to}  サービスは止めていない"),
                ))
            }
            "rolled_back" | "supervisor_rolled_back" => {
                if *event == "rolled_back" {
                    now_runs = Some(Runs::Version(to.to_string()));
                }
                Some((
                    Tone::Attention,
                    format!(
                        "{service} {from} はうまく動かなかったので、{to} に戻しました（{why}）"
                    ),
                    format!("{service} {from} → {to} に戻した: {why}"),
                ))
            }
            "stopped" | "outcome_unknown" => {
                now_runs = Some(Runs::Stopped(why.clone()));
                Some((
                    Tone::Attention,
                    format!("{service} が止まりました（{why}）"),
                    format!("{service} が止まった（{why}）"),
                ))
            }
            // It does not know the request: a supervisor from before limits.
            "refused" if *service == SUPERVISOR_JOB && *reason == "LIVE_SWAP_BAD_REQUEST" => {
                let text = "サービスの監督が古く、触れてよいファイルを絞れないので、サービスを新しく動かさない";
                let known = self.unlimited;
                self.unlimited = true;
                let told = "サービスを新しく動かせません。サービスの監督が古く、触れてよいファイルを絞れません";
                (!known).then(|| (Tone::Attention, told.to_string(), text.to_string()))
            }
            "refused" => Some((
                Tone::Attention,
                format!("{service} を {to} に更新できませんでした（{why}）"),
                format!("{service} {to} に入れ替えられなかった（{why}）"),
            )),
            "retired" => {
                self.servers.retain(|(name, _)| name != service);
                None
            }
            _ => None,
        };
        // It works: later ends count from the start again.
        self.starts = self.starts.min(1);
        if let Some(state) = now_runs {
            match self.servers.iter_mut().find(|(name, _)| name == service) {
                Some((_, known)) => *known = state,
                None => self.servers.push((service.to_string(), state)),
            }
        }
        if let Some((tone, notice, line)) = said {
            desk.notice(tone, &notice, Leads::Look);
            self.remember(&line, desk);
        }
    }

    // The command -------------------------------------------------------------

    /// Runs one `update` line; `words` follow `update`.
    pub(crate) fn command(
        &mut self,
        words: &[&str],
        desk: &mut dyn Desk,
        write: &mut dyn FnMut(&str),
    ) -> Result<(), Refusal> {
        match words {
            [] => self.show(desk, write),
            ["status"] => self.status(desk, None, false, write),
            ["status", "--json"] => self.status(desk, None, true, write),
            ["status", "--name", name, rest @ ..]
                if kagiroi_pkg_format::names::package_name_ok(name)
                    && matches!(rest, [] | ["--json"]) =>
            {
                self.status(desk, Some(name), !rest.is_empty(), write)
            }
            ["apply"] => self.apply(desk, write),
            ["undo"] => self.undo(desk, write),
            ["auto"] => {
                self.say_auto(write);
                Ok(())
            }
            ["auto", word @ ("on" | "off")] => {
                self.set_auto(*word == "on");
                self.say_auto(write);
                Ok(())
            }
            _ => Err(Refusal::Misused),
        }
    }

    fn set_auto(&mut self, on: bool) {
        self.auto = on;
        if on {
            // What waits now is judged again under the new word.
            self.seen = self.seen.map(|seen| Glance {
                staged: None,
                ..seen
            });
            self.next_look_ms = 0;
        }
    }

    fn say_auto(&self, write: &mut dyn FnMut(&str)) {
        write(if self.auto {
            "届いた更新を確認なしで入れます（次に起動するまで）。権限が増えるもの、再起動が要るもの、\n一度戻したものは、これまでどおり確認します\n"
        } else {
            "届いた更新は、入れる前に確認します。確認なしにするには: update auto on\n"
        });
    }

    /// Do not call show(): it remembers a proposal for the next apply.
    fn status(
        &self,
        desk: &mut dyn Desk,
        filter: Option<&str>,
        json: bool,
        write: &mut dyn FnMut(&str),
    ) -> Result<(), Refusal> {
        let disk = desk.disk().ok_or_else(busy)?;
        let mut view = open_disk(disk)?.ok_or_else(no_disk)?;
        let mut out = if json {
            format!(
                concat!(
                    "{{\"schema\":\"kagiroi.update.status.v1\",\"role\":\"diagnostic_fallback\",",
                    "\"acceptance_eligible\":false,\"release_proof\":false,",
                    "\"auto\":{},\"filter\":{},\"packages\":["
                ),
                self.auto,
                nullable(filter),
            )
        } else {
            String::from("更新状況　場所・パッケージ名・導入版・動作状況\n")
        };
        let mut any = false;
        self.inventory(
            &mut view,
            filter,
            &mut |profile, generation, package, state| {
                let name = &package.name;
                let installed = &package.version;
                let supervisor = name == SUPERVISOR_JOB;
                if json {
                    let facts = observe(state.as_ref(), installed, supervisor);
                    let number =
                        |n: Option<u64>| n.map_or_else(|| "null".into(), |v| v.to_string());
                    if any {
                        out.push(',');
                    }
                    out.push_str(&format!(
                        concat!(
                            "{{\"name\":{},\"profile\":{},\"generation\":{},\"id\":{},",
                            "\"installed\":{},\"state\":{},\"running\":{},\"reason\":{},",
                            "\"progress_permille\":{},\"trial_until_ms\":{}}}"
                        ),
                        js(name),
                        js(profile.as_str()),
                        generation,
                        js(&package.id.to_text()),
                        js(installed),
                        js(facts.state),
                        nullable(facts.running),
                        nullable(facts.reason),
                        number(facts.progress_permille.map(u64::from)),
                        number(facts.trial_until_ms),
                    ));
                    // Stay within the shell pipe capture bound, including the closing bytes.
                    if out.len() + 3 > 256 * 1024 {
                        return Err(coded(
                            "PKG_GUEST_STATUS_TOO_LONG",
                            "一覧が長すぎます",
                            "update status --name <名前> --json で絞り込んでください",
                        ));
                    }
                } else {
                    let detail = match state {
                        Some(ShellPackageStateV1::Rests) => "  稼働は未確認".into(),
                        Some(ShellPackageStateV1::Runs) if supervisor => {
                            "  動作中（稼働版は未確認）".into()
                        }
                        Some(ShellPackageStateV1::Arrives(done)) => {
                            format!("  読み込み中 {}%", done / 10)
                        }
                        other => describe(other, package.kind),
                    };
                    out.push_str(&format!(
                        "  {}  {name}  {installed}{detail}\n",
                        profile.as_str()
                    ));
                }
                any = true;
                Ok(())
            },
        )?;
        if json {
            out.push_str("]}\n");
        } else {
            if !any {
                out.push_str("  （該当するパッケージはありません）\n");
            }
            out.push_str(if self.auto {
                "自動更新　オン\n"
            } else {
                "自動更新　オフ\n"
            });
        }
        write(&out);
        Ok(())
    }

    /// Runtime events identify a service by name, not by profile or package id.
    /// Generations sort names. Check the other profile even in a filtered report.
    fn inventory(
        &self,
        view: &mut dyn View,
        filter: Option<&str>,
        visit: &mut dyn FnMut(
            Profile,
            u64,
            &GenerationPackage,
            Option<ShellPackageStateV1>,
        ) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        let (system, _) = view.current(Profile::System)?;
        let (user, _) = view.current(Profile::User)?;
        for (generation, other) in [(&system, &user), (&user, &system)] {
            for package in &generation.packages {
                let name = package.name.as_str();
                if filter.is_some_and(|wanted| wanted != name) {
                    continue;
                }
                let unique = other
                    .packages
                    .binary_search_by(|p| p.name.as_str().cmp(name))
                    .is_err();
                let state = unique.then(|| self.state_of(name, &package.version));
                visit(generation.profile, generation.number, package, state)?;
            }
        }
        Ok(())
    }

    fn show(&mut self, desk: &mut dyn Desk, write: &mut dyn FnMut(&str)) -> Result<(), Refusal> {
        let disk = desk.disk().ok_or_else(busy)?;
        let mut view = open_disk(disk)?.ok_or_else(no_disk)?;
        let proposal = match propose(&mut view) {
            Ok(proposal) => Some(proposal),
            Err(Refusal::Coded {
                code: "PKG_GUEST_NOTHING_STAGED",
                ..
            }) => None,
            Err(why) => return Err(why),
        };
        match &proposal {
            None => write("届いている更新はありません\n"),
            Some(proposal) => {
                write("届いている更新\n");
                write_changes(proposal, write);
                if proposal.decision == Decision::Refuse {
                    write("  署名か中身の照合が通らないので、入れません\n");
                } else {
                    write("  入れる: update apply\n");
                }
            }
        }
        self.shown = proposal
            .as_ref()
            .filter(|p| p.decision != Decision::Refuse)
            .map(Proposal::confirm);
        write("いま使っている版\n");
        let mut none = true;
        self.inventory(&mut view, None, &mut |profile, _, package, state| {
            none = false;
            let origin = if state.is_none() {
                format!("{}  ", profile.as_str())
            } else {
                String::new()
            };
            let detail = describe(state, package.kind);
            write(&format!(
                "  {origin}{} {}{detail}\n",
                package.name, package.version
            ));
            Ok(())
        })?;
        if none {
            write("  （まだ何も入っていません）\n");
        }
        if !self.past.is_empty() {
            write("この起動での動き\n");
            for line in self.past.iter().rev() {
                write(&format!("  {line}\n"));
            }
        }
        write(&format!(
            "一つ前に戻す: update undo    確認なしで入れる: update auto on（いまは {}）\n",
            if self.auto { "on" } else { "off" }
        ));
        Ok(())
    }

    /// Applies the staged update the person was told of: the very same one.
    fn apply(&mut self, desk: &mut dyn Desk, write: &mut dyn FnMut(&str)) -> Result<(), Refusal> {
        let proposal = {
            let disk = desk.disk().ok_or_else(busy)?;
            let mut view = open_disk(disk)?.ok_or_else(no_disk)?;
            let proposal = propose(&mut view)?;
            let confirm = proposal.confirm();
            if proposal.decision != Decision::Refuse && self.shown.as_ref() != Some(&confirm) {
                write("届いている更新\n");
                write_changes(&proposal, write);
                write("この内容で入れるには、もう一度 update apply\n");
                self.shown = Some(confirm);
                return Ok(());
            }
            if proposal.decision == Decision::Refuse {
                return Err(coded(
                    "PKG_GUEST_ADD_REFUSED",
                    "届いた更新に、署名か中身の照合の通らないものがある",
                    "ホストで作り直して送る",
                ));
            }
            proposal.write(&mut view)?;
            proposal
        };
        write("入れました\n");
        write_changes(&proposal, write);
        self.applied(&proposal, "", desk);
        Ok(())
    }

    /// A press on a notice or in the updates view.
    pub(crate) fn asked(&mut self, ask: Ask) {
        self.asked = Some(ask);
    }

    /// The mark of the update that waits for a press ([`Leads::Apply`]).
    pub(crate) fn offered(&self) -> Option<u64> {
        self.shown.as_deref().and_then(mark)
    }

    fn carry_out(&mut self, ask: Ask, desk: &mut dyn Desk) {
        let nothing = &mut |_: &str| {};
        let (failed, result) = match ask {
            Ask::Auto(on) => return self.set_auto(on),
            Ask::Apply(told) if self.offered() != Some(told) => {
                desk.notice(Tone::Info, "その更新はもう待っていません", Leads::Look);
                return;
            }
            Ask::Apply(_) => ("更新を入れられませんでした", self.apply(desk, nothing)),
            Ask::Undo => ("一つ前に戻せませんでした", self.undo(desk, nothing)),
            Ask::Put(mark) => ("棚から入れられませんでした", self.choose(mark, true, desk)),
            Ask::Take(mark) => ("外せませんでした", self.choose(mark, false, desk)),
            Ask::Go(profile, number) => (
                "その時点に替えられませんでした",
                self.go(Some((profile, number)), desk).map(|_| ()),
            ),
            Ask::Back(profile, number, launch) => (
                "前の版に戻せませんでした",
                self.go(Some((profile, number)), desk)
                    .map(|_| desk.open_again(launch)),
            ),
        };
        let why = match (&result, self.past.back()) {
            (Err(why), _) => format!("{failed}: {}", why.told()),
            // What went in tells of itself ([`Live::applied`]).
            (Ok(()), Some(line)) if !matches!(ask, Ask::Apply(_)) => {
                let what = line.split_once(' ').map_or(&**line, |(_, what)| what);
                desk.notice(Tone::Ok, &politely(what), Leads::Look);
                return;
            }
            (Ok(()), _) => return,
        };
        desk.notice(Tone::Attention, &why, Leads::Look);
    }

    /// The generation before this one, of the profile the last change was in.
    fn undo(&mut self, desk: &mut dyn Desk, write: &mut dyn FnMut(&str)) -> Result<(), Refusal> {
        let lines = self.go(None, desk)?;
        write("一つ前に戻しました\n");
        for line in &lines {
            write(&format!("  {line}\n"));
        }
        Ok(())
    }

    /// Makes a generation the one in use: the one named, or the one before
    /// the last change. Gives what changed.
    fn go(
        &mut self,
        to: Option<(Profile, u64)>,
        desk: &mut dyn Desk,
    ) -> Result<Vec<String>, Refusal> {
        let (said, lines) = {
            let disk = desk.disk().ok_or_else(busy)?;
            let mut view = open_disk(disk)?.ok_or_else(no_disk)?;
            let profile = to.map_or_else(|| last_changed(&mut view), |(profile, _)| profile);
            let (now, _) = view.current(profile)?;
            let number = match (to, &now.previous) {
                (Some((_, number)), _) => number,
                (None, Some(previous)) => previous.number,
                (None, None) => {
                    return Err(coded(
                        "PKG_GUEST_NO_PREVIOUS",
                        "戻す前の状態がありません",
                        "pkg gens で世代を見る",
                    ));
                }
            };
            let then = view.generation(profile, number)?;
            let (_, _, bytes) = switched(&mut view, profile, number)?;
            let slot = 1 - view.reader.slot();
            write_slot(&mut view, slot, &bytes)?;
            let said = match to {
                None => "一つ前に戻した",
                Some(_) if number < now.number => "選んだ時点に戻した",
                Some(_) => "選んだ時点に進めた",
            };
            (said, board::turns(&mut view, &now, &then)?)
        };
        self.next_look_ms = 0;
        let what = lines.join("、");
        self.remember(&format!("{said}: {what}"), desk);
        desk.record(&record("undone", "asked", &what));
        Ok(lines)
    }

    /// Puts a package of the shelf in, or takes one out.
    fn choose(&mut self, mark: u64, put: bool, desk: &mut dyn Desk) -> Result<(), Refusal> {
        let (said, waits) = {
            let disk = desk.disk().ok_or_else(busy)?;
            let mut view = open_disk(disk)?.ok_or_else(no_disk)?;
            let name = shelf::marked(&mut view, mark, put)?;
            let choice = match put {
                true => shelf::put(&mut view, &name)?,
                false => shelf::take(&mut view, &name)?,
            };
            let waits = match &self.shown {
                Some(_) => propose(&mut view).ok().map(|proposal| summary(&proposal)),
                None => None,
            };
            choice.write(&mut view)?;
            (choice.said(true), waits)
        };
        self.moved = waits;
        self.next_look_ms = 0;
        self.remember(&said, desk);
        desk.record(&record("chosen", if put { "put" } else { "taken" }, &said));
        Ok(())
    }

    // The updates view --------------------------------------------------------

    /// An update waits for the person's word.
    pub(crate) fn waits(&self) -> bool {
        self.shown.is_some()
    }

    /// The disk is wanted now, not when the person rests: it was asked for
    /// something, or the updates view (`open`) has not read the store yet.
    pub(crate) fn hurries(&self, open: bool) -> bool {
        self.asked.is_some() || (open && self.stored.as_ref().map(|(seen, _)| *seen) != self.seen)
    }

    /// What the updates view shows, while it is open.
    pub(crate) fn board(&mut self, desk: &mut dyn Desk) -> ShellUpdatesV1 {
        if self.hurries(true)
            && let Some(seen) = self.seen
            && let Some(disk) = desk.disk()
        {
            let stored = open_disk(disk)
                .and_then(|view| board::read(&mut view.ok_or_else(no_disk)?))
                .unwrap_or_else(|why| Stored {
                    trouble: Some(format!("置き場を読めません: {}", why.message().trim_end())),
                    ..Stored::default()
                });
            // It is told of there, and can be pressed there.
            if stored.confirm.is_some() {
                self.shown.clone_from(&stored.confirm);
            }
            self.stored = Some((seen, stored));
        }
        let mut out = ShellUpdatesV1 {
            store: self.seen.is_some(),
            working: self.asked.is_some(),
            auto: self.auto,
            past: self.past.iter().rev().cloned().collect(),
            ..ShellUpdatesV1::default()
        };
        let Some((_, stored)) = &self.stored else {
            return out;
        };
        out.trouble.clone_from(&stored.trouble);
        out.undo = stored.undo;
        out.waiting.clone_from(&stored.waiting);
        out.mac = self.mac(stored);
        out.moments.clone_from(&stored.moments);
        out.shelf.clone_from(&stored.shelf);
        for (name, package) in &stored.packages {
            out.packages.push(ShellPackageV1 {
                state: self.state_of(name, &package.version),
                ..package.clone()
            });
        }
        // The desktop and the Kernel are there without a package too.
        for part in Part::ALL {
            if stored
                .packages
                .iter()
                .any(|(name, _)| name == part.package())
            {
                continue;
            }
            let version = self.cores[part as usize].version();
            out.packages.push(ShellPackageV1 {
                storey: match part {
                    Part::Desktop => ShellStoreyV1::Desktop,
                    Part::Kernel => ShellStoreyV1::Kernel,
                },
                name: part.name().to_string(),
                state: self.state_of(part.package(), &version),
                version,
                reach: None,
                opens: None,
            });
        }
        out
    }

    /// How the package `name`, `version` of it in use, stands now.
    fn state_of(&self, name: &str, version: &str) -> ShellPackageStateV1 {
        use ShellPackageStateV1 as S;
        if let Some(part) = Part::of(name) {
            let core = &self.cores[part as usize];
            let runs = core.version();
            return match (core.read(), core.trial_until(), core.refused(version)) {
                // In steps, so that not every piece draws the view anew.
                (Some(done), ..) => S::Arrives(done / 50 * 50),
                (.., Some(why)) => S::Refused {
                    runs,
                    why: why.to_string(),
                },
                _ if runs != version => S::Other(runs),
                (_, Some(until), _) => S::Trial(until),
                _ => S::Runs,
            };
        }
        if name == SUPERVISOR_JOB {
            return match (self.supervised, self.lost) {
                (true, _) => S::Runs,
                (_, true) => S::Stopped("起動し直しています".into()),
                _ => S::Rests,
            };
        }
        let fell = |one: &&Fallen| one.package == name && one.version.as_deref() == Some(version);
        match self.servers.iter().find(|(known, _)| known == name) {
            None => match self.fallen.iter().find(fell) {
                Some(one) => S::Fell(one.why.clone()),
                None => S::Rests,
            },
            Some((_, Runs::Stopped(why))) => S::Stopped(why.clone()),
            Some((_, Runs::Version(runs) | Runs::Trial(runs))) if runs != version => {
                S::Other(runs.clone())
            }
            Some((_, Runs::Trial(_))) => S::Trial(0),
            Some((_, Runs::Version(_))) => S::Runs,
        }
    }
}

const AMBIGUOUS: &str = "同名のため稼働版を特定できません";

fn nullable(value: Option<&str>) -> String {
    value.map(js).unwrap_or_else(|| "null".into())
}

/// A missing observation is never replaced with the installed version.
struct Observation<'a> {
    state: &'static str,
    running: Option<&'a str>,
    reason: Option<&'a str>,
    progress_permille: Option<u16>,
    trial_until_ms: Option<u64>,
}

fn observe<'a>(
    state: Option<&'a ShellPackageStateV1>,
    installed: &'a str,
    supervisor: bool,
) -> Observation<'a> {
    use ShellPackageStateV1 as S;

    let mut obs = Observation {
        state: "",
        running: None,
        reason: None,
        progress_permille: None,
        trial_until_ms: None,
    };

    let Some(state) = state else {
        obs.state = "ambiguous";
        obs.reason = Some(AMBIGUOUS);
        return obs;
    };
    match state {
        S::Rests => obs.state = "unobserved",
        S::Runs => {
            obs.state = "running";
            if !supervisor {
                obs.running = Some(installed);
            }
        }
        S::Arrives(done) => {
            obs.state = "loading";
            obs.progress_permille = Some(*done);
        }
        S::Trial(until) => {
            obs.state = "trial";
            if !supervisor {
                obs.running = Some(installed);
            }
            if *until != 0 {
                obs.trial_until_ms = Some(*until);
            }
        }
        S::Other(runs) => {
            obs.state = "different";
            if !runs.is_empty() {
                obs.running = Some(runs.as_str());
            }
        }
        S::Refused { runs, why } => {
            obs.state = "refused";
            if !runs.is_empty() {
                obs.running = Some(runs.as_str());
            }
            obs.reason = Some(why.as_str());
        }
        S::Stopped(why) => {
            obs.state = "stopped";
            obs.reason = Some(why.as_str());
        }
        S::Fell(why) => {
            obs.state = "failed";
            obs.reason = Some(why.as_str());
        }
    }

    obs
}

fn describe(state: Option<ShellPackageStateV1>, kind: PackageKind) -> String {
    let Some(state) = state else {
        return format!("  {AMBIGUOUS}");
    };
    match state {
        ShellPackageStateV1::Rests => String::new(),
        ShellPackageStateV1::Runs => "  動いている".into(),
        ShellPackageStateV1::Arrives(_) => "  読み込んでいる".into(),
        ShellPackageStateV1::Trial(_) if kind == PackageKind::Kernel => "  試している".into(),
        ShellPackageStateV1::Trial(_) => "  試している（だめなら前の版に戻る）".into(),
        ShellPackageStateV1::Other(runs) => format!("  いま動いているのは {runs}"),
        ShellPackageStateV1::Refused { runs, why } => {
            format!("  入れられなかった（{why}）。いま動いているのは {runs}")
        }
        ShellPackageStateV1::Stopped(why) => format!("  止まっている（{why}）"),
        ShellPackageStateV1::Fell(why) => format!("  前回は止まった（{why}）"),
    }
}

/// Another request has the disk now.
fn busy() -> Refusal {
    coded(
        "PKG_GUEST_DISK_BUSY",
        "ディスクがほかの読み書きの途中です",
        "少し待って、もう一度",
    )
}

/// A confirmation as a number: a notice carries it.
pub(super) fn mark(confirm: &str) -> Option<u64> {
    u64::from_str_radix(confirm, 16).ok()
}

/// Whether the staged update goes in without asking now, or, `pressed`, by
/// the button of the card that names it.
fn goes_in(proposal: &Proposal, auto: bool, pressed: bool) -> bool {
    match proposal.decision {
        Decision::Auto => true,
        Decision::Refuse => false,
        // `update auto on` stands in for the missing test records only.
        Decision::Confirm => {
            auto && proposal.removed.is_empty()
                && proposal.changes.iter().all(|change| {
                    // The Kernel never goes in by itself. In place it can be
                    // put back, so a person's press is enough.
                    let kernel = pressed && change.apply == Apply::LiveSwap;
                    change
                        .judgment
                        .reasons
                        .iter()
                        .all(|reason| match reason.code {
                            "PKG_POLICY_OUTSIDE_USER_LAYER" => kernel,
                            "PKG_POLICY_GATE_MISSING"
                            | "PKG_POLICY_COMPARE_NOT_VM"
                            | "PKG_POLICY_PURPOSE_MISSING"
                            | "PKG_POLICY_NO_EVIDENCE" => true,
                            _ => false,
                        })
                })
        }
    }
}

/// How a version comes into use, for a person.
fn how(change: &Proposed) -> &'static str {
    match (change.apply, &change.from) {
        _ if Part::of(&change.name).is_some() => "開いている物をそのままに替わる",
        (Apply::LiveSwap, Some(_)) => "動かしたまま入れ替わる",
        (Apply::LiveSwap, None) => "すぐに動き出す",
        (Apply::NextLaunch, _) => "次に開いたときから",
        (Apply::Reboot, _) => "再起動のあと",
    }
}

fn write_changes(proposal: &Proposal, write: &mut dyn FnMut(&str)) {
    for (name, version, _) in &proposal.removed {
        write(&format!("  {name} {version} を外す\n"));
    }
    // A reason the changes share is said once, below them.
    let mut shared: Vec<String> = Vec::new();
    for change in &proposal.changes {
        match &change.from {
            Some(from) => write(&format!("  {} {from} → {}", change.name, change.to)),
            None => write(&format!("  {} {}（新しい）", change.name, change.to)),
        }
        write(&format!("  {}\n", how(change)));
        if let Some(news) = &change.news {
            write(&format!("    変わったこと: {news}\n"));
        }
        for reason in &change.judgment.reasons {
            let text = match reason.code {
                "PKG_POLICY_GATE_MISSING" => "検査に合格した記録が付いていない".into(),
                "PKG_POLICY_CAPS_WIDENED" => {
                    format!("これまで触れなかったものに触れる: {}", reason.detail)
                }
                _ => reason.detail.clone(),
            };
            if !shared.contains(&text) {
                shared.push(text);
            }
        }
    }
    for text in shared {
        write(&format!("  確認する理由: {text}\n"));
    }
}

/// The supervisor's reason for a person; one without words here as it is.
fn plain(reason: &str) -> String {
    let secs = reason
        .strip_prefix("no_health_within_")
        .and_then(|rest| rest.strip_suffix('s'))
        .map(|secs| secs.trim_end_matches(".0"));
    match (reason, secs) {
        (_, Some(secs)) => format!("{secs} 秒待っても、正常に動いた知らせが無い"),
        ("closed", _) => "途中で終わってしまう".into(),
        ("deadline", _) => "返事が来なくなった".into(),
        _ if reason.starts_with("protocol_error") => "決まりと違う返事をした".into(),
        _ if reason.starts_with("start_failed") => "起動できない".into(),
        _ => reason.into(),
    }
}

/// What people should know of values that were rebuilt; empty when there is
/// nothing.
fn rebuilt_said(rebuilt: &core_code::Rebuilt) -> String {
    let mut said = String::new();
    if rebuilt.made != 0 {
        said = format!("。データ {} 個を新しい形に組み替えた", rebuilt.made);
    }
    if let Some(first) = rebuilt.anew.first() {
        said = format!(
            "{said}。{} か所ははじめの値に戻った（{first}）",
            rebuilt.anew.len()
        );
    }
    said
}

/// The same on a card: only what is not as the person left it.
fn rebuilt_told(rebuilt: &core_code::Rebuilt) -> String {
    match rebuilt.anew.first() {
        Some(first) => format!(
            "。{} か所は、はじめの値に戻りました（{first}）",
            rebuilt.anew.len()
        ),
        None => String::new(),
    }
}

/// A line of the record as a card says it: `Sums 1.0 を入れた` is `Sums 1.0
/// を入れました`. What follows a colon stays. All of its verbs take た as
/// they are (入れる, 外す, 戻す, 進める, にする).
fn politely(line: &str) -> String {
    let (did, what) = match line.split_once(": ") {
        Some((did, what)) => (did, format!(": {what}")),
        None => (line, String::new()),
    };
    match did.strip_suffix('た') {
        Some(stem) => format!("{stem}ました{what}"),
        None => line.to_string(),
    }
}

/// `memo 1.0 → 1.1、clock 2.0（新しい） ほか 3 件`, for the record and for
/// what is typed: with the names of the packages.
fn summary(proposal: &Proposal) -> String {
    listed(proposal, false)
}

/// The same for people: with what each is called on the desktop.
fn told(proposal: &Proposal) -> String {
    listed(proposal, true)
}

fn listed(proposal: &Proposal, called: bool) -> String {
    let changed = proposal.changes.iter().map(|change| {
        let name = if called {
            &change.seat.name
        } else {
            &change.name
        };
        match &change.from {
            Some(from) => format!("{name} {from} → {}", change.to),
            None => format!("{name} {}（新しい）", change.to),
        }
    });
    let removed = proposal.removed.iter().map(|(name, version, title)| {
        format!("{} {version} を外す", if called { title } else { name })
    });
    let all: Vec<String> = changed.chain(removed).collect();
    let mut out = all.iter().take(2).cloned().collect::<Vec<_>>().join("、");
    if all.len() > 2 {
        out.push_str(&format!(" ほか {} 件", all.len() - 2));
    }
    out
}

/// One line of the serial record.
fn record(what: &str, state: &str, detail: &str) -> String {
    let line = format!(
        "{{\"schema\":\"kagiroi.update.v1\",\"what\":{},\"state\":{},\"detail\":{},\"role\":\"diagnostic_fallback\",\"acceptance_eligible\":false,\"release_proof\":false}}\n",
        js(what),
        js(state),
        js(detail.trim_end())
    );
    ascii(&line)
}

/// `text` for the serial line, which carries ASCII only: the rest as `\uXXXX`.
pub(crate) fn ascii(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

struct Plan {
    /// As [`Part::ALL`]: newer code, when the generation has a version of it.
    cores: [Option<Wanted>; 2],
    /// The supervisor's program in the mounted store.
    program: Option<String>,
    /// Servers of the generation, the supervisor not counted.
    servers: usize,
    /// What brings the supervisor to the generation.
    lines: String,
}

/// The profile the last change of the store was in: the slot that is not in
/// use still names the generations from before it.
pub(super) fn last_changed(view: &mut DiskView<'_>) -> Profile {
    let current = *view.reader.superblock();
    let mut other = vec![0u8; IMAGE_BLOCK_BYTES as usize];
    let at = (1 - view.reader.slot()) as u64 * IMAGE_BLOCK_BYTES;
    let read = view.reader.source_mut().read_exact_at(at, &mut other);
    match read.ok().and_then(|()| Superblock::decode(&other).ok()) {
        Some(before) if before.user == current.user && before.system != current.system => {
            Profile::System
        }
        _ => Profile::User,
    }
}

/// What the supervisor runs: a part of the system (`server`) or a user's own
/// service (`elf` with `[service]`).
pub(super) fn is_server(manifest: &Manifest) -> bool {
    matches!(manifest.kind, PackageKind::Server | PackageKind::Elf)
        && manifest.apply == Apply::LiveSwap
        && manifest.layout == Layout::Prefix
        && manifest.runtime == Runtime::Linux
}

/// The servers of the generation in use. A user's package stands before the
/// system's of the same name.
fn plan(view: &mut DiskView<'_>) -> Result<Plan, Refusal> {
    let marks = view.rollbacks()?;
    let mut names: Vec<String> = Vec::new();
    let mut deploys = String::new();
    let mut program = None;
    let mut servers = 0;
    let mut cores = [None, None];
    for profile in [Profile::User, Profile::System] {
        let (generation, _) = view.current(profile)?;
        for package in &generation.packages {
            let manifest = view.manifest(&package.id)?;
            let part = Part::of(&package.name).filter(|part| match part {
                Part::Desktop => {
                    manifest.kind == PackageKind::Libos
                        && manifest.provides == Some(Runtime::Native)
                }
                Part::Kernel => manifest.kind == PackageKind::Kernel,
            });
            if let Some(part) = part.filter(|_| profile == Profile::System) {
                // One that failed waits until a person puts it in again.
                if !marks.iter().any(|mark| {
                    mark.package == package.id && mark.from_generation == generation.number
                }) {
                    cores[part as usize] = Some(core_file(
                        view,
                        part,
                        &manifest,
                        package.id,
                        generation.number,
                    )?);
                }
                continue;
            }
            if !is_server(&manifest) || names.contains(&package.name) {
                continue;
            }
            names.push(package.name.clone());
            let supervisor = package.name == SUPERVISOR_JOB;
            if supervisor {
                program = manifest
                    .entries
                    .first()
                    .map(|e| format!("{}/{}/{}", super::PREFIX_ROOT, package.name, e.path));
            } else {
                servers += 1;
            }
            // The supervisor went back from this very version while it has
            // been in the generation: only another version starts it again.
            let mut back = false;
            for mark in marks
                .iter()
                .filter(|m| m.profile == profile && m.package == package.id)
            {
                back |= held_since(view, profile, generation.number, &package.id)?
                    <= mark.from_generation;
            }
            if back {
                continue;
            }
            let digest = manifest
                .tree
                .ok_or_else(|| super::failed("説明書きに木が無い"))?;
            let tree = view.tree(&digest)?;
            let text = manifest
                .to_canonical()
                .map_err(|e| super::failed(format!("説明書き: {e}")))?;
            deploys.push_str(&deploy_line(
                &manifest,
                &text,
                &tree,
                StorePlace {
                    profile,
                    generation: generation.number,
                    id: package.id,
                },
            ));
        }
    }
    let names: Vec<String> = names.iter().map(|name| js(name)).collect();
    Ok(Plan {
        cores,
        program,
        servers,
        lines: format!(
            "{{\"op\":\"keep\",\"services\":[{}]}}\n{deploys}",
            names.join(",")
        ),
    })
}

/// Where new code of `part` lies in the store.
fn core_file(
    view: &mut DiskView<'_>,
    part: Part,
    manifest: &Manifest,
    id: Sha256Digest,
    generation: u64,
) -> Result<Wanted, Refusal> {
    let digest = manifest
        .tree
        .ok_or_else(|| super::failed("説明書きに木が無い"))?;
    let tree = view.tree(&digest)?;
    let (size, file) = tree
        .entries()
        .iter()
        .find_map(|entry| match &entry.kind {
            TreeEntryKind::File { size, sha256, .. } if entry.path == part.file() => {
                Some((*size, *sha256))
            }
            _ => None,
        })
        .ok_or_else(|| super::failed(format!("{} が入っていない", part.file())))?;
    let object = view
        .reader
        .index()
        .object(&file)
        .filter(|object| object.length == size)
        .ok_or_else(|| super::failed(format!("{} の中身が無い", part.file())))?;
    Ok(Wanted {
        id,
        version: manifest.version.clone(),
        file,
        offset: object.offset,
        size,
        generation,
        free: view.reader.superblock().used_blocks * IMAGE_BLOCK_BYTES,
    })
}

/// The first generation of the unbroken run up to `number` that holds `id`.
fn held_since(
    view: &mut DiskView<'_>,
    profile: Profile,
    number: u64,
    id: &Sha256Digest,
) -> Result<u64, Refusal> {
    let mut first = number;
    let mut at = view.generation(profile, number)?;
    while at.packages.iter().any(|p| p.id == *id) {
        first = at.number;
        // The host drops generations of long ago.
        match at
            .previous
            .map(|before| view.generation(profile, before.number))
        {
            Some(Ok(before)) => at = before,
            _ => break,
        }
    }
    Ok(first)
}
