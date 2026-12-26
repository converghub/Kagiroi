//! The Codex trail: what the official Codex CLI's `codex app-server`
//! reported during a turn (its plan steps, the commands it ran, the files it
//! changed and the approvals it asked for) as rows a terminal block can draw.
//!
//! Every row comes from a JSON-RPC message the app-server sent, or from the
//! user's own answer to one of its approval requests; nothing is inferred or
//! made up, and the footer says so. The code is pure: lines and the caller's
//! clock go in, records and rows come out. It sends nothing; an answer to an
//! approval is returned as text for the caller to write.
//!
//! - [`parse`]: one line into a message, bounded in length and nesting.
//! - [`model`]: the current turn, its plan, items and approvals.
//! - [`rows`]: header, plan steps, nested events and footer to draw.

pub mod model;
pub mod parse;
pub mod rows;

#[allow(unused_imports)]
pub use model::{
    Applied, Approval, ApprovalDecision, ApprovalState, CodexTrail, Item, PlanStep, Turn,
    approval_response, refusal_response,
};
#[allow(unused_imports)]
pub use parse::{ApprovalKind, Message, ParseError, RequestId, parse_line};
#[allow(unused_imports)]
pub use rows::{
    EventKind, EventMark, EventRow, FOOTER, HeaderRow, StepMark, StepRow, TrailRow, TurnMark,
    duration_text, rows,
};
