//! HostView V1: the one-way display lane from the launcher of the desktop
//! (`xtask run --desktop --workbench`) to DisplayOS.
//!
//! What it carries is a small, complete copy of facts the Mac's work server
//! recorded about external AIs. It carries no request, no answer and no
//! authority; the digest finds damage and authenticates nobody. It is not a
//! RemoteOps transport (ADR-REMOTEOPS-V2, "HostView V1").
//!
//! A frame travels armoured: six bits become one byte `0x80..=0xBF`, between
//! `0xFE` and `0xFD`. No byte below `0x80` is ever sent, so a frame that
//! arrives while nobody holds the UART lease cannot become a keystroke.
//!
//! This module is the only codec; the launcher writes with it and DisplayOS
//! reads with it. Nothing here allocates.

use sha2::{Digest, Sha256};

const HOST_VIEW_MAGIC: [u8; 4] = *b"KDV1";
const HOST_VIEW_VERSION: u16 = 1;
const HOST_VIEW_HEADER_LEN: usize = 96;
const HOST_VIEW_SOURCE_LEN: usize = 48;
const HOST_VIEW_ROW_LEN: usize = 200;
pub const HOST_VIEW_MAX_ROWS: usize = 3;
const HOST_VIEW_MAX_PAYLOAD: usize = HOST_VIEW_SOURCE_LEN + HOST_VIEW_MAX_ROWS * HOST_VIEW_ROW_LEN;
const HOST_VIEW_MAX_FRAME: usize = HOST_VIEW_HEADER_LEN + HOST_VIEW_MAX_PAYLOAD;
/// The longest frame on the wire: every six bits one byte, and both fences.
pub const HOST_VIEW_MAX_WIRE: usize = armoured_len(HOST_VIEW_MAX_FRAME) + 2;
const HOST_VIEW_INTENT_MAX: usize = 95;
const HOST_VIEW_NAME_MAX: usize = 47;

const FENCE_START: u8 = 0xFE;
const FENCE_END: u8 = 0xFD;
const SYMBOL_BASE: u8 = 0x80;
const SYMBOL_LAST: u8 = 0xBF;
const DIGEST_AT: usize = 80;
const DIGEST_DOMAIN: &[u8] = b"kagiroi.desktop.host_view.v1\0";

const fn armoured_len(bytes: usize) -> usize {
    (bytes * 8).div_ceil(6)
}

/// Defines a closed set of codes: the number on the wire and, where the
/// host's answer names it, the word there. A number or a word that is not
/// listed is refused by the reader.
macro_rules! codes {
    ($(#[$meta:meta])* $name:ident { $($(#[$doc:meta])* $variant:ident = $code:literal $word:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[repr(u8)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $($(#[$doc])* $variant = $code),+ }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub const fn code(self) -> u8 {
                self as u8
            }

            pub const fn word(self) -> &'static str {
                match self { $(Self::$variant => $word),+ }
            }

            pub fn from_code(code: u8) -> Option<Self> {
                Self::ALL.iter().copied().find(|one| one.code() == code)
            }

            pub fn from_word(word: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|one| one.word() == word)
            }
        }
    };
}

codes! {
    HostViewKindV1 {
        Snapshot = 1 "snapshot",
        /// The last snapshot still holds.
        Beat = 2 "beat",
        /// The launcher ends the lane in order.
        Bye = 3 "bye",
    }
}

codes! {
    /// What the launcher got when it asked the work server.
    HostViewSourceV1 {
        Reachable = 1 "reachable",
        NotRunning = 2 "not_running",
        Unreadable = 3 "unreadable",
    }
}

codes! {
    HostViewGenerationV1 {
        Unknown = 0 "unknown",
        Accepting = 1 "accepting",
        Closing = 2 "closing",
        Ended = 3 "ended",
    }
}

codes! {
    HostViewEntranceV1 {
        Unknown = 0 "unknown",
        Off = 1 "off",
        MacOnly = 2 "mac_only",
        DeclaredPublic = 3 "declared_public",
        Closed = 4 "closed",
    }
}

codes! {
    /// What waits for the owner, heaviest first.
    HostViewStepV1 {
        None = 0 "none",
        StopUnconfirmed = 1 "stop_unconfirmed",
        UnknownResult = 2 "unknown_result",
        Application = 3 "application",
        Review = 4 "review",
        ReflectionHold = 5 "reflection_hold",
        WriterMissing = 6 "writer_missing",
        GenerationEnding = 7 "generation_ending",
    }
}

codes! {
    HostViewTaskStateV1 {
        Submitted = 1 "submitted",
        Admitted = 2 "admitted",
        Planning = 3 "planning",
        Ready = 4 "ready",
        Executing = 5 "executing",
        AwaitingApproval = 6 "awaiting_approval",
        Applying = 7 "applying",
        Completed = 8 "completed",
        Cancelled = 9 "cancelled",
        RolledBack = 10 "rolled_back",
        Failed = 11 "failed",
        Quarantined = 12 "quarantined",
    }
}

codes! {
    HostViewExternalStatusV1 {
        AwaitingInput = 1 "awaiting_input",
        Operating = 2 "operating",
        Verifying = 3 "verifying",
        AwaitingReview = 4 "awaiting_review",
        AwaitingHandoff = 5 "awaiting_handoff",
        Closed = 6 "closed",
    }
}

codes! {
    HostViewRecordV1 {
        Verified = 1 "verified",
        /// The record cannot be verified now: what was last verified.
        LastVerified = 2 "last_verified",
    }
}

codes! {
    HostViewRoleV1 {
        Writer = 1 "writer",
        Reader = 2 "reader",
    }
}

codes! {
    HostViewResidentV1 {
        Active = 1 "active",
        Left = 2 "left",
        Revoked = 3 "revoked",
        Expired = 4 "expired",
    }
}

codes! {
    HostViewProviderV1 {
        OpenaiDots = 1 "openai_dots",
        MetaMuse = 2 "meta_muse",
        LocalTest = 3 "local_test",
        Other = 4 "other",
    }
}

