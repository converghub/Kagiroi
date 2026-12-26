//! Trying a custom panel out before it is kept, and the definitions that
//! worked.
//!
//! `shell custom try mem Memory | Faults: page_faults/s` shows a definition
//! without giving up what stood in its place. The composition in effect
//! remembers what that was (`ShellTrialV1`), so any other change goes on as
//! usual in between; its text form is written without the trial
//! (`ShellConfigV1::settled`), so nothing that saves can keep one by
//! accident. `shell custom keep` ends the trial with the new panel,
//! `shell custom drop` with the old one; so do the buttons at the panel's
//! foot and the first two entries of the command palette.
//!
//! A definition that names a program can be fine as a text and still show
//! nothing: the file is missing, or the program stops. `ShellWorkedV1` keeps
//! the last definitions of each id that did show their values, for
//! `shell custom <id> back`. Each comes with the content of the program it
//! ran (`programs.rs`), so it computes the same after its file was
//! overwritten.
//!
//! A program of the guest that a person let ask (`requests.rs`) begins trials
//! too. Its name goes with the trial, and ending it is the person's.

use super::config::{ShellConfigV1, ShellPanelKindV1};
use super::custom::{SHELL_CUSTOM_PANELS, ShellCustomPanelV1};
use super::programs::ShellCodeV1;
use super::requests::ShellAskerV1;
use super::snapshot::{ShellProgramStateV1, ShellProgramV1};

/// A custom panel being tried out: the slot it stands in and what the end
/// of the trial puts back there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellTrialV1 {
    slot: u8,
    /// The panel with this id before the trial; undefined for a new id.
    was: ShellCustomPanelV1,
    was_shown: bool,
    /// The program that asked for it; `None` for the person's own.
    by: Option<ShellAskerV1>,
}

/// So long after a program changed what is on trial, the person has seen
/// what they keep.
const SEEN_MS: u64 = 1_000;
pub const SHELL_TRIAL_UNSEEN: &str =
    "試しているパネルがいま変わりました。見てから、もう一度選んでください";

impl ShellTrialV1 {
    pub const fn by(&self) -> Option<ShellAskerV1> {
        self.by
    }

    pub const fn slot(&self) -> usize {
        self.slot as usize
    }
}

impl ShellConfigV1 {
    /// The panel being tried out, if there is one.
    pub fn tried(&self) -> Option<&ShellCustomPanelV1> {
        self.custom.get(self.trial?.slot())
    }

    /// Whether the custom panel with that id is the one being tried out.
    pub fn is_tried(&self, id: &str) -> bool {
        self.tried().is_some_and(|panel| panel.id.as_str() == id)
    }

    /// Shows `panel` for now: in the place of the panel with its id, or in a
    /// free slot. Another definition of the panel being tried takes over
    /// from it, and the trial goes on. Why not, when it cannot be shown.
    pub fn with_trial(self, panel: ShellCustomPanelV1) -> Result<Self, &'static str> {
        self.with_trial_by(panel, None)
    }

    /// [`Self::with_trial`] for the program `by`, or for the person.
    pub fn with_trial_by(
        mut self,
        panel: ShellCustomPanelV1,
        by: Option<ShellAskerV1>,
    ) -> Result<Self, &'static str> {
        if ShellPanelKindV1::from_name(panel.id.as_str()).is_some() {
            return Err("その id は組み込みのパネルです");
        }
        if let Some(trial) = &mut self.trial {
            let tried = &mut self.custom[trial.slot()];
            if tried.id != panel.id {
                return Err(
                    "ほかのパネルを試しています。先に shell custom keep か drop で決めてください",
                );
            }
            *tried = panel;
            trial.by = by;
            let kind = ShellPanelKindV1::Custom(trial.slot);
            return Ok(self.with_panel_enabled(kind, true));
        }
        let at = self
            .custom
            .iter()
            .position(|p| p.id == panel.id)
            .or_else(|| self.custom.iter().position(|p| !p.is_defined()))
            .ok_or("自作パネル 3 つが埋まっています。今ある id で試すと、その場所に出ます")?;
        let kind = ShellPanelKindV1::Custom(at as u8);
        self.trial = Some(ShellTrialV1 {
            slot: at as u8,
            was: self.custom[at],
            was_shown: self.panels.iter().any(|s| s.kind == kind && s.enabled),
            by,
        });
        self.custom[at] = panel;
        Ok(self.with_panel_enabled(kind, true))
    }

    /// The composition with the tried panel as one of its own; `None` when
    /// nothing is being tried.
    pub fn with_trial_kept(mut self) -> Option<Self> {
        self.trial.take().map(|_| self)
    }

    /// The composition after the trial, with the panel kept or dropped; the
    /// same one when nothing is being tried.
    pub fn with_trial_ended(self, keep: bool) -> Self {
        if keep {
            self.with_trial_kept().unwrap_or(self)
        } else {
            self.settled()
        }
    }

    /// Whether `next` keeps what a program put on trial only a moment ago:
    /// the person may have meant what stood there before it.
    pub fn keeps_unseen(&self, next: &Self, now_ms: u64) -> bool {
        let trial = self.trial.filter(|_| next.trial.is_none());
        trial.is_some_and(|trial| {
            next.custom[trial.slot()] == self.custom[trial.slot()]
                && trial
                    .by
                    .is_some_and(|by| now_ms.saturating_sub(by.at_ms) < SEEN_MS)
        })
    }

    /// The composition without the trial: what stood in its place is back.
    /// This is the one that is saved.
    pub fn settled(mut self) -> Self {
        let Some(trial) = self.trial.take() else {
            return self;
        };
        self.custom[trial.slot()] = trial.was;
        self.with_panel_enabled(ShellPanelKindV1::Custom(trial.slot), trial.was_shown)
    }

    /// Puts an earlier definition of a custom panel back. During its trial
    /// that is another definition to try, or the end of the trial when it is
    /// the one that stood there before.
    pub fn with_custom_back(self, panel: ShellCustomPanelV1) -> Option<Self> {
        match self.trial {
            Some(trial) if trial.was == panel => Some(self.settled()),
            Some(_) if self.is_tried(panel.id.as_str()) => self.with_trial(panel).ok(),
            _ => self.with_custom(panel),
        }
    }

    /// Whether one of its panels runs that program, or the one the trial
    /// stands for does.
    pub(super) fn runs(&self, code: ShellCodeV1) -> bool {
        let was = self.trial.iter().map(|trial| &trial.was);
        self.custom.iter().chain(was).any(|p| p.code == code)
    }

    /// Whether the trial, if there is one, fits the panels.
    pub(super) fn trial_is_valid(&self) -> bool {
        let Some(trial) = self.trial else {
            return true;
        };
        let was = &trial.was;
        self.custom.get(trial.slot()).is_some_and(|tried| {
            tried.is_defined() && (was.id == tried.id || (!was.is_defined() && !trial.was_shown))
        })
    }
}

