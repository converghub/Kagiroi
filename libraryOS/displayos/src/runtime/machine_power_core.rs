//! Shutting down and restarting the machine: what is waited for, in which
//! order, and what the person is told when it does not happen.
//!
//! DisplayOS asks OrchestratorOS, which asks the Kernel. A request that was
//! performed is never answered, so every answer is a refusal. Nothing is
//! stopped before that: a refused request leaves the desktop as it was.

use abi::spawn::machine_power_refusal_errno;

/// How long unconfirmed saves are waited for.
pub(crate) const SETTLE_MS: u64 = 10_000;
/// How long OrchestratorOS has to perform or refuse the request. The request
/// carries this time as its deadline, so a later performance is impossible.
pub(crate) const ANSWER_MS: u64 = 5_000;
/// A program that is being started settles soon: ask again until the deadline.
const BUSY_RETRY_MS: u64 = 250;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PowerAction {
    Off,
    Restart,
}

impl PowerAction {
    pub(crate) const fn operation(self) -> u64 {
        match self {
            Self::Off => abi::syscall::MACHINE_POWER_OP_OFF_V1,
            Self::Restart => abi::syscall::MACHINE_POWER_OP_RESTART_V1,
        }
    }

    pub(crate) const fn doing(self) -> &'static str {
        match self {
            Self::Off => "電源を切ります",
            Self::Restart => "再起動します",
        }
    }

    pub(crate) const fn not_done(self) -> &'static str {
        match self {
            Self::Off => "電源を切れませんでした",
            Self::Restart => "再起動できませんでした",
        }
    }

    pub(crate) const fn verb(self) -> &'static str {
        match self {
            Self::Off => "shutdown",
            Self::Restart => "restart",
        }
    }
}

/// What still has to reach the disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PendingWork {
    /// The first thing that is not confirmed yet.
    pub(crate) waiting: Option<&'static str>,
    /// The last save ended without confirmation.
    pub(crate) save_failed: bool,
    /// A note open in the Memo window has changes that were never saved.
    pub(crate) unsaved_note: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    AlreadyRequested,
    /// This was not confirmed by the disk in time.
    Unconfirmed(&'static str),
    SaveFailed,
    /// Nothing failed: a note has changes its owner has not saved.
    UnsavedNote,
    /// The control lane to OrchestratorOS does not take the request.
    NoChannel,
    NoAnswer,
    /// A program is being started.
    Starting,
    /// This machine has no power control the Kernel can use.
    Unsupported,
    Denied,
    Failed(u32),
}

impl Refusal {
    /// The reason in words; short enough for a notice behind `not_done`.
    pub(crate) const fn reason(self) -> &'static str {
        match self {
            Self::AlreadyRequested => "先に頼まれた終了か再起動の途中です",
            Self::Unconfirmed(what) => what,
            Self::SaveFailed => "保存できたことを確かめられません",
            Self::UnsavedNote => "保存していないノートがあります",
            Self::NoChannel => "OrchestratorOS につながりません",
            Self::NoAnswer => "OrchestratorOS が応えません",
            Self::Starting => "プログラムの起動が終わっていません",
            Self::Unsupported => "このマシンには電源を操作する仕組みがありません",
            Self::Denied => "OrchestratorOS が断りました",
            Self::Failed(_) => "マシンが実行しませんでした",
        }
    }

    /// Whether ending without waiting for the saves would get past it.
    pub(crate) const fn can_be_forced(self) -> bool {
        matches!(
            self,
            Self::Unconfirmed(_) | Self::SaveFailed | Self::UnsavedNote
        )
    }

    fn of_answer(status: u32, reason: u32) -> Self {
        match machine_power_refusal_errno(reason) {
            Some(abi::errno::EBUSY) => Self::Starting,
            Some(abi::errno::ENOSYS) => Self::Unsupported,
            Some(abi::errno::EPERM) => Self::Denied,
            Some(abi::errno::ETIMEDOUT) => Self::NoAnswer,
            None if status == abi::spawn::SPAWN_RESP_STATUS_DENIED => Self::Denied,
            _ => Self::Failed(reason),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Nothing,
    /// Send the request. It must not be performed after `deadline_ms`.
    Ask {
        action: PowerAction,
        deadline_ms: u64,
    },
    /// Over: the machine goes on, for this reason.
    Refused(PowerAction, Refusal),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Settling {
        deadline_ms: u64,
        forced: bool,
    },
    Asking {
        deadline_ms: u64,
        /// None while an answer is awaited.
        ask_at_ms: Option<u64>,
    },
}

pub(crate) struct MachinePower {
    phase: Phase,
    action: PowerAction,
}

impl MachinePower {
    pub(crate) const fn new() -> Self {
        Self {
            phase: Phase::Idle,
            action: PowerAction::Off,
        }
    }

    pub(crate) fn in_progress(&self) -> bool {
        self.phase != Phase::Idle
    }

    /// Start. `forced` does not wait for saves.
    pub(crate) fn request(
        &mut self,
        action: PowerAction,
        forced: bool,
        now_ms: u64,
    ) -> Result<(), Refusal> {
        if self.in_progress() {
            return Err(Refusal::AlreadyRequested);
        }
        self.action = action;
        self.phase = Phase::Settling {
            deadline_ms: now_ms.saturating_add(SETTLE_MS),
            forced,
        };
        Ok(())
    }

    /// The request could not be handed over.
    pub(crate) fn ask_failed(&mut self) -> Step {
        self.refuse(Refusal::NoChannel)
    }

    /// One pass. `answer` is the status and reason of a response that arrived
    /// since the last pass.
    pub(crate) fn tick(
        &mut self,
        now_ms: u64,
        work: PendingWork,
        answer: Option<(u32, u32)>,
    ) -> Step {
        match self.phase {
            Phase::Idle => Step::Nothing,
            Phase::Settling {
                deadline_ms,
                forced,
            } => match work.waiting {
                Some(what) if !forced && now_ms >= deadline_ms => {
                    self.refuse(Refusal::Unconfirmed(what))
                }
                Some(_) if !forced => Step::Nothing,
                _ if !forced && work.save_failed => self.refuse(Refusal::SaveFailed),
                _ if !forced && work.unsaved_note => self.refuse(Refusal::UnsavedNote),
                _ => {
                    let deadline_ms = now_ms.saturating_add(ANSWER_MS);
                    self.phase = Phase::Asking {
                        deadline_ms,
                        ask_at_ms: None,
                    };
                    Step::Ask {
                        action: self.action,
                        deadline_ms,
                    }
                }
            },
            Phase::Asking {
                deadline_ms,
                ask_at_ms,
            } => match (ask_at_ms, answer) {
                (None, Some((status, reason))) => match Refusal::of_answer(status, reason) {
                    Refusal::Starting if now_ms.saturating_add(BUSY_RETRY_MS) < deadline_ms => {
                        self.phase = Phase::Asking {
                            deadline_ms,
                            ask_at_ms: Some(now_ms.saturating_add(BUSY_RETRY_MS)),
                        };
                        Step::Nothing
                    }
                    why => self.refuse(why),
                },
                (None, None) if now_ms > deadline_ms => self.refuse(Refusal::NoAnswer),
                (Some(at), _) if now_ms >= at => {
                    self.phase = Phase::Asking {
                        deadline_ms,
                        ask_at_ms: None,
                    };
                    Step::Ask {
                        action: self.action,
                        deadline_ms,
                    }
                }
                _ => Step::Nothing,
            },
        }
    }

    fn refuse(&mut self, why: Refusal) -> Step {
        self.phase = Phase::Idle;
        Step::Refused(self.action, why)
    }
}
