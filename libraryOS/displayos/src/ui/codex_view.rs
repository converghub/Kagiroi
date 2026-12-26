//! A Codex turn shown in the terminal it was started from: the lines the
//! official Codex CLI's `codex app-server` writes go in one at a time, the
//! trail they make ([`crate::ui::codex_trail`]) is drawn as the last rows
//! of the command's block, and the user's answers to its approval requests
//! (`y` or `n` at an empty prompt) come out as replies to write back.
//!
//! Nothing here starts Codex or talks to it. Whatever runs the app-server
//! for a terminal calls [`begin`] when its command's block starts, gives it
//! every line the server writes with [`line`], and writes to the server what
//! [`take_replies`] returns. Until then no terminal has a view and these
//! rows are never drawn: every row comes from the app-server's own records
//! or from the user's answer, as the trail's footer says.

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use crate::runtime::launch_report::{self, Origin};
use crate::ui::codex_trail::parse::ServerRequest;
use crate::ui::codex_trail::{
    Applied, ApprovalDecision, ApprovalState, CodexTrail, EventKind, EventMark, Message, StepMark,
    TrailRow, TurnMark, parse_line, refusal_response, rows,
};
use crate::ui::terminal::{MAX_SESSIONS, Note, NoteMark};
use crate::util::sync::Mutex;

/// Latest events shown for the turn itself and for each plan step.
const EVENTS_PER_GROUP: usize = 4;
/// Rows of the agent's last message shown, and characters of each.
const MESSAGE_LINES: usize = 24;
const MESSAGE_CHARS: usize = 2_000;
/// Replies waiting to be written, at most.
const MAX_REPLIES: usize = 32;
/// While a turn runs, its rows are drawn again this often for the time.
const REDRAW_MS: u64 = 1_000;

struct View {
    origin: Origin,
    /// The head of the block the turn is shown in.
    head: u64,
    trail: CodexTrail,
    replies: Vec<String>,
    drawn_ms: u64,
}

static VIEWS: Mutex<[Option<View>; MAX_SESSIONS]> = Mutex::new([const { None }; MAX_SESSIONS]);

/// The active terminal's running block shows a Codex turn from now on.
/// False when no command runs there.
pub(crate) fn begin(now_ms: u64) -> bool {
    let Some(head) = crate::ui::terminal::surface_running_block() else {
        return false;
    };
    let origin = launch_report::origin();
    let mut views = VIEWS.lock();
    let Some(slot) = views.get_mut(usize::from(origin.session)) else {
        return false;
    };
    *slot = Some(View {
        origin,
        head,
        trail: CodexTrail::new(),
        replies: Vec::new(),
        drawn_ms: now_ms,
    });
    let view = slot.as_ref().expect("just set");
    draw(view, now_ms);
    true
}

/// One line the app-server wrote for terminal `origin`. A request this
/// client does not answer is refused at once.
pub(crate) fn line(origin: Origin, bytes: &[u8], now_ms: u64) -> Option<Applied> {
    let mut views = VIEWS.lock();
    let view = views
        .get_mut(usize::from(origin.session))?
        .as_mut()
        .filter(|view| view.origin == origin)?;
    if let Ok(Message::Request {
        id,
        request: ServerRequest::Unknown,
    }) = parse_line(bytes)
    {
        queue(view, refusal_response(&id));
        return Some(Applied::Ignored);
    }
    let applied = view.trail.apply_line(bytes, now_ms);
    if applied == Applied::Updated {
        view.drawn_ms = now_ms;
        draw(view, now_ms);
    }
    Some(applied)
}

/// What is to be written to terminal `origin`'s app-server, one JSON-RPC
/// message each, without line feeds.
pub(crate) fn take_replies(origin: Origin) -> Vec<String> {
    let mut views = VIEWS.lock();
    views
        .get_mut(usize::from(origin.session))
        .and_then(Option::as_mut)
        .filter(|view| view.origin == origin)
        .map(|view| core::mem::take(&mut view.replies))
        .unwrap_or_default()
}

/// Terminal `origin`'s app-server is gone: its rows stay as they were.
pub(crate) fn end(origin: Origin) {
    let mut views = VIEWS.lock();
    if let Some(slot) = views.get_mut(usize::from(origin.session))
        && slot.as_ref().is_some_and(|view| view.origin == origin)
    {
        *slot = None;
    }
}

/// Whether Codex waits for an answer in the active terminal.
pub(crate) fn asks() -> bool {
    let origin = launch_report::origin();
    VIEWS
        .lock()
        .get(usize::from(origin.session))
        .and_then(Option::as_ref)
        .filter(|view| view.origin == origin)
        .is_some_and(|view| oldest_waiting(&view.trail).is_some())
}

/// The user's answer to the oldest approval Codex waits for in the active
/// terminal: approve it once (`y`) or decline it (`n`). False when nothing
/// waits or the request does not offer that answer.
pub(crate) fn answer(approve: bool, now_ms: u64) -> bool {
    let origin = launch_report::origin();
    let mut views = VIEWS.lock();
    let Some(view) = views
        .get_mut(usize::from(origin.session))
        .and_then(Option::as_mut)
        .filter(|view| view.origin == origin)
    else {
        return false;
    };
    let Some(id) = oldest_waiting(&view.trail) else {
        return false;
    };
    let decision = if approve {
        ApprovalDecision::ApproveOnce
    } else {
        ApprovalDecision::Decline
    };
    let Some(reply) = view.trail.answer_approval(&id, decision, now_ms) else {
        return false;
    };
    queue(view, reply);
    view.drawn_ms = now_ms;
    draw(view, now_ms);
    true
}