codes! {
    HostViewVerificationV1 {
        None = 0 "none",
        Running = 1 "running",
        PassedCurrent = 2 "passed_current",
        FailedCurrent = 3 "failed_current",
        PassedEarlier = 4 "passed_earlier",
        CancelledGenerationEnd = 5 "cancelled_generation_end",
        Unknown = 6 "unknown",
        EvaluatorChanged = 7 "evaluator_changed",
        Cancelled = 8 "cancelled",
    }
}

codes! {
    HostViewStopV1 {
        None = 0 "none",
        Requested = 1 "requested",
        Confirmed = 2 "confirmed",
        Unconfirmed = 3 "unconfirmed",
    }
}

codes! {
    /// The ten operations of the resident contract. The number is also the
    /// bit of a permit's operations.
    HostViewOperationV1 {
        Describe = 1 "describe",
        Observe = 2 "observe",
        Read = 3 "read",
        Write = 4 "write",
        Execute = 5 "execute",
        Validate = 6 "validate",
        Interact = 7 "interact",
        Handoff = 8 "handoff",
        Cancel = 9 "cancel",
        Leave = 10 "leave",
    }
}

codes! {
    /// An operation that is open: recorded as accepted, or as started.
    HostViewOperationStateV1 {
        Accepted = 1 "accepted",
        Started = 2 "started",
    }
}

impl HostViewOperationV1 {
    pub const fn bit(self) -> u16 {
        1 << self.code()
    }

    const ALL_BITS: u16 = 0x07FE;
}

/// True for a character a name or an intent may hold: no control characters,
/// and none that is invisible or turns the direction of the text around it.
pub const fn host_view_char_allowed(ch: char) -> bool {
    let code = ch as u32;
    !(code < 0x20
        || (code >= 0x7F && code < 0xA0)
        || code == 0xAD
        || code == 0x034F
        || code == 0x061C
        || (code >= 0x115F && code <= 0x1160)
        || (code >= 0x17B4 && code <= 0x17B5)
        || (code >= 0x180B && code <= 0x180F)
        || (code >= 0x200B && code <= 0x200F)
        || (code >= 0x2028 && code <= 0x202E)
        || (code >= 0x2060 && code <= 0x206F)
        || code == 0x3164
        || (code >= 0xFE00 && code <= 0xFE0F)
        || code == 0xFEFF
        || code == 0xFFA0
        || (code >= 0xFFF0 && code <= 0xFFFB)
        || code >= 0xE0000)
}

/// A text of at most `N` bytes of UTF-8 in which every character is allowed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct HostViewTextV1<const N: usize> {
    len: u8,
    bytes: [u8; N],
}

impl<const N: usize> HostViewTextV1<N> {
    pub const EMPTY: Self = Self {
        len: 0,
        bytes: [0; N],
    };

    /// `text` without the characters that are not allowed, cut at the last
    /// whole character that fits.
    pub fn stripped(text: &str) -> Self {
        let mut out = Self::EMPTY;
        for ch in text.chars().filter(|ch| host_view_char_allowed(*ch)) {
            let mut utf8 = [0u8; 4];
            let encoded = ch.encode_utf8(&mut utf8).as_bytes();
            let used = out.len as usize;
            if used + encoded.len() > N {
                break;
            }
            out.bytes[used..used + encoded.len()].copy_from_slice(encoded);
            out.len += encoded.len() as u8;
        }
        out
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The field as it is written: its length, then all `N` bytes.
    fn put(&self, out: &mut [u8]) {
        out[0] = self.len;
        out[1..1 + N].copy_from_slice(&self.bytes);
    }

    fn take(field: &[u8]) -> Option<Self> {
        let len = field[0] as usize;
        if len > N || field[1 + len..1 + N].iter().any(|byte| *byte != 0) {
            return None;
        }
        let text = core::str::from_utf8(&field[1..1 + len]).ok()?;
        if !text.chars().all(host_view_char_allowed) {
            return None;
        }
        let mut out = Self {
            len: len as u8,
            bytes: [0; N],
        };
        out.bytes[..len].copy_from_slice(text.as_bytes());
        Some(out)
    }
}

impl<const N: usize> core::fmt::Debug for HostViewTextV1<N> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(self.as_str(), f)
    }
}

/// One permit: one external AI on one piece of work, as the Mac recorded it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostViewRowV1 {
    pub row_ref: u8,
    /// Opaque within a server generation; joins snapshots for the same task and subject.
    pub row_key: [u8; 8],
    /// First two bytes of the random subject id, for display only.
    pub tag: u16,
    pub task_state: HostViewTaskStateV1,
    pub external_status: HostViewExternalStatusV1,
    pub record: HostViewRecordV1,
    pub pen: bool,
    pub role: HostViewRoleV1,
    pub resident: HostViewResidentV1,
    pub provider: HostViewProviderV1,
    /// How far the connection has come, 0 to 5.
    pub rung: u8,
    pub attached: bool,
    pub verification: HostViewVerificationV1,
    pub verification_revision: Option<u16>,
    pub operation: Option<(HostViewOperationV1, HostViewOperationStateV1)>,
    pub stop: HostViewStopV1,
    /// Where the work stands, 1 to 5; 0 is unknown.
    pub station: u8,
    pub waiting: HostViewStepV1,
    pub cancel_requested: bool,
    pub expired: bool,
    pub handoff_open: bool,
    pub reflection_hold: bool,
    pub presence_warning: bool,
    pub changed_files: Option<u8>,
    pub revision: u16,
    /// `HostViewOperationV1::bit` of every granted operation.
    pub operations: u16,
    pub sequence: u32,
    pub expires_unix_ms: u64,
    pub intent: HostViewTextV1<HOST_VIEW_INTENT_MAX>,
    pub name: HostViewTextV1<HOST_VIEW_NAME_MAX>,
}

