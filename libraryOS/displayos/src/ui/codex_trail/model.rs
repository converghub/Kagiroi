//! What one Codex thread's current turn has done, kept from the app-server's
//! messages and the caller's clock.
//!
//! The model holds records only: the turn, its plan, its items and the
//! approvals the server asked for. Times it measures itself are receive
//! times on the caller's `now_ms` clock; times from the records are kept
//! apart and preferred.

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use super::parse::{
    ApprovalKind, ApprovalRecord, ItemDetail, ItemRecord, ItemStatus, MAX_MESSAGE_CHARS, Message,
    Notification, ParseError, PlanStepRecord, RequestId, ServerRequest, StepStatus, TurnRecord,
    TurnStatus, cap_chars, parse_line,
};

/// Most items of one turn kept; later ones are counted.
pub const MAX_ITEMS: usize = 256;
/// Most approval requests kept at once.
pub const MAX_APPROVALS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    /// The message changed the trail.
    Updated,
    /// A message the trail does not show: another thread or turn, a method
    /// it does not read, a response.
    Ignored,
    /// The line was refused.
    Rejected(ParseError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub id: String,
    /// How many `turn/started` this trail has seen, this one included;
    /// `None` when the turn was first known from one of its items.
    pub ordinal: Option<u32>,
    pub status: TurnStatus,
    pub received_start_ms: Option<u64>,
    pub received_end_ms: Option<u64>,
    /// `durationMs` of the completed turn.
    pub record_duration_ms: Option<i64>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanStep {
    pub text: String,
    pub status: StepStatus,
    /// When this step was first seen in progress.
    pub started_ms: Option<u64>,
    /// When this step was first seen completed.
    pub finished_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    /// The plan step in progress when the item was first seen.
    pub step: Option<usize>,
    pub status: ItemStatus,
    pub detail: ItemDetail,
    pub received_start_ms: Option<u64>,
    pub received_end_ms: Option<u64>,
    /// `startedAtMs` / `completedAtMs`, Unix milliseconds.
    pub record_started_unix_ms: Option<i64>,
    pub record_completed_unix_ms: Option<i64>,
    /// Line feeds counted in `item/commandExecution/outputDelta`.
    pub output_lines: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalDecision {
    /// Approve this one request.
    ApproveOnce,
    Decline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalState {
    Pending,
    /// The user answered here; the server has not said it is resolved.
    Answered {
        decision: ApprovalDecision,
        at_ms: u64,
    },
    /// `serverRequest/resolved` arrived.
    Resolved {
        answered: Option<ApprovalDecision>,
        at_ms: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approval {
    pub request_id: RequestId,
    pub kind: ApprovalKind,
    pub record: ApprovalRecord,
    pub step: Option<usize>,
    pub received_ms: u64,
    pub state: ApprovalState,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CodexTrail {
    thread_id: Option<String>,
    turn: Option<Turn>,
    turns_seen: u32,
    plan: Vec<PlanStep>,
    plan_cut: usize,
    explanation: Option<String>,
    items: Vec<Item>,
    items_dropped: u32,
    approvals: Vec<Approval>,
    approvals_dropped: u32,
    agent_message: Option<String>,
    rejected: u32,
}

impl CodexTrail {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn thread_id(&self) -> Option<&str> {
        self.thread_id.as_deref()
    }

    pub fn turn(&self) -> Option<&Turn> {
        self.turn.as_ref()
    }

    pub fn plan(&self) -> &[PlanStep] {
        &self.plan
    }

    /// Plan steps past the kept ones in the last plan.
    pub fn plan_cut(&self) -> usize {
        self.plan_cut
    }

    pub fn explanation(&self) -> Option<&str> {
        self.explanation.as_deref()
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn items_dropped(&self) -> u32 {
        self.items_dropped
    }

    pub fn approvals(&self) -> &[Approval] {
        &self.approvals
    }

    pub fn approvals_dropped(&self) -> u32 {
        self.approvals_dropped
    }

    pub fn agent_message(&self) -> Option<&str> {
        self.agent_message.as_deref()
    }

    /// Lines refused so far.
    pub fn rejected(&self) -> u32 {
        self.rejected
    }

    pub fn item(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|item| item.id == id)
    }

    /// The plan step in progress: the first one, if several are.
    pub fn current_step(&self) -> Option<usize> {
        self.plan
            .iter()
            .position(|step| step.status == StepStatus::InProgress)
    }

    /// Steps completed and steps in the plan.
    pub fn progress(&self) -> Option<(usize, usize)> {
        if self.plan.is_empty() {
            return None;
        }
        let done = self
            .plan
            .iter()
            .filter(|step| step.status == StepStatus::Completed)
            .count();
        Some((done, self.plan.len()))
    }

    /// Reads one line and applies it.
    pub fn apply_line(&mut self, line: &[u8], now_ms: u64) -> Applied {
        match parse_line(line) {
            Ok(message) => self.apply(message, now_ms),
            Err(error) => {
                self.rejected = self.rejected.saturating_add(1);
                Applied::Rejected(error)
            }
        }
    }

    pub fn apply(&mut self, message: Message, now_ms: u64) -> Applied {
        match message {
            Message::Notification(notification) => self.notify(notification, now_ms),
            Message::Request { id, request } => match request {
                ServerRequest::Approval { kind, record } => {
                    self.request_approval(id, kind, record, now_ms)
                }
                ServerRequest::Unknown => Applied::Ignored,
            },
            Message::Response { .. } => Applied::Ignored,
        }
    }

    /// Records the user's answer to a pending approval and returns the
    /// JSON-RPC response text for it, without a line feed. Nothing is sent
    /// here. `None` when the request is not pending or does not offer
    /// `decision`.
    pub fn answer_approval(
        &mut self,
        request_id: &RequestId,
        decision: ApprovalDecision,
        now_ms: u64,
    ) -> Option<String> {
        let approval = self
            .approvals
            .iter_mut()
            .find(|approval| &approval.request_id == request_id)?;
        if approval.state != ApprovalState::Pending {
            return None;
        }
        let offered = match decision {
            ApprovalDecision::ApproveOnce => approval.record.offers_approve,
            ApprovalDecision::Decline => approval.record.offers_decline,
        };
        if !offered {
            return None;
        }
        approval.state = ApprovalState::Answered {
            decision,
            at_ms: now_ms,
        };
        Some(approval_response(request_id, approval.kind, decision))
    }

    /// Whether a message of `thread_id` belongs to this trail; the first
    /// thread seen becomes the trail's.
    fn own_thread(&mut self, thread_id: &str) -> bool {
        match &self.thread_id {
            Some(own) => own == thread_id,
            None => {
                self.thread_id = Some(String::from(thread_id));
                true
            }
        }
    }

    /// Whether a message of `turn_id` belongs to the current turn; with no
    /// turn yet, it becomes the current one.
    fn own_turn(&mut self, turn_id: &str) -> bool {
        match &self.turn {
            Some(turn) => turn.id == turn_id,
            None => {
                self.turn = Some(Turn {
                    id: String::from(turn_id),
                    ordinal: None,
                    status: TurnStatus::InProgress,
                    received_start_ms: None,
                    received_end_ms: None,
                    record_duration_ms: None,
                    error: None,
                });
                true
            }
        }
    }

    fn notify(&mut self, notification: Notification, now_ms: u64) -> Applied {
        match notification {
            Notification::TurnStarted { thread_id, turn } => {
                if !self.own_thread(&thread_id) {
                    return Applied::Ignored;
                }
                self.start_turn(turn, now_ms);
            }
            Notification::TurnCompleted { thread_id, turn } => {
                if !self.own_thread(&thread_id) || !self.own_turn(&turn.id) {
                    return Applied::Ignored;
                }
                if let Some(current) = self.turn.as_mut() {
                    current.status = turn.status;
                    current.received_end_ms = Some(now_ms);
                    current.record_duration_ms = turn.duration_ms;
                    current.error = turn.error;
                }
            }
            Notification::PlanUpdated {
                thread_id,
                turn_id,
                explanation,
                steps,
                steps_cut,
            } => {
                if !self.own_thread(&thread_id) || !self.own_turn(&turn_id) {
                    return Applied::Ignored;
                }
                self.update_plan(steps, now_ms);
                self.plan_cut = steps_cut;
                self.explanation = explanation;
            }
            Notification::ItemStarted {
                thread_id,
                turn_id,
                item,
                at_unix_ms,
            } => {
                if !self.own_thread(&thread_id) || !self.own_turn(&turn_id) {
                    return Applied::Ignored;
                }
                self.item_seen(item, now_ms, at_unix_ms, false);
            }
            Notification::ItemCompleted {
                thread_id,
                turn_id,
                item,
                at_unix_ms,
            } => {
                if !self.own_thread(&thread_id) || !self.own_turn(&turn_id) {
                    return Applied::Ignored;
                }
                self.item_seen(item, now_ms, at_unix_ms, true);
            }
            Notification::CommandOutputDelta {
                thread_id,
                turn_id,
                item_id,
                line_feeds,
            } => {
                if !self.own_thread(&thread_id) || !self.own_turn(&turn_id) {
                    return Applied::Ignored;
                }
                let Some(item) = self.items.iter_mut().find(|item| item.id == item_id) else {
                    return Applied::Ignored;
                };
                item.output_lines = item.output_lines.saturating_add(line_feeds);
            }
            Notification::ServerRequestResolved {
                thread_id,
                request_id,
            } => {
                if !self.own_thread(&thread_id) {
                    return Applied::Ignored;
                }
                let Some(approval) = self
                    .approvals
                    .iter_mut()
                    .find(|approval| approval.request_id == request_id)
                else {
                    return Applied::Ignored;
                };
                let answered = match approval.state {
                    ApprovalState::Pending => None,
                    ApprovalState::Answered { decision, .. } => Some(decision),
                    ApprovalState::Resolved { .. } => return Applied::Ignored,
                };
                approval.state = ApprovalState::Resolved {
                    answered,
                    at_ms: now_ms,
                };
            }
            Notification::Unknown => return Applied::Ignored,
        }
        Applied::Updated
    }

    fn start_turn(&mut self, turn: TurnRecord, now_ms: u64) {
        if let Some(current) = self.turn.as_mut()
            && current.id == turn.id
        {
            current.status = turn.status;
            if current.received_start_ms.is_none() {
                current.received_start_ms = Some(now_ms);
            }
            return;
        }
        self.turns_seen = self.turns_seen.saturating_add(1);
        self.turn = Some(Turn {
            id: turn.id,
            ordinal: Some(self.turns_seen),
            status: turn.status,
            received_start_ms: Some(now_ms),
            received_end_ms: None,
            record_duration_ms: None,
            error: None,
        });
        self.plan.clear();
        self.plan_cut = 0;
        self.explanation = None;
        self.items.clear();
        self.items_dropped = 0;
        self.agent_message = None;
        // A request still waiting for an answer stays in view; its plan step
        // belonged to the turn that ended.
        self.approvals
            .retain(|approval| approval.state == ApprovalState::Pending);
        for approval in &mut self.approvals {
            approval.step = None;
        }
    }

    /// Replaces the plan; a step at the same place with the same text keeps
    /// the times it was seen starting and finishing.
    fn update_plan(&mut self, steps: Vec<PlanStepRecord>, now_ms: u64) {
        let previous = core::mem::take(&mut self.plan);
        for (index, record) in steps.into_iter().enumerate() {
            let (mut started_ms, mut finished_ms) = previous
                .get(index)
                .filter(|step| step.text == record.text)
                .map_or((None, None), |step| (step.started_ms, step.finished_ms));
            match record.status {
                StepStatus::InProgress => {
                    started_ms.get_or_insert(now_ms);
                    finished_ms = None;
                }
                StepStatus::Completed => {
                    finished_ms.get_or_insert(now_ms);
                }
                StepStatus::Pending => {
                    started_ms = None;
                    finished_ms = None;
                }
                StepStatus::Unknown => {}
            }
            self.plan.push(PlanStep {
                text: record.text,
                status: record.status,
                started_ms,
                finished_ms,
            });
        }
        // Events stay with the step they were seen under, by its text; a
        // step the new plan no longer has leaves its events to the turn.
        let plan = &self.plan;
        let follow = |step: Option<usize>| {
            let text = &previous.get(step?)?.text;
            if plan.get(step?).is_some_and(|now| &now.text == text) {
                return step;
            }
            plan.iter().position(|now| &now.text == text)
        };
        for item in &mut self.items {
            item.step = follow(item.step);
        }
        for approval in &mut self.approvals {
            approval.step = follow(approval.step);
        }
    }

    fn item_seen(
        &mut self,
        record: ItemRecord,
        now_ms: u64,
        at_unix_ms: Option<i64>,
        completed: bool,
    ) {
        let status = record.status.unwrap_or(if completed {
            ItemStatus::Completed
        } else {
            ItemStatus::InProgress
        });
        if completed && let ItemDetail::AgentMessage { text } = &record.detail {
            self.agent_message = Some(cap_chars(text.clone(), MAX_MESSAGE_CHARS));
        }
        let current_step = self.current_step();
        if let Some(item) = self.items.iter_mut().find(|item| item.id == record.id) {
            item.status = status;
            item.detail = record.detail;
            if completed {
                item.received_end_ms = Some(now_ms);
                item.record_completed_unix_ms = at_unix_ms;
            } else if item.record_started_unix_ms.is_none() {
                item.record_started_unix_ms = at_unix_ms;
            }
            return;
        }
        if self.items.len() >= MAX_ITEMS {
            self.items_dropped = self.items_dropped.saturating_add(1);
            return;
        }
        self.items.push(Item {
            id: record.id,
            step: current_step,
            status,
            detail: record.detail,
            received_start_ms: (!completed).then_some(now_ms),
            received_end_ms: completed.then_some(now_ms),
            record_started_unix_ms: if completed { None } else { at_unix_ms },
            record_completed_unix_ms: if completed { at_unix_ms } else { None },
            output_lines: 0,
        });
    }

    fn request_approval(
        &mut self,
        request_id: RequestId,
        kind: ApprovalKind,
        record: ApprovalRecord,
        now_ms: u64,
    ) -> Applied {
        if let Some(thread_id) = record.thread_id.as_deref()
            && !self.own_thread(thread_id)
        {
            return Applied::Ignored;
        }
        if self
            .approvals
            .iter()
            .any(|approval| approval.request_id == request_id)
        {
            return Applied::Ignored;
        }
        if self.approvals.len() >= MAX_APPROVALS {
            // Make room by forgetting the oldest settled request; requests
            // still waiting are never forgotten for a newer one.
            match self
                .approvals
                .iter()
                .position(|approval| approval.state != ApprovalState::Pending)
            {
                Some(settled) => {
                    self.approvals.remove(settled);
                }
                None => {
                    self.approvals_dropped = self.approvals_dropped.saturating_add(1);
                    return Applied::Ignored;
                }
            }
        }
        let same_turn = match (record.turn_id.as_deref(), &self.turn) {
            (Some(turn_id), Some(turn)) => turn.id == turn_id,
            (None, Some(_)) => true,
            _ => false,
        };
        let step = if !same_turn {
            None
        } else if let Some(item) = record.item_id.as_deref().and_then(|id| self.item(id)) {
            item.step
        } else {
            self.current_step()
        };
        self.approvals.push(Approval {
            request_id,
            kind,
            record,
            step,
            received_ms: now_ms,
            state: ApprovalState::Pending,
        });
        Applied::Updated
    }
}

/// The JSON-RPC response text answering approval request `request_id` of
/// `kind`, without a line feed. Requests of app-server v2 take `accept` or
/// `decline`; the older `execCommandApproval` and `applyPatchApproval` take
/// `approved` or `denied`.
pub fn approval_response(
    request_id: &RequestId,
    kind: ApprovalKind,
    decision: ApprovalDecision,
) -> String {
    let decision = match (kind, decision) {
        (ApprovalKind::Command | ApprovalKind::FileChange, ApprovalDecision::ApproveOnce) => {
            "accept"
        }
        (ApprovalKind::Command | ApprovalKind::FileChange, ApprovalDecision::Decline) => "decline",
        (ApprovalKind::LegacyExec | ApprovalKind::LegacyPatch, ApprovalDecision::ApproveOnce) => {
            "approved"
        }
        (ApprovalKind::LegacyExec | ApprovalKind::LegacyPatch, ApprovalDecision::Decline) => {
            "denied"
        }
    };
    let mut text = String::from("{\"id\":");
    match request_id {
        RequestId::Integer(id) => push_integer(&mut text, *id),
        RequestId::Text(id) => push_json_string(&mut text, id),
    }
    text.push_str(",\"result\":{\"decision\":\"");
    text.push_str(decision);
    text.push_str("\"}}");
    text
}

/// The JSON-RPC error response text refusing server request `request_id`
/// that this client does not answer otherwise, without a line feed: the
/// app-server is told at once instead of waiting for an answer that never
/// comes.
pub fn refusal_response(request_id: &RequestId) -> String {
    let mut text = String::from("{\"id\":");
    match request_id {
        RequestId::Integer(id) => push_integer(&mut text, *id),
        RequestId::Text(id) => push_json_string(&mut text, id),
    }
    text.push_str(",\"error\":{\"code\":-32601,\"message\":\"not answered by this client\"}}");
    text
}

fn push_integer(text: &mut String, value: i64) {
    if value < 0 {
        text.push('-');
    }
    let mut magnitude = value.unsigned_abs();
    let mut digits = [0u8; 20];
    let mut len = 0;
    loop {
        digits[len] = b'0' + (magnitude % 10) as u8;
        len += 1;
        magnitude /= 10;
        if magnitude == 0 {
            break;
        }
    }
    for digit in digits[..len].iter().rev() {
        text.push(char::from(*digit));
    }
}

fn push_json_string(text: &mut String, value: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    text.push('"');
    for ch in value.chars() {
        match ch {
            '"' => text.push_str("\\\""),
            '\\' => text.push_str("\\\\"),
            '\n' => text.push_str("\\n"),
            '\r' => text.push_str("\\r"),
            '\t' => text.push_str("\\t"),
            '\u{0}'..='\u{1f}' => {
                let code = ch as u32;
                text.push_str("\\u00");
                text.push(char::from(HEX[(code >> 4) as usize]));
                text.push(char::from(HEX[(code & 0xf) as usize]));
            }
            _ => text.push(ch),
        }
    }
    text.push('"');
}
