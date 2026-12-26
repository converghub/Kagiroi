//! The trail as rows to draw: pure data, no pixels.
//!
//! A header, then the turn's events that belong to no plan step, then one
//! row per plan step with the events seen while it was in progress, the
//! last agent message and a footer saying where every row came from. Facts
//! are short Japanese strings the renderer aligns to the right.

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::model::{Approval, ApprovalDecision, ApprovalState, CodexTrail, Item};
use super::parse::{
    ApprovalKind, ChangeKind, CommandAction, ItemDetail, ItemStatus, StepStatus, TurnStatus,
};

pub const LABEL: &str = "Codex";
pub const FOOTER: &str = "表示は Codex app-server の記録だけです";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnMark {
    Running,
    Done,
    Interrupted,
    Failed,
    /// No turn yet, or a status the schema does not name.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeaderRow {
    pub label: &'static str,
    /// The turn's place among the turns this trail saw start.
    pub turn: Option<u32>,
    /// Plan steps completed and in the plan.
    pub progress: Option<(usize, usize)>,
    pub mark: TurnMark,
    pub facts: String,
    /// The error message of a failed turn.
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepMark {
    Done,
    Current,
    Pending,
    /// In progress when the turn failed or was interrupted.
    Failed,
    /// An approval for this step is waiting.
    NeedsApproval,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepRow {
    pub index: usize,
    pub mark: StepMark,
    pub text: String,
    pub facts: String,
}

/// The kinds of event the schema tells apart: a command, which the
/// app-server itself may read as reading a file, searching or listing
/// files; a file change; and an approval request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    Command,
    Change,
    Read,
    Search,
    List,
    Approval,
}

impl EventKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Command => "コマンド",
            Self::Change => "変更",
            Self::Read => "読んだ",
            Self::Search => "検索",
            Self::List => "一覧",
            Self::Approval => "承認",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventMark {
    Running,
    Done,
    Failed,
    Declined,
    NeedsApproval,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventRow {
    /// The plan step it is nested under; `None` for the turn itself.
    pub step: Option<usize>,
    pub kind: EventKind,
    pub mark: EventMark,
    pub text: String,
    /// The reason an approval request gives.
    pub detail: Option<String>,
    pub facts: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrailRow {
    Header(HeaderRow),
    Step(StepRow),
    Event(EventRow),
    /// Events of a group not shown as rows.
    More {
        step: Option<usize>,
        text: String,
    },
    /// The last agent message of the turn.
    Message(String),
    Footer(&'static str),
}

/// Japanese duration: `1秒未満`, `12秒`, `1分05秒`, `2時間03分`.
pub fn duration_text(ms: u64) -> String {
    let seconds = ms / 1000;
    if ms < 1000 {
        String::from("1秒未満")
    } else if seconds < 60 {
        format!("{seconds}秒")
    } else if seconds < 3600 {
        format!("{}分{:02}秒", seconds / 60, seconds % 60)
    } else {
        format!("{}時間{:02}分", seconds / 3600, seconds % 3600 / 60)
    }
}

fn join_facts(parts: &[String]) -> String {
    let mut joined = String::new();
    for part in parts.iter().filter(|part| !part.is_empty()) {
        if !joined.is_empty() {
            joined.push_str(" · ");
        }
        joined.push_str(part);
    }
    joined
}

fn elapsed(since: Option<u64>, now_ms: u64) -> String {
    since.map_or_else(String::new, |since| {
        duration_text(now_ms.saturating_sub(since))
    })
}

/// How long an item took: the record's own duration, else the record's
/// start and end times, else the times this trail received them.
fn item_duration(item: &Item) -> Option<u64> {
    if let ItemDetail::Command {
        duration_ms: Some(ms),
        ..
    } = item.detail
        && let Ok(ms) = u64::try_from(ms)
    {
        return Some(ms);
    }
    if let (Some(start), Some(end)) = (item.record_started_unix_ms, item.record_completed_unix_ms)
        && let Ok(ms) = u64::try_from(end - start)
    {
        return Some(ms);
    }
    match (item.received_start_ms, item.received_end_ms) {
        (Some(start), Some(end)) => end.checked_sub(start),
        _ => None,
    }
}

fn item_mark(item: &Item) -> EventMark {
    match item.status {
        ItemStatus::InProgress => EventMark::Running,
        ItemStatus::Completed => match item.detail {
            ItemDetail::Command {
                exit_code: Some(code),
                ..
            } if code != 0 => EventMark::Failed,
            _ => EventMark::Done,
        },
        ItemStatus::Failed => EventMark::Failed,
        ItemStatus::Declined => EventMark::Declined,
        ItemStatus::Unknown => EventMark::Unknown,
    }
}

/// Facts of an item: elapsed time while it runs, its duration (and a
/// non-zero exit code) once done.
fn item_facts(item: &Item, now_ms: u64) -> String {
    match item.status {
        ItemStatus::InProgress => {
            let output = if item.output_lines > 0 {
                format!("出力 {}行", item.output_lines)
            } else {
                String::new()
            };
            join_facts(&[output, elapsed(item.received_start_ms, now_ms)])
        }
        ItemStatus::Declined => String::from("断られました"),
        _ => {
            let exit = match item.detail {
                ItemDetail::Command {
                    exit_code: Some(code),
                    ..
                } if code != 0 => format!("終了 {code}"),
                _ => String::new(),
            };
            let duration = item_duration(item).map_or_else(String::new, duration_text);
            join_facts(&[duration, exit])
        }
    }
}

/// The app-server's own reading of a command, when every action of it is
/// of one kind.
fn command_kind(command: &str, actions: &[CommandAction]) -> (EventKind, String) {
    let fallback = || String::from(command);
    let all = |test: fn(&CommandAction) -> bool| !actions.is_empty() && actions.iter().all(test);
    if all(|action| matches!(action, CommandAction::Read { .. })) {
        let named = actions.iter().find_map(|action| match action {
            CommandAction::Read { path, name } => path.clone().or_else(|| name.clone()),
            _ => None,
        });
        (EventKind::Read, named.unwrap_or_else(fallback))
    } else if all(|action| matches!(action, CommandAction::Search { .. })) {
        let query = actions.iter().find_map(|action| match action {
            CommandAction::Search { query, .. } => query.clone(),
            _ => None,
        });
        (EventKind::Search, query.unwrap_or_else(fallback))
    } else if all(|action| matches!(action, CommandAction::ListFiles { .. })) {
        let path = actions.iter().find_map(|action| match action {
            CommandAction::ListFiles { path } => path.clone(),
            _ => None,
        });
        (EventKind::List, path.unwrap_or_else(fallback))
    } else {
        (EventKind::Command, fallback())
    }
}

fn change_label(change: &ChangeKind) -> &'static str {
    match change {
        ChangeKind::Add => "追加",
        ChangeKind::Delete => "削除",
        ChangeKind::Update => "変更",
        ChangeKind::Move { .. } => "移動",
        ChangeKind::Unknown => "",
    }
}

/// One group's rows in the order they were received.
struct Group {
    step: Option<usize>,
    /// (receive time, row); rows of items first seen complete sort by
    /// their end.
    events: Vec<(u64, TrailRow)>,
    pending: Vec<TrailRow>,
}

fn item_rows(item: &Item, step: Option<usize>, now_ms: u64, out: &mut Vec<(u64, TrailRow)>) {
    let at = item
        .received_start_ms
        .or(item.received_end_ms)
        .unwrap_or_default();
    let event = |kind, text: String| {
        TrailRow::Event(EventRow {
            step,
            kind,
            mark: item_mark(item),
            text,
            detail: None,
            facts: item_facts(item, now_ms),
        })
    };
    match &item.detail {
        ItemDetail::Command {
            command, actions, ..
        } => {
            let (kind, text) = command_kind(command, actions);
            out.push((at, event(kind, text)));
        }
        ItemDetail::WebSearch { query } => out.push((at, event(EventKind::Search, query.clone()))),
        ItemDetail::FileChange {
            changes,
            changes_cut,
        } => {
            for change in changes {
                let text = match &change.change {
                    ChangeKind::Move { to } => format!("{} → {}", change.path, to),
                    _ => change.path.clone(),
                };
                let facts = join_facts(&[
                    String::from(change_label(&change.change)),
                    match item.status {
                        ItemStatus::Declined => String::from("断られました"),
                        _ => String::new(),
                    },
                ]);
                out.push((
                    at,
                    TrailRow::Event(EventRow {
                        step,
                        kind: EventKind::Change,
                        mark: item_mark(item),
                        text,
                        detail: None,
                        facts,
                    }),
                ));
            }
            if *changes_cut > 0 {
                out.push((
                    at,
                    TrailRow::More {
                        step,
                        text: format!("ほか {changes_cut} ファイル"),
                    },
                ));
            }
        }
        ItemDetail::AgentMessage { .. } | ItemDetail::Other { .. } => {}
    }
}

/// What an approval is about: its command, or the paths the request names,
/// else those of its item.
fn approval_text(trail: &CodexTrail, approval: &Approval) -> String {
    let record = &approval.record;
    match approval.kind {
        ApprovalKind::Command | ApprovalKind::LegacyExec => {
            if let Some(command) = &record.command {
                return command.clone();
            }
            match record.item_id.as_deref().and_then(|id| trail.item(id)) {
                Some(Item {
                    detail: ItemDetail::Command { command, .. },
                    ..
                }) => command.clone(),
                _ => String::new(),
            }
        }
        ApprovalKind::FileChange | ApprovalKind::LegacyPatch => {
            let mut paths: Vec<&str> = record.paths.iter().map(String::as_str).collect();
            if paths.is_empty()
                && let Some(Item {
                    detail: ItemDetail::FileChange { changes, .. },
                    ..
                }) = record.item_id.as_deref().and_then(|id| trail.item(id))
            {
                paths = changes.iter().map(|change| change.path.as_str()).collect();
            }
            if paths.is_empty() {
                return record.grant_root.clone().unwrap_or_default();
            }
            paths.join(", ")
        }
    }
}

fn approval_facts(state: ApprovalState) -> (EventMark, &'static str) {
    let answered = match state {
        ApprovalState::Pending => return (EventMark::NeedsApproval, "待っています"),
        ApprovalState::Answered { decision, .. } => Some(decision),
        ApprovalState::Resolved { answered, .. } => answered,
    };
    match answered {
        Some(ApprovalDecision::ApproveOnce) => (EventMark::Done, "承認しました"),
        Some(ApprovalDecision::Decline) => (EventMark::Declined, "断りました"),
        None => (EventMark::Unknown, "解決済み"),
    }
}

/// The trail as rows at `now_ms`. Each group shows at most
/// `max_events_per_group` of its latest events, and every approval still
/// waiting.
pub fn rows(trail: &CodexTrail, now_ms: u64, max_events_per_group: usize) -> Vec<TrailRow> {
    let plan = trail.plan();
    let turn = trail.turn();
    let turn_ended_badly = turn
        .is_some_and(|turn| matches!(turn.status, TurnStatus::Failed | TurnStatus::Interrupted));

    // Groups: the turn itself, then each plan step.
    let mut groups: Vec<Group> = core::iter::once(None)
        .chain((0..plan.len()).map(Some))
        .map(|step| Group {
            step,
            events: Vec::new(),
            pending: Vec::new(),
        })
        .collect();
    let group_of = |step: Option<usize>| match step {
        Some(index) if index < plan.len() => index + 1,
        _ => 0,
    };
    for item in trail.items() {
        let group = group_of(item.step);
        let step = groups[group].step;
        item_rows(item, step, now_ms, &mut groups[group].events);
    }
    for approval in trail.approvals() {
        let group = group_of(approval.step);
        let (mark, facts) = approval_facts(approval.state);
        let row = TrailRow::Event(EventRow {
            step: groups[group].step,
            kind: EventKind::Approval,
            mark,
            text: approval_text(trail, approval),
            detail: approval.record.reason.clone(),
            facts: String::from(facts),
        });
        if approval.state == ApprovalState::Pending {
            groups[group].pending.push(row);
        } else {
            groups[group].events.push((approval.received_ms, row));
        }
    }

    let mut out = Vec::new();
    let (mark, facts, detail) = match turn {
        None => (TurnMark::Unknown, String::new(), None),
        Some(turn) => {
            let measured = match (turn.received_start_ms, turn.received_end_ms) {
                (Some(start), Some(end)) => end.checked_sub(start),
                _ => None,
            };
            let duration = turn
                .record_duration_ms
                .and_then(|ms| u64::try_from(ms).ok())
                .or(measured)
                .map_or_else(String::new, duration_text);
            match turn.status {
                TurnStatus::InProgress => (
                    TurnMark::Running,
                    join_facts(&[
                        String::from("進行中"),
                        elapsed(turn.received_start_ms, now_ms),
                    ]),
                    None,
                ),
                TurnStatus::Completed => (
                    TurnMark::Done,
                    join_facts(&[String::from("完了"), duration]),
                    None,
                ),
                TurnStatus::Interrupted => (
                    TurnMark::Interrupted,
                    join_facts(&[String::from("中断"), duration]),
                    None,
                ),
                TurnStatus::Failed => (
                    TurnMark::Failed,
                    join_facts(&[String::from("失敗"), duration]),
                    turn.error.clone(),
                ),
                TurnStatus::Unknown => (TurnMark::Unknown, String::new(), None),
            }
        }
    };
    out.push(TrailRow::Header(HeaderRow {
        label: LABEL,
        turn: turn.and_then(|turn| turn.ordinal),
        progress: trail.progress(),
        mark,
        facts,
        detail,
    }));

    for group in groups {
        if let Some(index) = group.step {
            let step = &plan[index];
            let mark = if !group.pending.is_empty() {
                StepMark::NeedsApproval
            } else {
                match step.status {
                    StepStatus::Completed => StepMark::Done,
                    StepStatus::InProgress if turn_ended_badly => StepMark::Failed,
                    StepStatus::InProgress => StepMark::Current,
                    StepStatus::Pending | StepStatus::Unknown => StepMark::Pending,
                }
            };
            let facts = match (step.status, step.started_ms, step.finished_ms) {
                (StepStatus::InProgress, Some(start), _) if !turn_ended_badly => {
                    duration_text(now_ms.saturating_sub(start))
                }
                (StepStatus::Completed, Some(start), Some(end)) => {
                    duration_text(end.saturating_sub(start))
                }
                _ => String::new(),
            };
            out.push(TrailRow::Step(StepRow {
                index,
                mark,
                text: step.text.clone(),
                facts,
            }));
        }
        let mut events = group.events;
        events.sort_by_key(|(at, _)| *at);
        let hidden = events.len().saturating_sub(max_events_per_group);
        if hidden > 0 {
            out.push(TrailRow::More {
                step: group.step,
                text: format!("ほか {hidden} 件"),
            });
        }
        out.extend(events.into_iter().skip(hidden).map(|(_, row)| row));
        out.extend(group.pending);
    }
    if trail.items_dropped() > 0 {
        out.push(TrailRow::More {
            step: None,
            text: format!("ほか {} 件は保持していません", trail.items_dropped()),
        });
    }
    if let Some(message) = trail.agent_message() {
        out.push(TrailRow::Message(String::from(message)));
    }
    out.push(TrailRow::Footer(FOOTER));
    out
}