impl HostViewRowV1 {
    pub const EMPTY: Self = Self {
        row_ref: 1,
        row_key: [0; 8],
        tag: 0,
        task_state: HostViewTaskStateV1::Submitted,
        external_status: HostViewExternalStatusV1::AwaitingInput,
        record: HostViewRecordV1::Verified,
        pen: false,
        role: HostViewRoleV1::Reader,
        resident: HostViewResidentV1::Active,
        provider: HostViewProviderV1::Other,
        rung: 0,
        attached: false,
        verification: HostViewVerificationV1::None,
        verification_revision: None,
        operation: None,
        stop: HostViewStopV1::None,
        station: 0,
        waiting: HostViewStepV1::None,
        cancel_requested: false,
        expired: false,
        handoff_open: false,
        reflection_hold: false,
        presence_warning: false,
        changed_files: None,
        revision: 0,
        operations: 0,
        sequence: 0,
        expires_unix_ms: 0,
        intent: HostViewTextV1::EMPTY,
        name: HostViewTextV1::EMPTY,
    };

    pub const fn may(&self, operation: HostViewOperationV1) -> bool {
        self.operations & operation.bit() != 0
    }

    fn put(&self, out: &mut [u8; HOST_VIEW_ROW_LEN]) {
        out[0] = self.row_ref;
        out[184..192].copy_from_slice(&self.row_key);
        out[1] = self.task_state.code();
        out[2] = self.external_status.code();
        out[3] = self.record.code();
        // The scope: always the Mac only.
        out[4] = 1;
        out[5] = u8::from(self.pen);
        out[6] = self.role.code();
        out[7] = self.resident.code();
        out[8] = self.provider.code();
        // A verified provider: no path sets it, so there is no word for it.
        out[9] = 0;
        out[10] = self.rung;
        out[11] = self.verification.code();
        if let Some((kind, state)) = self.operation {
            out[12] = kind.code();
            out[13] = state.code();
        }
        out[14] = self.stop.code();
        out[15] = self.station;
        out[16] = self.waiting.code();
        out[17] = [
            self.cancel_requested,
            self.expired,
            self.handoff_open,
            self.reflection_hold,
            self.presence_warning,
            self.attached,
            self.changed_files.is_some(),
            self.verification_revision.is_some(),
        ]
        .into_iter()
        .enumerate()
        .fold(0, |flags, (bit, on)| flags | (u8::from(on) << bit));
        out[18] = self.changed_files.unwrap_or(0);
        out[20..22].copy_from_slice(&self.revision.to_le_bytes());
        out[22..24].copy_from_slice(&self.verification_revision.unwrap_or(0).to_le_bytes());
        out[24..26].copy_from_slice(&self.tag.to_le_bytes());
        out[26..28].copy_from_slice(&self.operations.to_le_bytes());
        out[28..32].copy_from_slice(&self.sequence.to_le_bytes());
        out[32..40].copy_from_slice(&self.expires_unix_ms.to_le_bytes());
        self.intent.put(&mut out[40..136]);
        self.name.put(&mut out[136..184]);
    }

    fn take(row: &[u8; HOST_VIEW_ROW_LEN]) -> Option<Self> {
        let flag = |bit: u8| row[17] & (1 << bit) != 0;
        let u16_at = |at: usize| u16::from_le_bytes([row[at], row[at + 1]]);
        let bool_at = |at: usize| match row[at] {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        };
        let operation = match (row[12], row[13]) {
            (0, 0) => None,
            (kind, state) => Some((
                HostViewOperationV1::from_code(kind)?,
                HostViewOperationStateV1::from_code(state)?,
            )),
        };
        let optional = |on: bool, value: u16| match (on, value) {
            (true, value) => Some(Some(value)),
            (false, 0) => Some(None),
            (false, _) => None,
        };
        let changed_files = optional(flag(6), u16::from(row[18]))?.map(|n| n as u8);
        let verification_revision = optional(flag(7), u16_at(22))?;
        let operations = u16_at(26);
        if row[4] != 1
            || row[9] != 0
            || row[10] > 5
            || row[15] > 5
            || row[19] != 0
            || operations & !HostViewOperationV1::ALL_BITS != 0
            || row[192..].iter().any(|byte| *byte != 0)
        {
            return None;
        }
        Some(Self {
            row_ref: row[0],
            row_key: row[184..192].try_into().ok()?,
            tag: u16_at(24),
            task_state: HostViewTaskStateV1::from_code(row[1])?,
            external_status: HostViewExternalStatusV1::from_code(row[2])?,
            record: HostViewRecordV1::from_code(row[3])?,
            pen: bool_at(5)?,
            role: HostViewRoleV1::from_code(row[6])?,
            resident: HostViewResidentV1::from_code(row[7])?,
            provider: HostViewProviderV1::from_code(row[8])?,
            rung: row[10],
            attached: flag(5),
            verification: HostViewVerificationV1::from_code(row[11])?,
            verification_revision,
            operation,
            stop: HostViewStopV1::from_code(row[14])?,
            station: row[15],
            waiting: HostViewStepV1::from_code(row[16])?,
            cancel_requested: flag(0),
            expired: flag(1),
            handoff_open: flag(2),
            reflection_hold: flag(3),
            presence_warning: flag(4),
            changed_files,
            revision: u16_at(20),
            operations,
            sequence: u32::from_le_bytes(row[28..32].try_into().ok()?),
            expires_unix_ms: u64::from_le_bytes(row[32..40].try_into().ok()?),
            intent: HostViewTextV1::take(&row[40..136])?,
            name: HostViewTextV1::take(&row[136..184])?,
        })
    }
}

/// Everything a snapshot says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostViewFactsV1 {
    pub source: HostViewSourceV1,
    pub generation: HostViewGenerationV1,
    pub entrance: HostViewEntranceV1,
    pub owner_step: HostViewStepV1,
    pub owner_step_count: u8,
    pub open_tasks: u8,
    pub awaiting_review: u8,
    pub pending_applications: u8,
    pub unknown_results: u8,
    pub unreadable_records: u8,
    /// All permits there are; `rows` holds the first three.
    pub residents: u8,
    pub observed_unix_ms: u64,
    pub generation_ends_unix_ms: u64,
    pub installation_tag: [u8; 8],
    pub generation_tag: [u8; 8],
    rows: u8,
    row: [HostViewRowV1; HOST_VIEW_MAX_ROWS],
}