/// Once per shell step: a running turn's times are drawn again once a
/// second. Views of closed terminals are given up.
pub(crate) fn tick(now_ms: u64) {
    let mut views = VIEWS.lock();
    for slot in views.iter_mut() {
        let Some(view) = slot else {
            continue;
        };
        if !crate::pty::is_open(view.origin.session, view.origin.generation) {
            *slot = None;
            continue;
        }
        let running = view
            .trail
            .turn()
            .is_some_and(|turn| turn.received_end_ms.is_none());
        if running && now_ms.saturating_sub(view.drawn_ms) >= REDRAW_MS {
            view.drawn_ms = now_ms;
            draw(view, now_ms);
        }
    }
}

fn queue(view: &mut View, reply: String) {
    if view.replies.len() < MAX_REPLIES {
        view.replies.push(reply);
    }
}

fn oldest_waiting(trail: &CodexTrail) -> Option<crate::ui::codex_trail::RequestId> {
    trail
        .approvals()
        .iter()
        .filter(|approval| approval.state == ApprovalState::Pending)
        .min_by_key(|approval| approval.received_ms)
        .map(|approval| approval.request_id.clone())
}

/// Draws the view's rows in its terminal, as the last rows of its block.
fn draw(view: &View, now_ms: u64) {
    let notes = notes(&rows(&view.trail, now_ms, EVENTS_PER_GROUP));
    let head = view.head;
    crate::ui::terminal::with_session(usize::from(view.origin.session), || {
        crate::ui::terminal::surface_set_notes(head, notes)
    });
}

fn note(mark: NoteMark, depth: u8, label: &'static str, facts: String) -> Note {
    Note {
        mark,
        depth,
        label,
        facts,
        urgent: false,
        quiet: false,
        wraps: false,
    }
}

/// The trail's rows as notes: each its text and how it is drawn.
pub(crate) fn notes(rows: &[TrailRow]) -> Vec<(String, Note)> {
    let mut out = Vec::new();
    for row in rows {
        match row {
            TrailRow::Header(header) => {
                let mark = match header.mark {
                    TurnMark::Running => NoteMark::Running,
                    TurnMark::Done => NoteMark::Done,
                    TurnMark::Interrupted => NoteMark::Declined,
                    TurnMark::Failed => NoteMark::Failed,
                    TurnMark::Unknown => NoteMark::Unknown,
                };
                let mut text = String::from(header.label);
                if let Some(turn) = header.turn {
                    text.push_str(&alloc::format!(" ターン {turn}"));
                }
                let mut facts = String::new();
                if let Some((done, all)) = header.progress {
                    facts.push_str(&alloc::format!("計画 {done}/{all}"));
                }
                if !header.facts.is_empty() {
                    if !facts.is_empty() {
                        facts.push_str(" · ");
                    }
                    facts.push_str(&header.facts);
                }
                let mut head = note(mark, 0, "", facts);
                head.urgent = header.mark == TurnMark::Failed;
                out.push((text, head));
                if let Some(detail) = &header.detail {
                    let mut said = note(NoteMark::None, 1, "エラー", String::new());
                    said.wraps = true;
                    out.push((clip(detail), said));
                }
            }
            TrailRow::Step(step) => {
                let mark = match step.mark {
                    StepMark::Done => NoteMark::Done,
                    StepMark::Current => NoteMark::Running,
                    StepMark::Pending => NoteMark::Pending,
                    StepMark::Failed => NoteMark::Failed,
                    StepMark::NeedsApproval => NoteMark::Asks,
                };
                let mut row = note(mark, 1, "", step.facts.clone());
                row.quiet = step.mark == StepMark::Pending;
                out.push((step.text.clone(), row));
            }
            TrailRow::Event(event) => {
                let depth = if event.step.is_some() { 2 } else { 1 };
                let asks = event.mark == EventMark::NeedsApproval;
                let mark = match event.mark {
                    EventMark::Running => NoteMark::Running,
                    EventMark::Done => NoteMark::Done,
                    EventMark::Failed => NoteMark::Failed,
                    EventMark::Declined => NoteMark::Declined,
                    EventMark::NeedsApproval => NoteMark::Asks,
                    EventMark::Unknown => NoteMark::Unknown,
                };
                let facts = if asks {
                    String::from("y で許可 · n で断る")
                } else {
                    event.facts.clone()
                };
                let mut row = note(mark, depth, label(event.kind), facts);
                row.urgent = asks;
                out.push((event.text.clone(), row));
                if asks && let Some(reason) = &event.detail {
                    let mut said = note(NoteMark::None, depth, "理由", String::new());
                    said.wraps = true;
                    out.push((clip(reason), said));
                }
            }
            TrailRow::More { step, text } => {
                let depth = if step.is_some() { 2 } else { 1 };
                let mut row = note(NoteMark::None, depth, "", String::new());
                row.quiet = true;
                out.push((text.clone(), row));
            }
            TrailRow::Message(message) => {
                for (i, line) in message.lines().take(MESSAGE_LINES).enumerate() {
                    // Later rows keep the first one's indent with a blank
                    // label.
                    let mut said = note(
                        NoteMark::None,
                        0,
                        if i == 0 { "Codex" } else { " " },
                        String::new(),
                    );
                    said.wraps = true;
                    out.push((clip(line), said));
                }
            }
            TrailRow::Footer(text) => {
                let mut row = note(NoteMark::None, 0, "", String::new());
                row.quiet = true;
                out.push((String::from(*text), row));
            }
        }
    }
    out
}

fn label(kind: EventKind) -> &'static str {
    kind.label()
}

fn clip(text: &str) -> String {
    text.chars().take(MESSAGE_CHARS).collect()
}
