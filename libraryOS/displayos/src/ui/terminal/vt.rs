//! The reader of a program's output: text, controls and escape sequences,
//! byte by byte and across writes.
//!
//! It is the state machine of DEC's terminals as xterm reads it: text and
//! the C0 controls; ESC and what follows it; CSI with its parameters, a
//! private marker and intermediate bytes; OSC up to BEL or ST; and the
//! strings the terminal does not take (DCS, SOS, PM, APC), which are read
//! to their end and left out. Text is UTF-8; a byte that does not belong
//! where it stands becomes U+FFFD and reading goes on. A control inside a
//! sequence acts at once, as on those terminals; CAN and SUB give a
//! sequence up; ESC starts a new one wherever it comes.
//!
//! Nothing here grows with what it reads: parameters, intermediate bytes
//! and the text of an OSC are kept up to a bound, and what goes past it is
//! counted, not kept. A string that never ends is given up after
//! `STRING_LIMIT` bytes, so that output shows again.
//!
//! What a piece means is for `Perform`: the screen of a program that draws
//! (`screen::Screen`). Pure (no allocation), so host tests include it by
//! path.

/// Parameters kept of a CSI; a sequence with more is not acted on.
pub const MAX_PARAMS: usize = 16;
const _: () = assert!(MAX_PARAMS <= u16::BITS as usize);
/// Intermediate bytes kept of ESC and CSI; a sequence with more is not
/// acted on.
pub const MAX_INTERMEDIATES: usize = 2;
/// Bytes of an OSC kept; the rest is read and dropped, and the OSC is
/// handed on as cut.
pub const MAX_OSC: usize = 1024;
/// Bytes after which a string that has not ended (OSC, DCS, SOS, PM, APC)
/// is given up: what follows is text again.
pub const STRING_LIMIT: usize = 1 << 20;

/// The parameters of a CSI: up to `MAX_PARAMS` numbers, each at most
/// 65535. One after a colon is a part of the one before it (`38:2::r:g:b`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Params {
    values: [u16; MAX_PARAMS],
    /// Bit `i`: parameter `i` came after a colon.
    parts: u16,
    /// How many were given: the number of separators plus one, once a
    /// digit or a separator came.
    len: usize,
}

impl Params {
    pub const EMPTY: Self = Self {
        values: [0; MAX_PARAMS],
        parts: 0,
        len: 0,
    };

    /// How many parameters there are; an empty one (`;;`) counts.
    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Parameter `i`; 0 when it is empty or not given.
    pub fn get(&self, i: usize) -> u16 {
        if i < self.len { self.values[i] } else { 0 }
    }

    /// Parameter `i`, with `default` for an empty or missing one, and for
    /// 0, which most sequences read as their default (a move of 0 moves 1).
    pub fn or(&self, i: usize, default: u16) -> u16 {
        match self.get(i) {
            0 => default,
            value => value,
        }
    }

    /// The parameters given.
    pub fn values(&self) -> &[u16] {
        &self.values[..self.len]
    }

    /// Bit `i` set: parameter `i` is a part of the one before it.
    pub const fn parts(&self) -> u16 {
        self.parts
    }

    pub fn is_part(&self, i: usize) -> bool {
        i < self.len && self.parts & (1 << i) != 0
    }
}

/// One CSI as it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Csi<'a> {
    pub params: &'a Params,
    /// `<`, `=`, `>` or `?` before the parameters, or 0.
    pub private: u8,
    pub intermediates: &'a [u8],
    pub final_byte: u8,
}

/// What was read and not acted on as a sequence: kept count of, so that
/// what a program asked for and did not get can be told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    /// A device control string (DCS ... ST).
    Dcs,
    /// SOS, PM or APC ... ST.
    String,
    /// A CSI with a byte where none may stand (a private marker after a
    /// digit, a digit after an intermediate byte), read to its end.
    Malformed,
    /// More parameters or intermediate bytes than are kept.
    TooLong,
    /// CAN or SUB, or a byte that is not ASCII, ended a sequence early.
    Cancelled,
    /// A string that did not end within `STRING_LIMIT` bytes.
    Unended,
    /// Bytes that are not UTF-8, shown as U+FFFD.
    BadUtf8,
}