impl HostViewFactsV1 {
    /// What the launcher says when it has no readable answer: nothing about
    /// any permit.
    pub const fn without_answer(source: HostViewSourceV1) -> Self {
        Self {
            source,
            generation: HostViewGenerationV1::Unknown,
            entrance: HostViewEntranceV1::Unknown,
            owner_step: HostViewStepV1::None,
            owner_step_count: 0,
            open_tasks: 0,
            awaiting_review: 0,
            pending_applications: 0,
            unknown_results: 0,
            unreadable_records: 0,
            residents: 0,
            observed_unix_ms: 0,
            generation_ends_unix_ms: 0,
            installation_tag: [0; 8],
            generation_tag: [0; 8],
            rows: 0,
            row: [HostViewRowV1::EMPTY; HOST_VIEW_MAX_ROWS],
        }
    }

    pub fn rows(&self) -> &[HostViewRowV1] {
        &self.row[..self.rows as usize]
    }

    /// Adds a permit as the next row; false when all three are taken.
    pub fn push_row(&mut self, mut row: HostViewRowV1) -> bool {
        let at = self.rows as usize;
        if at >= HOST_VIEW_MAX_ROWS {
            return false;
        }
        row.row_ref = at as u8 + 1;
        self.row[at] = row;
        self.rows += 1;
        true
    }

    /// True when the two say the same about the recorded state: the time of
    /// the reading is not part of it.
    pub fn same_state(&self, other: &Self) -> bool {
        Self {
            observed_unix_ms: 0,
            ..*self
        } == Self {
            observed_unix_ms: 0,
            ..*other
        }
    }

    fn payload_len(&self) -> usize {
        HOST_VIEW_SOURCE_LEN + self.rows as usize * HOST_VIEW_ROW_LEN
    }

    fn put(&self, out: &mut [u8]) {
        out[..12].copy_from_slice(&[
            self.source.code(),
            self.generation.code(),
            self.owner_step.code(),
            self.owner_step_count,
            self.open_tasks,
            self.awaiting_review,
            self.pending_applications,
            self.unknown_results,
            self.unreadable_records,
            self.residents,
            self.rows,
            self.entrance.code(),
        ]);
        out[12..20].copy_from_slice(&self.observed_unix_ms.to_le_bytes());
        out[20..28].copy_from_slice(&self.generation_ends_unix_ms.to_le_bytes());
        out[28..36].copy_from_slice(&self.installation_tag);
        out[36..44].copy_from_slice(&self.generation_tag);
        let (rows, _) = out[HOST_VIEW_SOURCE_LEN..].as_chunks_mut::<HOST_VIEW_ROW_LEN>();
        for (row, field) in self.rows().iter().zip(rows) {
            row.put(field);
        }
    }

    fn take(payload: &[u8]) -> Option<Self> {
        if payload.len() < HOST_VIEW_SOURCE_LEN {
            return None;
        }
        let (head, body) = payload.split_at(HOST_VIEW_SOURCE_LEN);
        let rows = head[10] as usize;
        if rows > HOST_VIEW_MAX_ROWS
            || body.len() != rows * HOST_VIEW_ROW_LEN
            || head[44..].iter().any(|byte| *byte != 0)
            || (head[9] as usize) < rows
        {
            return None;
        }
        let mut facts = Self {
            source: HostViewSourceV1::from_code(head[0])?,
            generation: HostViewGenerationV1::from_code(head[1])?,
            entrance: HostViewEntranceV1::from_code(head[11])?,
            owner_step: HostViewStepV1::from_code(head[2])?,
            owner_step_count: head[3],
            open_tasks: head[4],
            awaiting_review: head[5],
            pending_applications: head[6],
            unknown_results: head[7],
            unreadable_records: head[8],
            residents: head[9],
            observed_unix_ms: u64::from_le_bytes(head[12..20].try_into().ok()?),
            generation_ends_unix_ms: u64::from_le_bytes(head[20..28].try_into().ok()?),
            installation_tag: head[28..36].try_into().ok()?,
            generation_tag: head[36..44].try_into().ok()?,
            ..Self::without_answer(HostViewSourceV1::Reachable)
        };
        let (fields, _) = body.as_chunks::<HOST_VIEW_ROW_LEN>();
        for (at, field) in fields.iter().enumerate() {
            let row = HostViewRowV1::take(field)?;
            if row.row_ref as usize != at + 1 {
                return None;
            }
            facts.row[at] = row;
            facts.rows += 1;
        }
        // Without a readable answer there is nothing to say about a permit.
        if facts.source != HostViewSourceV1::Reachable
            && facts != Self::without_answer(facts.source)
        {
            return None;
        }
        Some(facts)
    }
}

/// What every frame carries besides its payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostViewHeaderV1 {
    pub kind: HostViewKindV1,
    /// Rises with every frame of one session.
    pub seq: u64,
    /// The launcher's run, and the session of this lane in it.
    pub run_tag: [u8; 16],
    pub view_session: [u8; 16],
    /// Number of resets observed by the launcher on its private QMP connection.
    pub boot_epoch: u64,
    /// The Mac's clock when the frame was made.
    pub host_unix_ms: u64,
    /// When the launcher ends this desktop; 0 is unknown.
    pub session_ends_unix_ms: u64,
    /// The Mac's offset from UTC, only to print Mac-side times.
    pub tz_offset_min: i16,
    /// Where the Mac's page answers (`localhost:PORT`).
    pub workbench_port: u16,
}