/// How many definitions of one id are remembered: the one in effect, and
/// the one before it.
const WORKED_PER_ID: usize = 2;
const WORKED: usize = WORKED_PER_ID * SHELL_CUSTOM_PANELS;

/// The definitions that showed what they define, newest first.
pub struct ShellWorkedV1 {
    panels: [ShellCustomPanelV1; WORKED],
}

impl ShellWorkedV1 {
    pub const EMPTY: Self = Self {
        panels: [ShellCustomPanelV1::EMPTY; WORKED],
    };

    /// Takes one sample of the custom panels. A panel works when it has no
    /// program or its program gave its outputs. One whose program stopped is
    /// nothing to go back to, however long it ran.
    pub fn note(
        &mut self,
        custom: &[ShellCustomPanelV1; SHELL_CUSTOM_PANELS],
        programs: &[ShellProgramV1; SHELL_CUSTOM_PANELS],
    ) {
        for (panel, program) in custom.iter().zip(programs) {
            let works = panel.program.is_empty() || program.state == ShellProgramStateV1::Ok;
            if panel.is_defined() && works {
                self.put_first(panel, custom);
            } else if program.state == ShellProgramStateV1::Failed
                && let Some(at) = self.panels.iter().position(|p| p == panel)
            {
                self.panels[at..].rotate_left(1);
                self.panels[WORKED - 1] = ShellCustomPanelV1::EMPTY;
            }
        }
    }

    fn put_first(
        &mut self,
        panel: &ShellCustomPanelV1,
        custom: &[ShellCustomPanelV1; SHELL_CUSTOM_PANELS],
    ) {
        let of_id = |p: &ShellCustomPanelV1| p.id == panel.id;
        if self.panels.iter().find(|p| of_id(p)) == Some(panel) {
            return;
        }
        // It takes the place of its own older copy, else of the oldest
        // definition of its id, else of the oldest one of a panel that is
        // gone: there is room for all that are not.
        let same = self.panels.iter().position(|p| p == panel);
        let full = self.panels.iter().filter(|p| of_id(p)).count() >= WORKED_PER_ID;
        let at = same.or_else(|| {
            self.panels.iter().rposition(|p| {
                if full {
                    of_id(p)
                } else {
                    !custom.iter().any(|now| now.is_defined() && now.id == p.id)
                }
            })
        });
        let at = at.unwrap_or(WORKED - 1);
        self.panels[..=at].rotate_right(1);
        self.panels[0] = *panel;
    }

    /// Definitions known to have worked before anything is sampled.
    pub(super) fn remember(&mut self, panels: &[ShellCustomPanelV1]) {
        let free = self.panels.iter_mut().rev().filter(|p| !p.is_defined());
        for (slot, panel) in free.zip(panels.iter().filter(|p| p.is_defined())) {
            *slot = *panel;
        }
    }

    pub(super) fn runs(&self, code: ShellCodeV1) -> bool {
        self.panels.iter().any(|panel| panel.code == code)
    }

    /// The last definition of `now`'s id that worked and is not `now`.
    pub fn before(&self, now: &ShellCustomPanelV1) -> Option<ShellCustomPanelV1> {
        self.panels
            .iter()
            .find(|p| p.is_defined() && p.id == now.id && *p != now)
            .copied()
    }
}