/// What a terminal does with what the parser reads.
pub trait Perform {
    /// A character to show.
    fn print(&mut self, ch: char);
    /// A C0 control (or DEL is not one: it is left out).
    fn execute(&mut self, control: u8);
    fn csi(&mut self, csi: &Csi<'_>);
    /// ESC with its intermediate bytes and final byte.
    fn esc(&mut self, intermediates: &[u8], final_byte: u8);
    /// An OSC's text, its first `MAX_OSC` bytes; `cut` when there was more.
    fn osc(&mut self, data: &[u8], cut: bool);
    fn skipped(&mut self, what: Skip);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    EscapeIntermediate,
    CsiEntry,
    CsiParam,
    CsiIntermediate,
    CsiIgnore,
    Osc,
    DcsEntry,
    DcsParam,
    DcsIntermediate,
    DcsPassthrough,
    DcsIgnore,
    /// SOS, PM or APC.
    StringIgnore,
}

/// Reads output into `Perform` calls.
#[derive(Clone)]
pub struct Parser {
    state: State,
    params: Params,
    /// A digit or separator came since the CSI began.
    param_started: bool,
    private: u8,
    intermediates: [u8; MAX_INTERMEDIATES],
    n_intermediates: usize,
    /// The sequence had more than is kept: read it, act on nothing.
    overflow: bool,
    osc: [u8; MAX_OSC],
    osc_len: usize,
    osc_cut: bool,
    /// Bytes of the string being read (OSC, DCS, ...), up to the limit.
    string_len: usize,
    /// An ESC came inside a string: `\` after it ends the string.
    string_escape: bool,
    /// The UTF-8 character being read: its bytes so far and how many it
    /// takes.
    utf8: [u8; 4],
    utf8_len: usize,
    utf8_need: usize,
}

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

impl Parser {
    pub const fn new() -> Self {
        Self {
            state: State::Ground,
            params: Params::EMPTY,
            param_started: false,
            private: 0,
            intermediates: [0; MAX_INTERMEDIATES],
            n_intermediates: 0,
            overflow: false,
            osc: [0; MAX_OSC],
            osc_len: 0,
            osc_cut: false,
            string_len: 0,
            string_escape: false,
            utf8: [0; 4],
            utf8_len: 0,
            utf8_need: 0,
        }
    }

    /// Whether the parser stands between sequences: nothing it read is
    /// waiting for its end.
    pub fn is_ground(&self) -> bool {
        self.state == State::Ground && self.utf8_len == 0
    }

    pub fn advance(&mut self, perform: &mut impl Perform, bytes: &[u8]) {
        for &byte in bytes {
            self.byte(perform, byte);
        }
    }

    fn clear(&mut self) {
        self.params = Params::EMPTY;
        self.param_started = false;
        self.private = 0;
        self.n_intermediates = 0;
        self.overflow = false;
    }

    fn begin_string(&mut self, state: State) {
        self.state = state;
        self.string_len = 0;
        self.string_escape = false;
        self.osc_len = 0;
        self.osc_cut = false;
    }

    pub fn byte(&mut self, perform: &mut impl Perform, byte: u8) {
        if self.utf8_need > 0 {
            if byte & 0xC0 == 0x80 {
                self.utf8[self.utf8_len] = byte;
                self.utf8_len += 1;
                if self.utf8_len == self.utf8_need {
                    let ch = core::str::from_utf8(&self.utf8[..self.utf8_len])
                        .ok()
                        .and_then(|s| s.chars().next());
                    self.utf8_len = 0;
                    self.utf8_need = 0;
                    match ch {
                        Some(ch) => perform.print(ch),
                        None => {
                            perform.skipped(Skip::BadUtf8);
                            perform.print('\u{FFFD}');
                        }
                    }
                }
                return;
            }
            // The character ended early: what was read of it is shown as
            // one that is not, and this byte is read afresh.
            self.utf8_len = 0;
            self.utf8_need = 0;
            perform.skipped(Skip::BadUtf8);
            perform.print('\u{FFFD}');
        }
        // In a string, ESC may begin its end (ST is ESC \).
        if self.string_escape {
            self.string_escape = false;
            self.end_string(perform);
            if byte == b'\\' {
                return;
            }
            // Anything else ends the string as well and begins a sequence.
            self.clear();
            self.state = State::Escape;
        }
        match byte {
            // CAN and SUB give the sequence up.
            0x18 | 0x1A => {
                if self.state != State::Ground {
                    perform.skipped(Skip::Cancelled);
                }
                self.state = State::Ground;
                return;
            }
            0x1B => {
                if self.in_string() {
                    self.string_escape = true;
                    return;
                }
                self.clear();
                self.state = State::Escape;
                return;
            }
            _ => {}
        }
        match self.state {
            State::Ground => self.ground(perform, byte),
            State::Escape => self.escape(perform, byte),
            State::EscapeIntermediate => self.escape_intermediate(perform, byte),
            State::CsiEntry | State::CsiParam | State::CsiIntermediate | State::CsiIgnore => {
                self.csi_byte(perform, byte)
            }
            State::Osc => self.osc_byte(perform, byte),
            State::DcsEntry | State::DcsParam | State::DcsIntermediate => {
                self.dcs_head(perform, byte)
            }
            State::DcsPassthrough | State::DcsIgnore | State::StringIgnore => {
                self.string_byte(perform, byte)
            }
        }
    }