impl HostViewHeaderV1 {
    /// The four characters that tell one run from another. They identify a
    /// run and nobody.
    pub const fn run_code(&self) -> u16 {
        u16::from_be_bytes([self.run_tag[0], self.run_tag[1]]).wrapping_add(self.boot_epoch as u16)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostViewFrameV1 {
    pub header: HostViewHeaderV1,
    /// The facts of a snapshot; `None` for a beat and for the end.
    pub facts: Option<HostViewFactsV1>,
}

/// Why a frame was not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostViewErrorV1 {
    /// A byte outside the alphabet, or a last symbol with stray bits.
    Armour,
    Length,
    /// Magic, version, kind, or a byte that has to be zero.
    Header,
    Digest,
    /// A field of the payload outside its set, or a text that is not plain.
    Payload,
}

fn digest(frame: &[u8]) -> [u8; 16] {
    let mut hash = Sha256::new();
    hash.update(DIGEST_DOMAIN);
    hash.update(&frame[..DIGEST_AT]);
    hash.update([0u8; HOST_VIEW_HEADER_LEN - DIGEST_AT]);
    hash.update(&frame[HOST_VIEW_HEADER_LEN..]);
    let full = hash.finalize();
    let mut out = [0; 16];
    out.copy_from_slice(&full[..16]);
    out
}

/// The frame as it travels. Returns the bytes written into `out`; `None` when
/// the kind and the facts do not belong together.
pub fn encode_host_view(
    header: &HostViewHeaderV1,
    facts: Option<&HostViewFactsV1>,
    out: &mut [u8; HOST_VIEW_MAX_WIRE],
) -> Option<usize> {
    if (header.kind == HostViewKindV1::Snapshot) != facts.is_some() {
        return None;
    }
    let payload_len = facts.map_or(0, HostViewFactsV1::payload_len);
    let mut frame = [0u8; HOST_VIEW_MAX_FRAME];
    let frame = &mut frame[..HOST_VIEW_HEADER_LEN + payload_len];
    frame[..4].copy_from_slice(&HOST_VIEW_MAGIC);
    frame[4..6].copy_from_slice(&HOST_VIEW_VERSION.to_le_bytes());
    frame[6] = header.kind.code();
    frame[8..10].copy_from_slice(&(payload_len as u16).to_le_bytes());
    frame[10..12].copy_from_slice(&(HOST_VIEW_HEADER_LEN as u16).to_le_bytes());
    frame[12..20].copy_from_slice(&header.seq.to_le_bytes());
    frame[20..36].copy_from_slice(&header.run_tag);
    frame[36..52].copy_from_slice(&header.view_session);
    frame[52..60].copy_from_slice(&header.host_unix_ms.to_le_bytes());
    frame[60..68].copy_from_slice(&header.session_ends_unix_ms.to_le_bytes());
    frame[68..70].copy_from_slice(&header.tz_offset_min.to_le_bytes());
    frame[70..72].copy_from_slice(&header.workbench_port.to_le_bytes());
    frame[72..80].copy_from_slice(&header.boot_epoch.to_le_bytes());
    if let Some(facts) = facts {
        facts.put(&mut frame[HOST_VIEW_HEADER_LEN..]);
    }
    let sum = digest(frame);
    frame[DIGEST_AT..HOST_VIEW_HEADER_LEN].copy_from_slice(&sum);

    out[0] = FENCE_START;
    let mut at = 1;
    let (mut bits, mut held) = (0u32, 0u32);
    for byte in frame.iter() {
        bits = (bits << 8) | u32::from(*byte);
        held += 8;
        while held >= 6 {
            held -= 6;
            out[at] = SYMBOL_BASE | ((bits >> held) & 0x3F) as u8;
            at += 1;
        }
        bits &= (1 << held) - 1;
    }
    if held > 0 {
        out[at] = SYMBOL_BASE | ((bits << (6 - held)) & 0x3F) as u8;
        at += 1;
    }
    out[at] = FENCE_END;
    Some(at + 1)
}

/// Reads one whole frame (after its armour).
fn decode_frame(frame: &[u8]) -> Result<HostViewFrameV1, HostViewErrorV1> {
    if frame.len() < HOST_VIEW_HEADER_LEN {
        return Err(HostViewErrorV1::Length);
    }
    let u16_at = |at: usize| u16::from_le_bytes([frame[at], frame[at + 1]]);
    let u64_at = |at: usize| {
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&frame[at..at + 8]);
        u64::from_le_bytes(bytes)
    };
    let array16 = |at: usize| {
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(&frame[at..at + 16]);
        bytes
    };
    let kind = HostViewKindV1::from_code(frame[6]);
    if frame[..4] != HOST_VIEW_MAGIC
        || u16_at(4) != HOST_VIEW_VERSION
        || frame[7] != 0
        || u16_at(10) as usize != HOST_VIEW_HEADER_LEN
    {
        return Err(HostViewErrorV1::Header);
    }
    let kind = kind.ok_or(HostViewErrorV1::Header)?;
    let payload = &frame[HOST_VIEW_HEADER_LEN..];
    if u16_at(8) as usize != payload.len() {
        return Err(HostViewErrorV1::Length);
    }
    if frame[DIGEST_AT..HOST_VIEW_HEADER_LEN] != digest(frame) {
        return Err(HostViewErrorV1::Digest);
    }
    let facts = match kind {
        HostViewKindV1::Snapshot => {
            Some(HostViewFactsV1::take(payload).ok_or(HostViewErrorV1::Payload)?)
        }
        HostViewKindV1::Beat | HostViewKindV1::Bye if payload.is_empty() => None,
        HostViewKindV1::Beat | HostViewKindV1::Bye => return Err(HostViewErrorV1::Length),
    };
    Ok(HostViewFrameV1 {
        header: HostViewHeaderV1 {
            kind,
            seq: u64_at(12),
            run_tag: array16(20),
            view_session: array16(36),
            boot_epoch: u64_at(72),
            host_unix_ms: u64_at(52),
            session_ends_unix_ms: u64_at(60),
            tz_offset_min: u16_at(68) as i16,
            workbench_port: u16_at(70),
        },
        facts,
    })
}

