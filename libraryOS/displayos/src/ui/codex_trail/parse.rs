//! One line from `codex app-server` (JSON-RPC over stdio, one message per
//! line) read into the few records the trail shows.
//!
//! Shapes follow the app-server v2 schema of Codex 0.137.0: notifications
//! `turn/started`, `turn/completed`, `turn/plan/updated`, `item/started`,
//! `item/completed`, `item/commandExecution/outputDelta` and
//! `serverRequest/resolved`; server requests
//! `item/commandExecution/requestApproval`, `item/fileChange/requestApproval`
//! and the older `execCommandApproval` / `applyPatchApproval`. Every other
//! method is reported as unknown and changes nothing.
//!
//! A line is refused before it is walked when it is longer than
//! [`MAX_LINE_BYTES`] or nests deeper than [`MAX_NESTING`]; the walk itself
//! is bounded by the shared [`JsonCursor`].

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use crate::util::json_cursor::{JsonCursor, MAX_DEPTH};

/// Longest line read: one JSON-RPC message.
pub const MAX_LINE_BYTES: usize = 64 * 1024;
/// Deepest nesting of objects and arrays a line may have.
pub const MAX_NESTING: usize = MAX_DEPTH as usize;
/// Most keys one object of a record may have.
const MAX_OBJECT_FIELDS: usize = 64;
/// Most plan steps, file changes, command actions or approval paths kept
/// from one record; the rest are counted, not stored.
pub const MAX_LIST: usize = 64;
/// Longest text kept from one field, in characters.
pub const MAX_TEXT_CHARS: usize = 512;
/// Longest agent message kept, in characters.
pub const MAX_MESSAGE_CHARS: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseError {
    /// The line had only white space.
    Empty,
    /// The line was longer than [`MAX_LINE_BYTES`].
    TooLong,
    /// The line nested deeper than [`MAX_NESTING`].
    TooDeep,
    /// Not JSON, or a known method whose fields did not have the schema's
    /// shape.
    Malformed,
    /// A JSON object that is neither a request, a notification nor a
    /// response.
    NotRpc,
}