    fn in_string(&self) -> bool {
        matches!(
            self.state,
            State::Osc | State::DcsPassthrough | State::DcsIgnore | State::StringIgnore
        )
    }

    fn end_string(&mut self, perform: &mut impl Perform) {
        match self.state {
            State::Osc => perform.osc(&self.osc[..self.osc_len], self.osc_cut),
            State::DcsPassthrough | State::DcsIgnore => perform.skipped(Skip::Dcs),
            State::StringIgnore => perform.skipped(Skip::String),
            _ => {}
        }
        self.state = State::Ground;
    }

    fn ground(&mut self, perform: &mut impl Perform, byte: u8) {
        match byte {
            0x00..=0x1F => perform.execute(byte),
            0x20..=0x7E => perform.print(byte as char),
            0x7F => {}
            0xC2..=0xDF => self.start_utf8(byte, 2),
            0xE0..=0xEF => self.start_utf8(byte, 3),
            0xF0..=0xF4 => self.start_utf8(byte, 4),
            // A continuation byte without a start, or one no character
            // starts with.
            _ => {
                perform.skipped(Skip::BadUtf8);
                perform.print('\u{FFFD}');
            }
        }
    }

    fn start_utf8(&mut self, byte: u8, need: usize) {
        self.utf8[0] = byte;
        self.utf8_len = 1;
        self.utf8_need = need;
    }

    /// A byte that is not ASCII inside a sequence: the sequence is given up
    /// and the byte is read as text.
    fn not_ascii(&mut self, perform: &mut impl Perform, byte: u8) {
        perform.skipped(Skip::Cancelled);
        self.state = State::Ground;
        self.ground(perform, byte);
    }

    fn collect(&mut self, byte: u8) {
        if self.n_intermediates < MAX_INTERMEDIATES {
            self.intermediates[self.n_intermediates] = byte;
            self.n_intermediates += 1;
        } else {
            self.overflow = true;
        }
    }

    fn escape(&mut self, perform: &mut impl Perform, byte: u8) {
        match byte {
            0x00..=0x1F => perform.execute(byte),
            0x20..=0x2F => {
                self.collect(byte);
                self.state = State::EscapeIntermediate;
            }
            b'[' => {
                self.clear();
                self.state = State::CsiEntry;
            }
            b']' => self.begin_string(State::Osc),
            b'P' => {
                self.clear();
                self.state = State::DcsEntry;
            }
            b'X' | b'^' | b'_' => self.begin_string(State::StringIgnore),
            0x30..=0x7E => {
                self.state = State::Ground;
                perform.esc(&[], byte);
            }
            0x7F => {}
            _ => self.not_ascii(perform, byte),
        }
    }

    fn escape_intermediate(&mut self, perform: &mut impl Perform, byte: u8) {
        match byte {
            0x00..=0x1F => perform.execute(byte),
            0x20..=0x2F => self.collect(byte),
            0x30..=0x7E => {
                self.state = State::Ground;
                if self.overflow {
                    perform.skipped(Skip::TooLong);
                } else {
                    perform.esc(&self.intermediates[..self.n_intermediates], byte);
                }
            }
            0x7F => {}
            _ => self.not_ascii(perform, byte),
        }
    }

