//! What the updates view (`updates.rs`) shows, in plain types: the package
//! store's side fills them in (`crate::shell::pkg::board`), the view draws
//! them. Neither knows the other.

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use super::update_picture::ShellPictureV1;

/// A storey of the system seen as a building, from the top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellStoreyV1 {
    Programs,
    Services,
    Desktop,
    Kernel,
}

/// How a package stands now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellPackageStateV1 {
    /// Its next start is this version.
    Rests,
    Runs,
    /// Its code is being read: so many thousandths of it.
    Arrives(u16),
    /// The version before it comes back unless it proves to work, by this
    /// time on the clock of `ShellSnapshotV1::uptime_ms` (0: not known).
    Trial(u64),
    /// This other version still runs.
    Other(String),
    /// It could not go in, and why; `runs` goes on.
    Refused {
        runs: String,
        why: String,
    },
    /// Why it does not run.
    Stopped(String),
    /// A program that ended by itself when it was last open, and why. Its
    /// next start is this version.
    Fell(String),
}

/// How far a program reaches into a place files are kept in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellReachV1 {
    /// It is not shown what is there.
    Hidden,
    /// It may look.
    Look,
    /// It may look and change.
    Change,
}

/// Whether a package of the shelf is in use. A number names the version that
/// is, for the press that takes it out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellShelfStandV1 {
    Offered,
    InUse(u64),
    /// Another version is.
    Other {
        version: String,
        mark: u64,
        /// The one on the shelf comes after it.
        newer: bool,
    },
}

/// A package on the shelf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellShelfItemV1 {
    pub name: String,
    pub picture: ShellPictureV1,
    /// What it is for, in one line.
    pub about: String,
    /// What is new in this version, in one line.
    pub news: Option<String>,
    pub version: String,
    /// Names this version, for the press that puts it in.
    pub mark: u64,
    pub stands: ShellShelfStandV1,
    /// As [`ShellPackageV1::reach`].
    pub reach: Option<[ShellReachV1; 3]>,
    /// Everything it may use, in a person's words.
    pub uses: Vec<String>,
    /// The line that opens it once it is in use.
    pub opens: Option<String>,
}

impl ShellShelfItemV1 {
    /// A version of it is in use.
    pub(super) const fn here(&self) -> bool {
        !matches!(self.stands, ShellShelfStandV1::Offered)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellPackageV1 {
    pub storey: ShellStoreyV1,
    pub name: String,
    pub version: String,
    pub state: ShellPackageStateV1,
    /// What the system lets it reach: the person's own files, the working
    /// folder, the temporary files. None where nothing holds it to that.
    pub reach: Option<[ShellReachV1; 3]>,
    /// The line that opens it, when it is something to open.
    pub opens: Option<String>,
}

/// How a new version comes into use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellUpdateWayV1 {
    /// While it runs; the version before it comes back when it fails.
    InPlace,
    /// Starts at once.
    AtOnce,
    /// With the next start of the program.
    NextOpen,
    /// With the next start of the system.
    Restart,
}

/// A package the update brings (`from` none), changes or takes away (`to`
/// none).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellUpdateChangeV1 {
    pub storey: ShellStoreyV1,
    pub name: String,
    pub from: Option<String>,
    pub to: Option<String>,
    /// What is new in it, in one line.
    pub news: Option<String>,
    pub way: ShellUpdateWayV1,
}

/// An update that arrived and is not in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellUpdateWaitingV1 {
    /// Names it for the press that puts it in; none when it can not go in,
    /// and why stands in `cautions`.
    pub mark: Option<u64>,
    pub changes: Vec<ShellUpdateChangeV1>,
    /// What to know before it goes in: rights it asks for, no way back.
    pub cautions: Vec<String>,
    /// No record of passed tests came with it.
    pub untested: bool,
}

/// A generation of the store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellMomentV1 {
    /// Of the person's own programs; else of the system.
    pub own: bool,
    pub number: u64,
    pub now: bool,
    /// Something it brought did not work and was left.
    pub failed: bool,
    /// What it brought, such as "memo 1.1".
    pub brought: String,
    /// What changes on the way there from now.
    pub turns: Vec<String>,
    /// The names of what is in use in it.
    pub holds: Vec<String>,
}

/// What the Mac's tool does for this desktop (`scripts/kagiroi_update.py`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellUpdateMakingV1 {
    pub storey: ShellStoreyV1,
    pub name: String,
    /// Since when it makes a new version, on the clock of
    /// [`ShellPackageStateV1::Trial`]; `None` when it could not.
    pub since_ms: Option<u64>,
    /// How long the last one took; 0 when that is not known.
    pub usual_ms: u64,
    /// The file that changed, or why there is no new version: a few lines.
    pub text: String,
}

/// Everything the view shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShellUpdatesV1 {
    /// This desktop has a disk with a package store.
    pub store: bool,
    /// What was pressed is being done.
    pub working: bool,
    /// Updates go in without asking.
    pub auto: bool,
    /// There is a state before the last change.
    pub undo: bool,
    /// What of the store can not be read.
    pub trouble: Option<String>,
    pub waiting: Option<ShellUpdateWaitingV1>,
    pub mac: Option<ShellUpdateMakingV1>,
    pub packages: Vec<ShellPackageV1>,
    /// Oldest first.
    pub moments: Vec<ShellMomentV1>,
    /// What happened since the start, newest first: "14:02 …".
    pub past: Vec<String>,
    /// What can be chosen.
    pub shelf: Vec<ShellShelfItemV1>,
}

impl ShellUpdatesV1 {
    /// Has `say` word every text a version can stand in.
    pub(crate) fn worded(mut self, say: impl Fn(&str) -> Option<String>) -> Self {
        let mut word = |text: &mut String| {
            if let Some(said) = say(text) {
                *text = said;
            }
        };
        for package in &mut self.packages {
            word(&mut package.version);
            if let ShellPackageStateV1::Other(text)
            | ShellPackageStateV1::Refused { runs: text, .. }
            | ShellPackageStateV1::Stopped(text) = &mut package.state
            {
                word(text);
            }
        }
        for offer in &mut self.shelf {
            word(&mut offer.version);
            if let ShellShelfStandV1::Other { version, .. } = &mut offer.stands {
                word(version);
            }
        }
        for change in self.waiting.iter_mut().flat_map(|one| &mut one.changes) {
            change.from.iter_mut().for_each(&mut word);
            change.to.iter_mut().for_each(&mut word);
        }
        for moment in &mut self.moments {
            word(&mut moment.brought);
            moment.turns.iter_mut().for_each(&mut word);
        }
        self.past.iter_mut().for_each(&mut word);
        self
    }

    pub(super) const EMPTY: Self = Self {
        store: false,
        working: false,
        auto: false,
        undo: false,
        trouble: None,
        waiting: None,
        mac: None,
        packages: Vec::new(),
        moments: Vec::new(),
        past: Vec::new(),
        shelf: Vec::new(),
    };

    pub(super) fn moment(&self, own: bool, number: u64) -> Option<&ShellMomentV1> {
        self.moments
            .iter()
            .find(|moment| moment.own == own && moment.number == number)
    }

    /// Something moves by itself or counts down.
    pub(super) fn stirs(&self) -> bool {
        self.working
            || self.waiting.as_ref().is_some_and(|w| w.mark.is_some())
            || self.mac.as_ref().is_some_and(|mac| mac.since_ms.is_some())
            || self.packages.iter().any(|package| {
                matches!(
                    package.state,
                    ShellPackageStateV1::Arrives(_) | ShellPackageStateV1::Trial(_)
                )
            })
    }
}