/// A JSON-RPC request id: a string or a whole number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestId {
    Integer(i64),
    Text(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    /// `method` without `id`.
    Notification(Notification),
    /// `method` with `id`: the server asks the client something.
    Request {
        id: RequestId,
        request: ServerRequest,
    },
    /// `id` with `result` or `error`: the answer to a request of the client.
    Response { id: RequestId, is_error: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notification {
    TurnStarted {
        thread_id: String,
        turn: TurnRecord,
    },
    TurnCompleted {
        thread_id: String,
        turn: TurnRecord,
    },
    PlanUpdated {
        thread_id: String,
        turn_id: String,
        explanation: Option<String>,
        steps: Vec<PlanStepRecord>,
        /// Steps past [`MAX_LIST`] that were not kept.
        steps_cut: usize,
    },
    ItemStarted {
        thread_id: String,
        turn_id: String,
        item: ItemRecord,
        /// `startedAtMs`: Unix time of the record, milliseconds.
        at_unix_ms: Option<i64>,
    },
    ItemCompleted {
        thread_id: String,
        turn_id: String,
        item: ItemRecord,
        /// `completedAtMs`: Unix time of the record, milliseconds.
        at_unix_ms: Option<i64>,
    },
    CommandOutputDelta {
        thread_id: String,
        turn_id: String,
        item_id: String,
        /// Line feeds in this piece of output.
        line_feeds: u32,
    },
    ServerRequestResolved {
        thread_id: String,
        request_id: RequestId,
    },
    /// A method the trail does not read.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnStatus {
    InProgress,
    Completed,
    Interrupted,
    Failed,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnRecord {
    pub id: String,
    pub status: TurnStatus,
    /// `durationMs`, when the record has it.
    pub duration_ms: Option<i64>,
    /// `error.message` of a failed turn.
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepStatus {
    Pending,
    InProgress,
    Completed,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanStepRecord {
    pub text: String,
    pub status: StepStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemStatus {
    InProgress,
    Completed,
    Failed,
    Declined,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemRecord {
    pub id: String,
    /// `status`, for the item types that have one.
    pub status: Option<ItemStatus>,
    pub detail: ItemDetail,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemDetail {
    /// `commandExecution`.
    Command {
        command: String,
        actions: Vec<CommandAction>,
        exit_code: Option<i32>,
        duration_ms: Option<i64>,
    },
    /// `fileChange`.
    FileChange {
        changes: Vec<FileChangeRecord>,
        changes_cut: usize,
    },
    /// `agentMessage`.
    AgentMessage { text: String },
    /// `webSearch`.
    WebSearch { query: String },
    /// Any other item type, by its `type`.
    Other { item_type: String },
}

/// `commandActions[]`: the app-server's own reading of what a command does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandAction {
    Read {
        name: Option<String>,
        path: Option<String>,
    },
    ListFiles {
        path: Option<String>,
    },
    Search {
        query: Option<String>,
        path: Option<String>,
    },
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChangeRecord {
    pub path: String,
    pub change: ChangeKind,
}

/// `kind` of one file change. The schema gives no line counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Add,
    Delete,
    Update,
    /// An update with `move_path`.
    Move {
        to: String,
    },
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalKind {
    /// `item/commandExecution/requestApproval`.
    Command,
    /// `item/fileChange/requestApproval`.
    FileChange,
    /// `execCommandApproval`.
    LegacyExec,
    /// `applyPatchApproval`.
    LegacyPatch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalRecord {
    pub thread_id: Option<String>,
    pub turn_id: Option<String>,
    /// The item the approval is for (v2 requests).
    pub item_id: Option<String>,
    pub command: Option<String>,
    /// Paths the request names itself (`applyPatchApproval`).
    pub paths: Vec<String>,
    /// `grantRoot` of a file change request.
    pub grant_root: Option<String>,
    pub reason: Option<String>,
    /// Whether approving once and declining may be answered; a command
    /// request with `availableDecisions` lists the ones it accepts.
    pub offers_approve: bool,
    pub offers_decline: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerRequest {
    Approval {
        kind: ApprovalKind,
        record: ApprovalRecord,
    },
    /// A request the trail does not read.
    Unknown,
}

type Parsed<T> = Result<T, ParseError>;

/// Reads one line. Leading and trailing white space is ignored.
pub fn parse_line(line: &[u8]) -> Parsed<Message> {
    if line.len() > MAX_LINE_BYTES {
        return Err(ParseError::TooLong);
    }
    let line = trim(line);
    if line.is_empty() {
        return Err(ParseError::Empty);
    }
    if nesting(line) > MAX_NESTING {
        return Err(ParseError::TooDeep);
    }
    let top = Fields::read(line, 0)?;
    let method = top.text("method")?;
    let id = match top.raw("id")? {
        Some(raw) if raw != b"null" => Some(request_id(raw)?),
        _ => None,
    };
    let params = top.raw("params")?;
    match (method, id) {
        (Some(method), None) => notification(method.as_str(), params).map(Message::Notification),
        (Some(method), Some(id)) => Ok(Message::Request {
            id,
            request: server_request(method.as_str(), params)?,
        }),
        (None, Some(id)) => {
            let result = top.raw("result")?.is_some();
            let error = top.raw("error")?.is_some();
            if result == error {
                return Err(ParseError::NotRpc);
            }
            Ok(Message::Response {
                id,
                is_error: error,
            })
        }
        (None, None) => Err(ParseError::NotRpc),
    }
}

fn trim(mut line: &[u8]) -> &[u8] {
    while let [first, rest @ ..] = line
        && first.is_ascii_whitespace()
    {
        line = rest;
    }
    while let [rest @ .., last] = line
        && last.is_ascii_whitespace()
    {
        line = rest;
    }
    line
}

/// Deepest nesting of `{` and `[` outside strings, found without recursion.
fn nesting(bytes: &[u8]) -> usize {
    let (mut depth, mut deepest) = (0usize, 0usize);
    let (mut in_string, mut escaped) = (false, false);
    for &byte in bytes {
        if in_string {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}

/// The keys of one object, each with the bytes of its value.
struct Fields<'a> {
    fields: Vec<(String, &'a [u8])>,
    depth: u8,
}

impl<'a> Fields<'a> {
    /// `bytes` must be exactly one object at nesting `depth`.
    fn read(bytes: &'a [u8], depth: u8) -> Parsed<Self> {
        let mut fields = Vec::new();
        walk_object(bytes, depth, |key, value| {
            if fields.len() == MAX_OBJECT_FIELDS {
                return Err(ParseError::Malformed);
            }
            fields.push((key, value));
            Ok(())
        })?;
        Ok(Self { fields, depth })
    }

    /// The value of `key`; a key given twice is malformed.
    fn raw(&self, key: &str) -> Parsed<Option<&'a [u8]>> {
        let mut found = None;
        for (name, value) in &self.fields {
            if name == key {
                if found.is_some() {
                    return Err(ParseError::Malformed);
                }
                found = Some(*value);
            }
        }
        Ok(found)
    }

    /// A value that may be absent or `null`.
    fn present(&self, key: &str) -> Parsed<Option<&'a [u8]>> {
        Ok(self.raw(key)?.filter(|raw| *raw != b"null"))
    }

    fn text(&self, key: &str) -> Parsed<Option<String>> {
        self.present(key)?.map(string).transpose()
    }

    fn required_text(&self, key: &str) -> Parsed<String> {
        self.text(key)?.ok_or(ParseError::Malformed)
    }

    fn number(&self, key: &str) -> Parsed<Option<i64>> {
        self.present(key)?.map(integer).transpose()
    }

    fn object(&self, key: &str) -> Parsed<Option<Fields<'a>>> {
        self.present(key)?
            .map(|raw| Fields::read(raw, self.depth.saturating_add(1)))
            .transpose()
    }

    fn required_object(&self, key: &str) -> Parsed<Fields<'a>> {
        self.object(key)?.ok_or(ParseError::Malformed)
    }

    /// Up to `keep` elements of an array, and how many there were.
    fn array(&self, key: &str, keep: usize) -> Parsed<Option<(Vec<&'a [u8]>, usize)>> {
        self.present(key)?
            .map(|raw| elements(raw, self.depth.saturating_add(1), keep))
            .transpose()
    }
}

/// Calls `visit` with each key of the one object in `bytes` and the bytes
/// of its value.
fn walk_object<'a>(
    bytes: &'a [u8],
    depth: u8,
    mut visit: impl FnMut(String, &'a [u8]) -> Parsed<()>,
) -> Parsed<()> {
    let mut cursor = JsonCursor::new(bytes);
    if !cursor.consume(b'{') {
        return Err(ParseError::Malformed);
    }
    cursor.skip_ws();
    if cursor.peek() == Some(b'}') {
        cursor.advance();
    } else {
        loop {
            let key = cursor.parse_string().ok_or(ParseError::Malformed)?;
            if !cursor.consume(b':') {
                return Err(ParseError::Malformed);
            }
            cursor.skip_ws();
            let start = cursor.offset();
            if !cursor.skip_value(depth.saturating_add(1)) {
                return Err(ParseError::Malformed);
            }
            visit(key, &bytes[start..cursor.offset()])?;
            cursor.skip_ws();
            match cursor.peek() {
                Some(b',') => cursor.advance(),
                Some(b'}') => {
                    cursor.advance();
                    break;
                }
                _ => return Err(ParseError::Malformed),
            }
        }
    }
    cursor.skip_ws();
    if cursor.at_end() {
        Ok(())
    } else {
        Err(ParseError::Malformed)
    }
}

fn string(raw: &[u8]) -> Parsed<String> {
    let mut cursor = JsonCursor::new(raw);
    let text = cursor.parse_string().ok_or(ParseError::Malformed)?;
    cursor.skip_ws();
    if cursor.at_end() {
        Ok(text)
    } else {
        Err(ParseError::Malformed)
    }
}

fn integer(raw: &[u8]) -> Parsed<i64> {
    let mut cursor = JsonCursor::new(raw);
    let value = cursor.parse_i64().ok_or(ParseError::Malformed)?;
    cursor.skip_ws();
    if cursor.at_end() {
        Ok(value)
    } else {
        Err(ParseError::Malformed)
    }
}

fn request_id(raw: &[u8]) -> Parsed<RequestId> {
    if raw.first() == Some(&b'"') {
        string(raw).map(RequestId::Text)
    } else {
        integer(raw).map(RequestId::Integer)
    }
}

fn elements(raw: &[u8], depth: u8, keep: usize) -> Parsed<(Vec<&[u8]>, usize)> {
    let mut cursor = JsonCursor::new(raw);
    if !cursor.consume(b'[') {
        return Err(ParseError::Malformed);
    }
    let (mut kept, mut count) = (Vec::new(), 0usize);
    cursor.skip_ws();
    if cursor.peek() == Some(b']') {
        cursor.advance();
    } else {
        loop {
            cursor.skip_ws();
            let start = cursor.offset();
            if !cursor.skip_value(depth.saturating_add(1)) {
                return Err(ParseError::Malformed);
            }
            if kept.len() < keep {
                kept.push(&raw[start..cursor.offset()]);
            }
            count += 1;
            cursor.skip_ws();
            match cursor.peek() {
                Some(b',') => cursor.advance(),
                Some(b']') => {
                    cursor.advance();
                    break;
                }
                _ => return Err(ParseError::Malformed),
            }
        }
    }
    cursor.skip_ws();
    if !cursor.at_end() {
        return Err(ParseError::Malformed);
    }
    Ok((kept, count))
}

/// At most `max` characters of `text`; a cut text ends in `…`.
pub fn cap_chars(text: String, max: usize) -> String {
    match text.char_indices().nth(max) {
        None => text,
        Some(_) => {
            let keep = max.saturating_sub(1);
            let end = text
                .char_indices()
                .nth(keep)
                .map_or(text.len(), |(at, _)| at);
            let mut cut = String::from(&text[..end]);
            cut.push('…');
            cut
        }
    }
}

fn capped(text: Option<String>) -> Option<String> {
    text.map(|text| cap_chars(text, MAX_TEXT_CHARS))
}

fn notification(method: &str, params: Option<&[u8]>) -> Parsed<Notification> {
    let reads = matches!(
        method,
        "turn/started"
            | "turn/completed"
            | "turn/plan/updated"
            | "item/started"
            | "item/completed"
            | "item/commandExecution/outputDelta"
            | "serverRequest/resolved"
    );
    if !reads {
        return Ok(Notification::Unknown);
    }
    let params = Fields::read(params.ok_or(ParseError::Malformed)?, 1)?;
    let thread_id = params.required_text("threadId")?;
    Ok(match method {
        "turn/started" => Notification::TurnStarted {
            thread_id,
            turn: turn(&params.required_object("turn")?)?,
        },
        "turn/completed" => Notification::TurnCompleted {
            thread_id,
            turn: turn(&params.required_object("turn")?)?,
        },
        "turn/plan/updated" => {
            let (raw_steps, count) = params
                .array("plan", MAX_LIST)?
                .ok_or(ParseError::Malformed)?;
            let mut steps = Vec::with_capacity(raw_steps.len());
            for raw in raw_steps {
                let step = Fields::read(raw, params.depth.saturating_add(2))?;
                steps.push(PlanStepRecord {
                    text: cap_chars(step.required_text("step")?, MAX_TEXT_CHARS),
                    status: match step.required_text("status")?.as_str() {
                        "pending" => StepStatus::Pending,
                        "inProgress" => StepStatus::InProgress,
                        "completed" => StepStatus::Completed,
                        _ => StepStatus::Unknown,
                    },
                });
            }
            Notification::PlanUpdated {
                thread_id,
                turn_id: params.required_text("turnId")?,
                explanation: capped(params.text("explanation")?),
                steps_cut: count - steps.len(),
                steps,
            }
        }
        "item/started" => Notification::ItemStarted {
            thread_id,
            turn_id: params.required_text("turnId")?,
            item: item(&params.required_object("item")?)?,
            at_unix_ms: params.number("startedAtMs")?,
        },
        "item/completed" => Notification::ItemCompleted {
            thread_id,
            turn_id: params.required_text("turnId")?,
            item: item(&params.required_object("item")?)?,
            at_unix_ms: params.number("completedAtMs")?,
        },
        "item/commandExecution/outputDelta" => {
            let delta = params.required_text("delta")?;
            let feeds = delta.bytes().filter(|byte| *byte == b'\n').count();
            Notification::CommandOutputDelta {
                thread_id,
                turn_id: params.required_text("turnId")?,
                item_id: params.required_text("itemId")?,
                line_feeds: u32::try_from(feeds).unwrap_or(u32::MAX),
            }
        }
        _ => Notification::ServerRequestResolved {
            thread_id,
            request_id: request_id(params.raw("requestId")?.ok_or(ParseError::Malformed)?)?,
        },
    })
}

fn turn(fields: &Fields<'_>) -> Parsed<TurnRecord> {
    let error = match fields.object("error")? {
        Some(error) => capped(error.text("message")?),
        None => None,
    };
    Ok(TurnRecord {
        id: fields.required_text("id")?,
        status: match fields.required_text("status")?.as_str() {
            "inProgress" => TurnStatus::InProgress,
            "completed" => TurnStatus::Completed,
            "interrupted" => TurnStatus::Interrupted,
            "failed" => TurnStatus::Failed,
            _ => TurnStatus::Unknown,
        },
        duration_ms: fields.number("durationMs")?,
        error,
    })
}

fn item_status(fields: &Fields<'_>) -> Parsed<Option<ItemStatus>> {
    Ok(fields.text("status")?.map(|status| match status.as_str() {
        "inProgress" => ItemStatus::InProgress,
        "completed" => ItemStatus::Completed,
        "failed" => ItemStatus::Failed,
        "declined" => ItemStatus::Declined,
        _ => ItemStatus::Unknown,
    }))
}

/// A command given as one string, or as its words (the older requests).
fn command_text(fields: &Fields<'_>, key: &str) -> Parsed<Option<String>> {
    let Some(raw) = fields.present(key)? else {
        return Ok(None);
    };
    if raw.first() == Some(&b'"') {
        return string(raw).map(|text| Some(cap_chars(text, MAX_TEXT_CHARS)));
    }
    let (words, _) = elements(raw, fields.depth.saturating_add(1), MAX_LIST)?;
    let mut joined = String::new();
    for word in words {
        if !joined.is_empty() {
            joined.push(' ');
        }
        joined.push_str(string(word)?.as_str());
    }
    Ok(Some(cap_chars(joined, MAX_TEXT_CHARS)))
}

fn item(fields: &Fields<'_>) -> Parsed<ItemRecord> {
    let item_type = fields.required_text("type")?;
    let id = fields.required_text("id")?;
    let inner = fields.depth.saturating_add(2);
    let detail = match item_type.as_str() {
        "commandExecution" => {
            let mut actions = Vec::new();
            if let Some((raw_actions, _)) = fields.array("commandActions", MAX_LIST)? {
                for raw in raw_actions {
                    actions.push(command_action(&Fields::read(raw, inner)?)?);
                }
            }
            ItemDetail::Command {
                command: command_text(fields, "command")?.unwrap_or_default(),
                actions,
                exit_code: fields
                    .number("exitCode")?
                    .map(|code| i32::try_from(code).map_err(|_| ParseError::Malformed))
                    .transpose()?,
                duration_ms: fields.number("durationMs")?,
            }
        }
        "fileChange" => {
            let (raw_changes, count) = fields
                .array("changes", MAX_LIST)?
                .ok_or(ParseError::Malformed)?;
            let mut changes = Vec::with_capacity(raw_changes.len());
            for raw in raw_changes {
                let change = Fields::read(raw, inner)?;
                let kind = change.required_object("kind")?;
                changes.push(FileChangeRecord {
                    path: cap_chars(change.required_text("path")?, MAX_TEXT_CHARS),
                    change: match kind.required_text("type")?.as_str() {
                        "add" => ChangeKind::Add,
                        "delete" => ChangeKind::Delete,
                        "update" => match capped(kind.text("move_path")?) {
                            Some(to) => ChangeKind::Move { to },
                            None => ChangeKind::Update,
                        },
                        _ => ChangeKind::Unknown,
                    },
                });
            }
            ItemDetail::FileChange {
                changes_cut: count - changes.len(),
                changes,
            }
        }
        "agentMessage" => ItemDetail::AgentMessage {
            text: cap_chars(fields.text("text")?.unwrap_or_default(), MAX_MESSAGE_CHARS),
        },
        "webSearch" => ItemDetail::WebSearch {
            query: capped(fields.text("query")?).unwrap_or_default(),
        },
        _ => ItemDetail::Other {
            item_type: cap_chars(item_type, MAX_TEXT_CHARS),
        },
    };
    Ok(ItemRecord {
        id,
        status: item_status(fields)?,
        detail,
    })
}

fn command_action(fields: &Fields<'_>) -> Parsed<CommandAction> {
    Ok(match fields.required_text("type")?.as_str() {
        "read" => CommandAction::Read {
            name: capped(fields.text("name")?),
            path: capped(fields.text("path")?),
        },
        "listFiles" => CommandAction::ListFiles {
            path: capped(fields.text("path")?),
        },
        "search" => CommandAction::Search {
            query: capped(fields.text("query")?),
            path: capped(fields.text("path")?),
        },
        _ => CommandAction::Unknown,
    })
}

fn server_request(method: &str, params: Option<&[u8]>) -> Parsed<ServerRequest> {
    let kind = match method {
        "item/commandExecution/requestApproval" => ApprovalKind::Command,
        "item/fileChange/requestApproval" => ApprovalKind::FileChange,
        "execCommandApproval" => ApprovalKind::LegacyExec,
        "applyPatchApproval" => ApprovalKind::LegacyPatch,
        _ => return Ok(ServerRequest::Unknown),
    };
    let params = Fields::read(params.ok_or(ParseError::Malformed)?, 1)?;
    let mut record = ApprovalRecord {
        thread_id: None,
        turn_id: None,
        item_id: None,
        command: None,
        paths: Vec::new(),
        grant_root: None,
        reason: capped(params.text("reason")?),
        offers_approve: true,
        offers_decline: true,
    };
    match kind {
        ApprovalKind::Command | ApprovalKind::FileChange => {
            record.thread_id = Some(params.required_text("threadId")?);
            record.turn_id = Some(params.required_text("turnId")?);
            record.item_id = Some(params.required_text("itemId")?);
        }
        ApprovalKind::LegacyExec | ApprovalKind::LegacyPatch => {
            params.required_text("callId")?;
        }
    }
    match kind {
        ApprovalKind::Command => {
            record.command = command_text(&params, "command")?;
            if let Some((offered, _)) = params.array("availableDecisions", MAX_LIST)? {
                // Unit decisions are strings; ones with a payload are objects.
                let offered: Vec<&[u8]> = offered
                    .into_iter()
                    .filter(|raw| raw.first() == Some(&b'"'))
                    .collect();
                let mut names = Vec::with_capacity(offered.len());
                for raw in offered {
                    names.push(string(raw)?);
                }
                record.offers_approve = names.iter().any(|name| name == "accept");
                record.offers_decline = names.iter().any(|name| name == "decline");
            }
        }
        ApprovalKind::FileChange => record.grant_root = capped(params.text("grantRoot")?),
        ApprovalKind::LegacyExec => record.command = command_text(&params, "command")?,
        ApprovalKind::LegacyPatch => {
            record.grant_root = capped(params.text("grantRoot")?);
            // A map keyed by path; it may name more files than one record keeps.
            if let Some(changes) = params.present("fileChanges")? {
                walk_object(changes, params.depth.saturating_add(1), |path, _| {
                    if record.paths.len() < MAX_LIST {
                        record.paths.push(cap_chars(path, MAX_TEXT_CHARS));
                    }
                    Ok(())
                })?;
            }
        }
    }
    Ok(ServerRequest::Approval { kind, record })
}