/// Takes the bytes of the lane one by one. Whatever comes, it holds at most
/// one frame and never more.
pub struct HostViewDecoderV1 {
    frame: [u8; HOST_VIEW_MAX_FRAME],
    len: usize,
    bits: u32,
    held: u32,
    open: bool,
}

impl Default for HostViewDecoderV1 {
    fn default() -> Self {
        Self::new()
    }
}

impl HostViewDecoderV1 {
    pub const fn new() -> Self {
        Self {
            frame: [0; HOST_VIEW_MAX_FRAME],
            len: 0,
            bits: 0,
            held: 0,
            open: false,
        }
    }

    /// True while a frame has begun and not ended.
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Drops what came of the current frame.
    pub fn reset(&mut self) {
        self.len = 0;
        self.bits = 0;
        self.held = 0;
        self.open = false;
    }

    /// `None` while nothing is complete; a frame that ended, or why it was
    /// not taken. Bytes between frames are passed over without a word.
    pub fn push(&mut self, byte: u8) -> Option<Result<HostViewFrameV1, HostViewErrorV1>> {
        match byte {
            // A new start always wins: the frame before it was cut off.
            FENCE_START => {
                self.reset();
                self.open = true;
                None
            }
            _ if !self.open => None,
            FENCE_END => {
                let clean = self.bits == 0 && self.held < 6;
                let decoded = if clean {
                    decode_frame(&self.frame[..self.len])
                } else {
                    Err(HostViewErrorV1::Armour)
                };
                self.reset();
                Some(decoded)
            }
            SYMBOL_BASE..=SYMBOL_LAST => {
                self.bits = (self.bits << 6) | u32::from(byte & 0x3F);
                self.held += 6;
                if self.held >= 8 {
                    self.held -= 8;
                    if self.len >= HOST_VIEW_MAX_FRAME {
                        self.reset();
                        return Some(Err(HostViewErrorV1::Length));
                    }
                    self.frame[self.len] = (self.bits >> self.held) as u8;
                    self.len += 1;
                    self.bits &= (1 << self.held) - 1;
                }
                None
            }
            _ => {
                self.reset();
                Some(Err(HostViewErrorV1::Armour))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn header(kind: HostViewKindV1, seq: u64) -> HostViewHeaderV1 {
        HostViewHeaderV1 {
            kind,
            seq,
            run_tag: [0x4F, 0x2A, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
            view_session: [7; 16],
            boot_epoch: 0,
            host_unix_ms: 1_796_072_400_123,
            session_ends_unix_ms: 1_796_080_000_000,
            tz_offset_min: 540,
            workbench_port: 12_081,
        }
    }

    fn row() -> HostViewRowV1 {
        HostViewRowV1 {
            tag: 0x7F2A,
            task_state: HostViewTaskStateV1::Ready,
            external_status: HostViewExternalStatusV1::Operating,
            pen: true,
            role: HostViewRoleV1::Writer,
            provider: HostViewProviderV1::OpenaiDots,
            rung: 5,
            verification: HostViewVerificationV1::PassedEarlier,
            verification_revision: Some(3),
            operation: Some((
                HostViewOperationV1::Validate,
                HostViewOperationStateV1::Started,
            )),
            station: 3,
            changed_files: Some(2),
            revision: 4,
            operations: HostViewOperationV1::Read.bit() | HostViewOperationV1::Write.bit(),
            sequence: 48,
            expires_unix_ms: 1_796_374_800_000,
            intent: HostViewTextV1::stripped("起動の説明を直す"),
            name: HostViewTextV1::stripped("アシスタント"),
            ..HostViewRowV1::EMPTY
        }
    }

    fn facts(rows: usize) -> HostViewFactsV1 {
        let mut facts = HostViewFactsV1 {
            generation: HostViewGenerationV1::Accepting,
            entrance: HostViewEntranceV1::MacOnly,
            owner_step: HostViewStepV1::Review,
            owner_step_count: 1,
            open_tasks: 2,
            awaiting_review: 1,
            residents: 5,
            observed_unix_ms: 1_796_072_399_000,
            generation_ends_unix_ms: 1_796_076_000_000,
            installation_tag: [1; 8],
            generation_tag: [2; 8],
            ..HostViewFactsV1::without_answer(HostViewSourceV1::Reachable)
        };
        for _ in 0..rows {
            assert!(facts.push_row(row()));
        }
        facts
    }

    fn wire(header: &HostViewHeaderV1, facts: Option<&HostViewFactsV1>) -> Vec<u8> {
        let mut out = [0u8; HOST_VIEW_MAX_WIRE];
        let len = encode_host_view(header, facts, &mut out).expect("encoded");
        out[..len].to_vec()
    }

    fn feed(
        decoder: &mut HostViewDecoderV1,
        bytes: &[u8],
    ) -> Vec<Result<HostViewFrameV1, HostViewErrorV1>> {
        bytes
            .iter()
            .filter_map(|byte| decoder.push(*byte))
            .collect()
    }

    /// The frame bytes under the armour, changed by `change`, with a digest
    /// that is right for them: only the meaning is wrong.
    fn resealed(facts: &HostViewFactsV1, change: impl Fn(&mut [u8])) -> Vec<u8> {
        let mut frame = std::vec![0u8; HOST_VIEW_HEADER_LEN + facts.payload_len()];
        let mut decoder = HostViewDecoderV1::new();
        let bytes = wire(&header(HostViewKindV1::Snapshot, 1), Some(facts));
        for byte in &bytes[..bytes.len() - 1] {
            assert!(decoder.push(*byte).is_none());
        }
        frame.copy_from_slice(&decoder.frame[..decoder.len]);
        change(&mut frame);
        let sum = digest(&frame);
        frame[DIGEST_AT..HOST_VIEW_HEADER_LEN].copy_from_slice(&sum);
        let mut out = std::vec![FENCE_START];
        let (mut bits, mut held) = (0u32, 0u32);
        for byte in frame {
            bits = (bits << 8) | u32::from(byte);
            held += 8;
            while held >= 6 {
                held -= 6;
                out.push(SYMBOL_BASE | ((bits >> held) & 0x3F) as u8);
            }
            bits &= (1 << held) - 1;
        }
        if held > 0 {
            out.push(SYMBOL_BASE | ((bits << (6 - held)) & 0x3F) as u8);
        }
        out.push(FENCE_END);
        out
    }

    #[test]
    fn every_kind_and_row_count_comes_back_as_it_was_sent() {
        let mut decoder = HostViewDecoderV1::new();
        for rows in 0..=HOST_VIEW_MAX_ROWS {
            let (header, facts) = (header(HostViewKindV1::Snapshot, 9), facts(rows));
            let bytes = wire(&header, Some(&facts));
            assert!(bytes.len() <= HOST_VIEW_MAX_WIRE);
            assert_eq!(
                feed(&mut decoder, &bytes),
                [Ok(HostViewFrameV1 {
                    header,
                    facts: Some(facts)
                })]
            );
        }
        for kind in [HostViewKindV1::Beat, HostViewKindV1::Bye] {
            let header = header(kind, 10);
            assert_eq!(
                feed(&mut decoder, &wire(&header, None)),
                [Ok(HostViewFrameV1 {
                    header,
                    facts: None
                })]
            );
        }
        assert_eq!(header(HostViewKindV1::Beat, 1).run_code(), 0x4F2A);
        assert_eq!(HOST_VIEW_MAX_FRAME, 744);
        assert_eq!(HOST_VIEW_MAX_WIRE, 994);
    }

    #[test]
    fn the_bytes_on_the_wire_are_pinned() {
        // The launcher and the desktop are built apart. The digest is of the
        // same frame put together by another encoder, from the layout alone.
        let bytes = wire(&header(HostViewKindV1::Snapshot, 1), Some(&facts(1)));
        assert_eq!(bytes.len(), 461);
        assert_eq!(
            Sha256::digest(&bytes)[..8],
            [0x50, 0xC6, 0xB8, 0x3C, 0xA5, 0xF5, 0x8F, 0x18]
        );
    }

    #[test]
    fn a_fourth_row_has_no_place_and_kinds_do_not_mix_with_facts() {
        let mut full = facts(HOST_VIEW_MAX_ROWS);
        assert!(!full.push_row(row()));
        let mut out = [0u8; HOST_VIEW_MAX_WIRE];
        for (kind, facts) in [
            (HostViewKindV1::Snapshot, None),
            (HostViewKindV1::Beat, Some(&full)),
            (HostViewKindV1::Bye, Some(&full)),
        ] {
            assert_eq!(encode_host_view(&header(kind, 1), facts, &mut out), None);
        }
    }

    #[test]
    fn nothing_sent_can_become_a_keystroke() {
        for byte in wire(&header(HostViewKindV1::Snapshot, 1), Some(&facts(3))) {
            assert!(byte >= 0x80);
        }
    }

    #[test]
    fn a_cut_anywhere_gives_nothing_and_the_next_frame_is_whole() {
        let bytes = wire(&header(HostViewKindV1::Snapshot, 1), Some(&facts(1)));
        let next = wire(&header(HostViewKindV1::Beat, 2), None);
        for cut in 0..bytes.len() {
            let mut decoder = HostViewDecoderV1::new();
            assert_eq!(feed(&mut decoder, &bytes[..cut]), []);
            let got = feed(&mut decoder, &next);
            assert_eq!(got.len(), 1, "cut at {cut}");
            assert_eq!(got[0].unwrap().header.seq, 2);
        }
        // A frame that lost its middle ends with its fence and is refused.
        let mut short = bytes.clone();
        short.drain(40..80);
        assert!(matches!(
            feed(&mut HostViewDecoderV1::new(), &short)[..],
            [Err(_)]
        ));
    }

    #[test]
    fn a_changed_bit_anywhere_is_refused() {
        let bytes = wire(&header(HostViewKindV1::Snapshot, 1), Some(&facts(1)));
        for at in 1..bytes.len() - 1 {
            for bit in 0..6 {
                let mut changed = bytes.clone();
                changed[at] ^= 1 << bit;
                let got = feed(&mut HostViewDecoderV1::new(), &changed);
                assert!(matches!(got[..], [Err(_)]), "byte {at} bit {bit}: {got:?}");
            }
        }
    }

    #[test]
    fn noise_is_bounded_and_the_frame_after_it_is_taken() {
        let mut decoder = HostViewDecoderV1::new();
        let mut state = 0x2545_F491u32;
        let mut refused = 0;
        for _ in 0..65_536 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            if let Some(got) = decoder.push(state as u8) {
                assert!(got.is_err());
                refused += 1;
            }
            assert!(decoder.len <= HOST_VIEW_MAX_FRAME);
        }
        assert!(refused > 0);
        // Symbols without an end stop at the longest frame.
        let mut decoder = HostViewDecoderV1::new();
        assert!(decoder.push(FENCE_START).is_none());
        let endless = feed(&mut decoder, &[0x81; 2 * HOST_VIEW_MAX_WIRE]);
        assert_eq!(endless, [Err(HostViewErrorV1::Length)]);
        assert!(!decoder.is_open());
        let whole = feed(&mut decoder, &wire(&header(HostViewKindV1::Beat, 3), None));
        assert_eq!(whole[0].unwrap().header.seq, 3);
    }

    #[test]
    fn a_reset_epoch_changes_the_code_and_preserves_the_transport_identity() {
        let first = header(HostViewKindV1::Snapshot, 1);
        let next = HostViewHeaderV1 {
            boot_epoch: 1,
            seq: 2,
            ..first
        };
        let bytes = wire(&next, Some(&facts(0)));
        let found = feed(&mut HostViewDecoderV1::new(), &bytes);
        let decoded = found[0].as_ref().unwrap().header;
        assert_eq!(decoded, next);
        assert_ne!(decoded.run_code(), first.run_code());
        assert_eq!(
            (decoded.run_tag, decoded.view_session),
            (first.run_tag, first.view_session)
        );
    }

    #[test]
    fn a_rightly_summed_frame_with_a_wrong_field_is_refused() {
        let good = facts(1);
        let payload = HOST_VIEW_HEADER_LEN;
        let row = payload + HOST_VIEW_SOURCE_LEN;
        assert!(feed(&mut HostViewDecoderV1::new(), &resealed(&good, |_| {}))[0].is_ok());
        for (at, value, error) in [
            (0, b'X', HostViewErrorV1::Header),
            (4, 2, HostViewErrorV1::Header),
            (6, 4, HostViewErrorV1::Header),
            (7, 1, HostViewErrorV1::Header),
            (8, 1, HostViewErrorV1::Length),
            (10, 95, HostViewErrorV1::Header),
            (payload, 0, HostViewErrorV1::Payload),
            (payload + 1, 9, HostViewErrorV1::Payload),
            (payload + 2, 8, HostViewErrorV1::Payload),
            (payload + 9, 0, HostViewErrorV1::Payload),
            (payload + 10, 2, HostViewErrorV1::Payload),
            (payload + 11, 5, HostViewErrorV1::Payload),
            (payload + 47, 1, HostViewErrorV1::Payload),
            (row, 2, HostViewErrorV1::Payload),
            (row + 1, 13, HostViewErrorV1::Payload),
            (row + 2, 0, HostViewErrorV1::Payload),
            (row + 3, 3, HostViewErrorV1::Payload),
            (row + 4, 2, HostViewErrorV1::Payload),
            (row + 5, 2, HostViewErrorV1::Payload),
            (row + 6, 0, HostViewErrorV1::Payload),
            (row + 7, 5, HostViewErrorV1::Payload),
            (row + 8, 5, HostViewErrorV1::Payload),
            (row + 9, 1, HostViewErrorV1::Payload),
            (row + 10, 6, HostViewErrorV1::Payload),
            (row + 11, 9, HostViewErrorV1::Payload),
            (row + 12, 0, HostViewErrorV1::Payload),
            (row + 13, 3, HostViewErrorV1::Payload),
            (row + 14, 4, HostViewErrorV1::Payload),
            (row + 15, 6, HostViewErrorV1::Payload),
            (row + 16, 8, HostViewErrorV1::Payload),
            (row + 17, 0, HostViewErrorV1::Payload),
            (row + 19, 1, HostViewErrorV1::Payload),
            (row + 27, 0x80, HostViewErrorV1::Payload),
            (row + 40, 96, HostViewErrorV1::Payload),
            (row + 135, 1, HostViewErrorV1::Payload),
            (row + 136, 48, HostViewErrorV1::Payload),
            (row + 199, 1, HostViewErrorV1::Payload),
        ] {
            let bytes = resealed(&good, |frame| frame[at] = value);
            assert_eq!(
                feed(&mut HostViewDecoderV1::new(), &bytes),
                [Err(error)],
                "byte {at} = {value}"
            );
        }
        // Nothing about permits without a readable answer.
        let silent = HostViewFactsV1::without_answer(HostViewSourceV1::NotRunning);
        assert!(feed(&mut HostViewDecoderV1::new(), &resealed(&silent, |_| {}))[0].is_ok());
        let claims = resealed(&silent, |frame| frame[payload + 4] = 1);
        assert_eq!(
            feed(&mut HostViewDecoderV1::new(), &claims),
            [Err(HostViewErrorV1::Payload)]
        );
        // Text: not UTF-8, a control character, a direction mark, and bytes
        // behind its end.
        for text in [&[0xFFu8][..], b"\x1b", "\u{202e}".as_bytes()] {
            let bytes = resealed(&good, |frame| {
                frame[row + 40] = text.len() as u8;
                frame[row + 41..row + 136].fill(0);
                frame[row + 41..row + 41 + text.len()].copy_from_slice(text);
            });
            assert_eq!(
                feed(&mut HostViewDecoderV1::new(), &bytes),
                [Err(HostViewErrorV1::Payload)]
            );
        }
    }

    #[test]
    fn text_is_stripped_and_cut_at_a_whole_character() {
        let text: HostViewTextV1<8> =
            HostViewTextV1::stripped("\u{202e}ネ\u{200b}\x07オ\u{feff}コ");
        assert_eq!(text.as_str(), "ネオ");
        assert_eq!(HostViewTextV1::<8>::stripped("").as_str(), "");
        for ch in [
            '\0',
            '\x7f',
            '\u{85}',
            '\u{ad}',
            '\u{61c}',
            '\u{200d}',
            '\u{2066}',
            '\u{2028}',
            '\u{e0041}',
        ] {
            assert!(!host_view_char_allowed(ch), "{ch:?}");
        }
        for ch in [' ', 'a', 'é', 'ー', '漢', '。', '…', '😀'] {
            assert!(host_view_char_allowed(ch), "{ch:?}");
        }
    }

    #[test]
    fn codes_and_words_are_closed_sets() {
        assert_eq!(HostViewOperationV1::ALL.len(), 10);
        assert_eq!(
            HostViewOperationV1::ALL
                .iter()
                .fold(0, |bits, one| bits | one.bit()),
            HostViewOperationV1::ALL_BITS
        );
        assert_eq!(
            HostViewStepV1::from_word("application"),
            Some(HostViewStepV1::Application)
        );
        assert_eq!(HostViewStepV1::from_word("approved"), None);
        assert_eq!(HostViewSourceV1::from_code(0), None);
    }

    #[test]
    fn the_time_of_a_reading_is_not_a_change_of_state() {
        let (a, mut b) = (facts(1), facts(1));
        b.observed_unix_ms += 2_000;
        assert!(a != b && a.same_state(&b));
        b.row[0].sequence += 1;
        assert!(!a.same_state(&b));
    }
}