    /// A digit or a separator of the parameters.
    fn param(&mut self, byte: u8) {
        if self.overflow {
            return;
        }
        if !self.param_started {
            self.param_started = true;
            self.params.len = 1;
        }
        match byte {
            b'0'..=b'9' => {
                let value = &mut self.params.values[self.params.len - 1];
                *value = value
                    .saturating_mul(10)
                    .saturating_add(u16::from(byte - b'0'));
            }
            _ => {
                if self.params.len >= MAX_PARAMS {
                    self.overflow = true;
                    return;
                }
                if byte == b':' {
                    self.params.parts |= 1 << self.params.len;
                }
                self.params.len += 1;
            }
        }
    }

    fn csi_byte(&mut self, perform: &mut impl Perform, byte: u8) {
        if byte >= 0x80 {
            return self.not_ascii(perform, byte);
        }
        if byte < 0x20 {
            return perform.execute(byte);
        }
        if byte == 0x7F {
            return;
        }
        match (self.state, byte) {
            (State::CsiIgnore, 0x40..=0x7E) => {
                self.state = State::Ground;
                perform.skipped(Skip::Malformed);
            }
            (State::CsiIgnore, _) => {}
            (State::CsiEntry, 0x3C..=0x3F) => {
                self.private = byte;
                self.state = State::CsiParam;
            }
            (State::CsiEntry | State::CsiParam, b'0'..=b'9' | b':' | b';') => {
                self.param(byte);
                self.state = State::CsiParam;
            }
            (State::CsiParam, 0x3C..=0x3F) => self.state = State::CsiIgnore,
            (State::CsiEntry | State::CsiParam | State::CsiIntermediate, 0x20..=0x2F) => {
                self.collect(byte);
                self.state = State::CsiIntermediate;
            }
            (State::CsiIntermediate, 0x30..=0x3F) => self.state = State::CsiIgnore,
            (_, 0x40..=0x7E) => {
                self.state = State::Ground;
                if self.overflow {
                    perform.skipped(Skip::TooLong);
                    return;
                }
                let params = self.params;
                perform.csi(&Csi {
                    params: &params,
                    private: self.private,
                    intermediates: &self.intermediates[..self.n_intermediates],
                    final_byte: byte,
                });
            }
            _ => self.state = State::CsiIgnore,
        }
    }

    /// Counts a byte of a string; false once it ran past the limit, and
    /// then the string is given up.
    fn string_counts(&mut self, perform: &mut impl Perform) -> bool {
        self.string_len += 1;
        if self.string_len > STRING_LIMIT {
            perform.skipped(Skip::Unended);
            self.state = State::Ground;
            return false;
        }
        true
    }

    fn osc_byte(&mut self, perform: &mut impl Perform, byte: u8) {
        if byte == 0x07 {
            return self.end_string(perform);
        }
        if !self.string_counts(perform) {
            return;
        }
        // Controls inside an OSC are left out.
        if byte < 0x20 {
            return;
        }
        if self.osc_len < MAX_OSC {
            self.osc[self.osc_len] = byte;
            self.osc_len += 1;
        } else {
            self.osc_cut = true;
        }
    }

    fn dcs_head(&mut self, perform: &mut impl Perform, byte: u8) {
        if byte >= 0x80 {
            return self.not_ascii(perform, byte);
        }
        match (self.state, byte) {
            // Controls in the head of a DCS are left out.
            (_, 0x00..=0x1F | 0x7F) => {}
            (State::DcsEntry, 0x3C..=0x3F) => self.state = State::DcsParam,
            (State::DcsEntry | State::DcsParam, b'0'..=b'9' | b':' | b';') => {
                self.state = State::DcsParam
            }
            (State::DcsParam | State::DcsIntermediate, 0x3C..=0x3F)
            | (State::DcsIntermediate, 0x30..=0x3B) => self.begin_string(State::DcsIgnore),
            (_, 0x20..=0x2F) => self.state = State::DcsIntermediate,
            (_, 0x40..=0x7E) => self.begin_string(State::DcsPassthrough),
            _ => self.begin_string(State::DcsIgnore),
        }
    }

    fn string_byte(&mut self, perform: &mut impl Perform, byte: u8) {
        // BEL ends no string but an OSC; it is a part of these.
        let _ = byte;
        self.string_counts(perform);
    }
}
