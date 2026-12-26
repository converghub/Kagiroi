//! A program run from a terminal (`run`): the pure part.
//!
//! The program is a child of a small wrapper (`run_job_wrapper.py`) that is
//! connected to DisplayOS by a UNIX socket and speaks in frames: one letter,
//! the length in two bytes and that many bytes. From the wrapper come
//! `P` (the program started, its pid), `O` (what it wrote), `E` (it could
//! not be started, why) and `X` (it ended: its code, and whether something
//! still holds its output); to it go `I` (what was typed), `D` (the end of
//! the input) and `S` (a signal for the program).

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The terminal already owns the input. Keep its launch request while the
/// disk is busy, and consume it on any final result (including cancellation).
pub(crate) fn resume_terminal(
    pending: &mut Option<Vec<u8>>,
    restored: Result<bool, &'static str>,
    enqueue: impl FnOnce(Vec<u8>) -> Option<u64>,
) -> Result<Option<u64>, &'static str> {
    if restored == Ok(false) {
        return Ok(None);
    }
    let payload = pending.take().ok_or("no pending terminal request")?;
    restored?;
    enqueue(payload)
        .map(Some)
        .ok_or("could not queue the terminal")
}

/// The longest body of a frame other than output.
const BODY_MAX: usize = 512;
/// Typed and not yet sent.
pub const TYPED_MAX: usize = 16 * 1024;
/// The longest piece of a line kept back for its end (`Gate`).
pub const HELD_MAX: usize = 4 * 1024;
/// The longest part of an unfinished line shown as the prompt.
pub const PROMPT_MAX: usize = 60;
/// Arguments a program is run with.
pub const ARGS_MAX: usize = 32;

/// An explicitly requested, bounded copy of a job's output, before terminal formatting.
/// If a single byte is lost the caller cannot save a misleading prefix.
pub(crate) struct OutputFile {
    pub name: String,
    bytes: Option<Vec<u8>>,
    limit: usize,
}

impl OutputFile {
    pub fn new(name: String) -> Result<Self, String> {
        use abi::storage_channel::{
            STORAGE_CHANNEL_FILE_NAME_MAX_V1, STORAGE_CHANNEL_SLOT_DATA_BYTES_V1,
        };
        if name.is_empty()
            || name.len() > STORAGE_CHANNEL_FILE_NAME_MAX_V1
            || name.chars().any(char::is_control)
        {
            return Err(String::from("invalid output file name"));
        }
        let limit = STORAGE_CHANNEL_SLOT_DATA_BYTES_V1 - 2 - name.len();
        Ok(Self {
            name,
            bytes: Some(Vec::new()),
            limit,
        })
    }

    pub fn push(&mut self, chunk: &[u8]) {
        if let Some(bytes) = &mut self.bytes {
            if chunk.len() > self.limit - bytes.len() || bytes.try_reserve(chunk.len()).is_err() {
                self.bytes = None;
            } else {
                bytes.extend_from_slice(chunk);
            }
        }
    }

    pub fn text(&self) -> Option<&str> {
        core::str::from_utf8(self.bytes.as_deref()?).ok()
    }
}

/// What the runner's interpreter is started with to read the wrapper from
/// its arguments: their number first, then the pieces.
pub const LOADER: &str = libos_common::app_net_grant::dawn_run::LOADER;
/// The wrapper goes in pieces of at most this many bytes.
pub const ARG_MAX: usize = 512;
/// The longest word a program is run with: what an exec carries as all of
/// its arguments together (`abi::image_replacement::MAX_ARGV_BYTES_V2`).
/// The new image takes any single string within that (ioos,
/// `LINUX_STARTUP_STRING_BYTES`).
pub const WORD_MAX: usize = abi::image_replacement::MAX_ARGV_BYTES_V2;

/// A redirected stream is independent of the terminal's widths, prompts and output queue.
#[derive(Default)]
pub struct RedirectedOutput {
    bytes: Vec<u8>,
    over: bool,
}

impl RedirectedOutput {
    pub fn push(&mut self, bytes: &[u8], limit: usize) {
        if self.over {
            return;
        }
        if bytes.len() > limit.saturating_sub(self.bytes.len())
            || self.bytes.try_reserve(bytes.len()).is_err()
        {
            self.over = true;
        } else {
            self.bytes.extend_from_slice(bytes);
        }
    }

    pub fn overflowed(&self) -> bool {
        self.over
    }

    pub fn completed(&self, closed: bool) -> Option<&[u8]> {
        (closed && !self.over).then_some(self.bytes.as_slice())
    }
}

/// What starts a program that has a window of its own: the part of the runner
/// (`run_job_wrapper.py`) that gives up what the program is not to reach, and
/// then the program, whose end is its own. The program is its child: the
/// first process of a start cannot replace its image. It has no terminal, so
/// there is no output to bring but the last line of its errors, when it fell.
pub fn window_wrapper(runner: &str) -> Option<String> {
    let from = runner.find("# What the program is not to reach")?;
    let to = from + runner[from..].find("if data:\n")?;
    let rest = include_str!("run_job_window.py")
        .replace("@SOCKET@", libos_common::app_net_grant::dawn_run::SOCKET);
    Some(libos_common::app_net_grant::dawn_run::slim(&format!(
        "import os, signal, subprocess, sys, time\n{}{rest}",
        &runner[from..to]
    )))
}

/// `TZ` for a program that keeps the time of the desktop's clock, which is
/// `utc_offset_min` ahead of UTC. POSIX counts the other way: its sign says
/// what brings the clock back to UTC.
pub fn zone_env(utc_offset_min: i16) -> String {
    let minutes = utc_offset_min.unsigned_abs();
    let sign = if utc_offset_min < 0 { '+' } else { '-' };
    format!(
        "TZ=<{:+03}>{sign}{:02}:{:02}",
        utc_offset_min / 60,
        minutes / 60,
        minutes % 60
    )
}

/// Tells the runner in its arguments (`runner_args`) that its program may ask
/// for panels: `/panels` behind the window size, or without one. It waits for
/// the tool then, which `Typed::tool` sends, before it starts the program.
pub(crate) fn lets_ask(args: &mut Vec<String>) {
    let pieces: usize = args.get(1).and_then(|n| n.parse().ok()).unwrap_or(0);
    let at = 3 + pieces;
    if args.get(at).is_some_and(|arg| arg.starts_with('#')) {
        args[at].push_str("/panels");
    } else if at <= args.len() {
        args.insert(at, String::from("#/panels"));
    }
}

/// The arguments after `-c` that run `wrapper` with `socket` and the
/// program's `words`. The wrapper goes in pieces, an argument being short;
/// a mark before each word keeps an empty one, which the system would drop.
/// A program that draws is given `size` (rows, columns) as `#ROWSxCOLS`
/// before its words: its runner sets the window size it starts it with. One
/// that reaches only some of the files is given its `limits`
/// (`kagiroi_pkg_format::reach::Limits::for_runner`) as `!BITS` or
/// `!BITS/FOLDER@VERSION` after that: its runner makes the folder that is its
/// own, keeps what is in it when the version is another one than the last time,
/// and gives the rest up first.
pub fn runner_args(
    wrapper: &str,
    socket: &str,
    words: &[String],
    size: Option<(usize, usize)>,
    limits: Option<&str>,
) -> Result<Vec<String>, String> {
    runner_args_in(wrapper, socket, words, size, limits, None)
}

/// [`runner_args`] for a program that starts in `folder`, as `@FOLDER` after
/// the limits. With an `@` before it, it is a line of the shell
/// (`shell::shell_line`): its runner says at the end which folder it left the
/// terminal in, and what lies there.
pub fn runner_args_in(
    wrapper: &str,
    socket: &str,
    words: &[String],
    size: Option<(usize, usize)>,
    limits: Option<&str>,
    folder: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut args = Vec::from([String::from(LOADER)]);
    let mut pieces = Vec::new();
    let mut rest = wrapper;
    while !rest.is_empty() {
        let mut end = rest.len().min(ARG_MAX);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        pieces.push(String::from(&rest[..end]));
        rest = &rest[end..];
    }
    args.push(format!("{}", pieces.len()));
    args.append(&mut pieces);
    args.push(String::from(socket));
    if let Some((rows, cols)) = size {
        args.push(format!("#{rows}x{cols}"));
    }
    if let Some(limits) = limits {
        args.push(format!("!{limits}"));
    }
    if let Some(folder) = folder {
        args.push(format!("@{folder}"));
    }
    for word in words {
        if word.len() >= WORD_MAX {
            return Err(format!(
                "an argument may be at most {} bytes long",
                WORD_MAX - 1
            ));
        }
        args.push(format!("={word}"));
    }
    Ok(args)
}

/// Splits the command line after `run` into words: blanks separate them,
/// single quotes keep everything, double quotes keep blanks and let a
/// backslash escape `"` and `\`, and outside quotes a backslash keeps the
/// next character.
pub fn split_words(line: &str) -> Result<Vec<String>, &'static str> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        match ch {
            ' ' | '\t' => words.extend(word.take()),
            '\'' => {
                let word = word.get_or_insert_with(String::new);
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(ch) => word.push(ch),
                        None => return Err("一重引用符が閉じていません"),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_with(String::new);
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(ch @ ('"' | '\\')) => word.push(ch),
                            Some(ch) => {
                                word.push('\\');
                                word.push(ch);
                            }
                            None => return Err("二重引用符が閉じていません"),
                        },
                        Some(ch) => word.push(ch),
                        None => return Err("二重引用符が閉じていません"),
                    }
                }
            }
            '\\' => match chars.next() {
                Some(ch) => word.get_or_insert_with(String::new).push(ch),
                None => return Err("バックスラッシュの後に何もありません"),
            },
            ch => word.get_or_insert_with(String::new).push(ch),
        }
        if words.len() > ARGS_MAX {
            return Err("引数が多すぎます");
        }
    }
    words.extend(word);
    Ok(words)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Frame<'a> {
    Started(u32),
    Output(&'a [u8]),
    Failed(&'a str),
    /// What became of the program's data (`launch_report_core::data_words`).
    Data(&'a str),
    /// The folder a line of the shell left its terminal in.
    Folder(&'a str),
    /// Some of what lies in that folder, a name on each line.
    Names(&'a str),
    Ended {
        code: i32,
        held: bool,
    },
    /// Whether the process `pid` is the program or came of it, and the
    /// program still runs (`Typed::whose`).
    Whose {
        pid: u32,
        own: bool,
    },
}

/// Takes the wrapper's frames apart as they arrive. Output is handed on as
/// it comes; the rest is kept until it is whole.
pub struct Frames {
    head: [u8; 3],
    have: usize,
    left: usize,
    body: Vec<u8>,
}

impl Frames {
    pub const fn new() -> Self {
        Self {
            head: [0; 3],
            have: 0,
            left: 0,
            body: Vec::new(),
        }
    }

    /// Err when the peer does not speak this protocol.
    pub fn feed(
        &mut self,
        mut bytes: &[u8],
        mut each: impl FnMut(Frame<'_>),
    ) -> Result<(), &'static str> {
        while !bytes.is_empty() {
            if self.have < 3 {
                self.head[self.have] = bytes[0];
                self.have += 1;
                bytes = &bytes[1..];
                if self.have < 3 {
                    continue;
                }
                self.left = usize::from(u16::from_be_bytes([self.head[1], self.head[2]]));
                self.body.clear();
                match self.head[0] {
                    b'O' => {}
                    b'P' | b'E' | b'K' | b'F' | b'N' | b'V' | b'X' if self.left <= BODY_MAX => {}
                    _ => return Err("the connection carries something else"),
                }
            }
            let n = self.left.min(bytes.len());
            let (part, rest) = bytes.split_at(n);
            bytes = rest;
            self.left -= n;
            if self.head[0] == b'O' {
                if !part.is_empty() {
                    each(Frame::Output(part));
                }
            } else {
                self.body.extend_from_slice(part);
            }
            if self.left == 0 {
                self.have = 0;
                self.whole(&mut each)?;
            }
        }
        Ok(())
    }

    fn whole(&mut self, each: &mut impl FnMut(Frame<'_>)) -> Result<(), &'static str> {
        if self.head[0] == b'O' {
            return Ok(());
        }
        let text = core::str::from_utf8(&self.body)
            .map_err(|_| "the connection carries something else")?;
        let wrong = "the connection carries something else";
        match self.head[0] {
            b'P' => each(Frame::Started(text.parse().map_err(|_| wrong)?)),
            b'E' => each(Frame::Failed(text)),
            b'K' => each(Frame::Data(text)),
            b'F' => each(Frame::Folder(text)),
            b'N' => each(Frame::Names(text)),
            kind => {
                let (number, yes) = text.split_once(' ').ok_or(wrong)?;
                let yes = match yes {
                    "0" => false,
                    "1" => true,
                    _ => return Err(wrong),
                };
                each(if kind == b'V' {
                    Frame::Whose {
                        pid: number.parse().map_err(|_| wrong)?,
                        own: yes,
                    }
                } else {
                    Frame::Ended {
                        code: number.parse().map_err(|_| wrong)?,
                        held: yes,
                    }
                });
            }
        }
        Ok(())
    }
}

impl Default for Frames {
    fn default() -> Self {
        Self::new()
    }
}

/// The status a shell shows for a code the wrapper reports: a signal's
/// number is negative there.
pub fn shell_status(code: i32) -> i32 {
    if code < 0 { 128 - code } else { code & 0xff }
}

/// What the program wrote, on its way to the terminal.
///
/// Under the program's output stands the line being typed, which is drawn
/// from the start of a row: an unfinished line (a question, a `>>> `) may
/// not be written to the grid, or the edit line would cover it. It is held
/// back and shown as the prompt of that line instead; once it ends, it is
/// written whole. A line too long to hold is given out in whole rows.
/// Tabs, which the grid has no notion of, become blanks.
pub struct Gate {
    held: Vec<u8>,
    col: usize,
    /// Inside an escape sequence, which takes no columns.
    escape: u8,
}

impl Gate {
    pub const fn new() -> Self {
        Self {
            held: Vec::new(),
            col: 0,
            escape: 0,
        }
    }

    /// Takes `bytes` and appends what may be drawn to `out`. `cols` is the
    /// terminal's width and `width` a character's.
    pub fn take(
        &mut self,
        bytes: &[u8],
        cols: usize,
        width: impl Fn(char) -> usize,
        out: &mut Vec<u8>,
    ) {
        for &byte in bytes {
            if byte == b'\t' && self.escape == 0 {
                let blanks = 8 - self.col % 8;
                self.held.resize(self.held.len() + blanks, b' ');
                self.col += blanks;
            } else {
                self.held.push(byte);
                match byte {
                    b'\n' => {
                        out.append(&mut self.held);
                        self.col = 0;
                        self.escape = 0;
                    }
                    b'\r' => self.col = 0,
                    0x1b => self.escape = 1,
                    b'[' if self.escape == 1 => self.escape = 2,
                    0x40..=0x7e if self.escape > 0 => self.escape = 0,
                    _ if self.escape > 0 => {}
                    0x08 => self.col = self.col.saturating_sub(1),
                    // Continuation bytes belong to the character before them.
                    b if b >= 0x20 && b & 0xc0 != 0x80 => self.col += 1,
                    _ => {}
                }
            }
            if self.held.len() >= HELD_MAX {
                self.spill(cols, &width, out);
            }
        }
    }

    /// Gives out of a line too long to hold what fills whole rows, so that
    /// the cursor is left at the start of one.
    fn spill(&mut self, cols: usize, width: &impl Fn(char) -> usize, out: &mut Vec<u8>) {
        // What stands before a carriage return was drawn over by what
        // follows it.
        if let Some(at) = self.held.iter().rposition(|b| *b == b'\r') {
            self.held.drain(..=at);
            return;
        }
        let rows = whole_rows(&self.held, cols, width);
        if rows > 0 {
            out.extend(self.held.drain(..rows));
        } else {
            // No row is filled to its edge (wide characters on an odd
            // width): a break is better than a line the next one covers. A
            // character whose end has not come yet stays.
            let whole = match core::str::from_utf8(&self.held) {
                Err(e) if e.error_len().is_none() => e.valid_up_to(),
                _ => self.held.len(),
            };
            out.extend(self.held.drain(..whole));
            out.push(b'\n');
            self.col = 0;
        }
    }

    /// The unfinished line, for the prompt: its end, without escapes and
    /// without what a carriage return took back.
    pub fn prompt(&self) -> String {
        let start = self
            .held
            .iter()
            .rposition(|b| *b == b'\r')
            .filter(|at| at + 1 < self.held.len())
            .map_or(0, |at| at + 1);
        let text = String::from_utf8_lossy(&self.held[start..]);
        let mut shown = VecDeque::new();
        let mut escape = 0u8;
        for ch in text.chars() {
            match (escape, ch) {
                (_, '\u{1b}') => escape = 1,
                (1, '[') => escape = 2,
                (1 | 2, '\u{40}'..='\u{7e}') => escape = 0,
                (1 | 2, _) => {}
                (_, ch) if ch.is_control() => {}
                (_, ch) => shown.push_back(ch),
            }
            if shown.len() > PROMPT_MAX {
                shown.pop_front();
            }
        }
        shown.into_iter().collect()
    }

    /// Takes the unfinished line out.
    pub fn flush(&mut self, out: &mut Vec<u8>) {
        out.append(&mut self.held);
        self.col = 0;
        self.escape = 0;
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

/// How many bytes of `text` fill whole rows of `cols` columns, as the
/// terminal places them (`lines::place`).
fn whole_rows(text: &[u8], cols: usize, width: &impl Fn(char) -> usize) -> usize {
    let cols = cols.max(1);
    let valid = match core::str::from_utf8(text) {
        Ok(text) => text,
        Err(e) => core::str::from_utf8(&text[..e.valid_up_to()]).unwrap_or(""),
    };
    let (mut col, mut filled, mut escape) = (0, 0, 0u8);
    for (at, ch) in valid.char_indices() {
        match (escape, ch) {
            (_, '\u{1b}') => escape = 1,
            (1, '[') => escape = 2,
            (1 | 2, '\u{40}'..='\u{7e}') => escape = 0,
            (1 | 2, _) => {}
            (_, ch) if ch.is_control() => {}
            (_, ch) => {
                let w = width(ch);
                if col + w > cols {
                    col = 0;
                }
                col += w;
                if col >= cols {
                    col = 0;
                    filled = at + ch.len_utf8();
                }
            }
        }
    }
    filled
}

/// An application updates its own bounded grid. Only the line writer
/// needs headroom in the shell's output ring for expanded characters.
pub(crate) fn output_fits(application: bool, room: usize, want: usize) -> bool {
    application || room >= want.saturating_mul(8)
}

/// Keep the existing application grid visible briefly on a failed exit. The
/// deadline owns no text and cannot be extended by input, resizes or repeats.
#[derive(Default)]
pub(crate) struct ExitPreview(Option<u64>);

impl ExitPreview {
    pub(crate) fn showing(&mut self, code: i32, now_ms: u64) -> bool {
        code != 0 && now_ms < *self.0.get_or_insert_with(|| now_ms.saturating_add(4000))
    }

    pub(crate) fn dismiss(&mut self) {
        self.0 = Some(0);
    }
}

/// The JSON filter streams ahead of the interactive FIFO. Only the
/// position in the static program changes, even on a one-byte send.
#[cfg(any(debug_assertions, test))]
struct Prelude {
    source: &'static [u8],
    cursor: usize,
}

#[cfg(any(debug_assertions, test))]
impl Prelude {
    fn flush<E>(&mut self, send: &mut impl FnMut(&[u8]) -> Result<usize, E>) -> Result<bool, E> {
        while !self.source.is_empty() {
            let source = self.source;
            let n = source.len().min(1024);
            let [hi, lo] = (n as u16).to_be_bytes();
            let header = [b'I', hi, lo];
            let next = if self.cursor < header.len() {
                &header[self.cursor..]
            } else {
                &source[self.cursor - header.len()..n]
            };
            let sent = send(next)?.min(next.len());
            if sent == 0 {
                return Ok(false);
            }
            self.cursor += sent;
            if self.cursor == header.len() + n {
                self.cursor = 0;
                self.source = &source[n..];
            }
        }
        Ok(true)
    }
}

/// P frames can announce a different worker after each recovery or
/// regrouping. The socket peer authenticated at connect time owns the
/// entire supervised job. A plain run keeps reporting its program.
#[derive(Clone, Copy)]
pub(crate) enum RunPeer {
    Program,
    Supervisor(Option<u32>),
}

impl RunPeer {
    pub(crate) fn new(supervised: bool) -> Self {
        if supervised {
            Self::Supervisor(None)
        } else {
            Self::Program
        }
    }

    pub(crate) fn connected(&mut self, verified_pid: u32) {
        if let Self::Supervisor(peer @ None) = self {
            *peer = Some(verified_pid);
        }
    }

    /// A connection alone is not a Started event. Wait for the first P.
    pub(crate) fn recorded(self, program: Option<u32>) -> Option<u32> {
        match self {
            Self::Program => program,
            Self::Supervisor(owner) => program.and(owner),
        }
    }
}

/// What was typed for the program and waits to be sent.
pub struct Typed {
    #[cfg(any(debug_assertions, test))]
    prelude: Option<Prelude>,
    queue: VecDeque<u8>,
    // A confirmed document is streamed through the existing FIFO, one
    // frame at a time. It never competes with interactive input.
    document: Option<(Vec<u8>, usize)>,
    eof: bool,
    // Distance through the last terminal reply in this same FIFO. Never
    // retain a copy of the reply or of anything typed before or after it.
    through_reply: usize,
    reply_dropped: bool,
    send_failed: bool,
}

impl Typed {
    pub const fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            #[cfg(any(debug_assertions, test))]
            prelude: None,
            document: None,
            eof: false,
            through_reply: 0,
            reply_dropped: false,
            send_failed: false,
        }
    }

    /// A single immutable source, followed by EOF. Keep the interactive
    /// queue limit unchanged even for a whole document.
    pub fn document(text: String) -> Option<Self> {
        if text.is_empty() || text.len() > 65536 || text.contains('\0') {
            return None;
        }
        Some(Self {
            document: Some((text.into_bytes(), 0)),
            eof: true,
            ..Self::new()
        })
    }

    /// The compiler separates the two checked streams at the exact byte
    /// length of the first. Both share the same frames and a single EOF.
    pub fn pair(source: String, input: String) -> Option<Self> {
        let mut stream = Self::document(source)?;
        if input.is_empty() || input.len() > 65536 || input.contains('\0') {
            return None;
        }
        stream
            .document
            .as_mut()?
            .0
            .extend_from_slice(input.as_bytes());
        Some(stream)
    }

    /// Even a paste before the first send has the usual input allowance.
    #[cfg(any(debug_assertions, test))]
    pub(crate) fn source(program: &'static str) -> Option<Self> {
        if program.is_empty() || program.len() > TYPED_MAX || program.contains('\0') {
            return None;
        }
        Some(Self {
            prelude: Some(Prelude {
                source: program.as_bytes(),
                cursor: 0,
            }),
            ..Self::new()
        })
    }

    fn feed_document(&mut self) {
        if self.queue.is_empty()
            && let Some((bytes, from)) = self.document.take()
        {
            let to = (from + 1024).min(bytes.len());
            self.frame(b'I', &bytes[from..to]);
            if to < bytes.len() {
                self.document = Some((bytes, to));
            } else if self.eof {
                self.frame(b'D', b"");
            }
        }
    }

    /// Queues an input frame. False when the program is not reading and
    /// there is no room, or its input was ended.
    pub fn input(&mut self, bytes: &[u8]) -> bool {
        if self.eof
            || self.document.is_some()
            || self.queue.len() + bytes.len() + 3 * (bytes.len() / 1024 + 1) > TYPED_MAX
        {
            return false;
        }
        for part in bytes.chunks(1024) {
            self.frame(b'I', part);
        }
        true
    }

    /// Nothing waits to be sent.
    pub(crate) fn is_empty(&self) -> bool {
        self.queue.is_empty() && self.document.is_none()
    }

    pub(crate) fn answer(&mut self, reply: &[u8]) {
        if reply.is_empty() {
            return;
        }
        if self.input(reply) {
            self.through_reply = self.queue.len();
        } else {
            self.reply_dropped = true;
        }
    }

    pub(crate) fn reply_pending(&self) -> bool {
        self.through_reply != 0
    }

    /// Nonblocking. No progress means wait for the next normal shell tick.
    /// A broken stream cannot safely resume in the middle of a frame.
    pub(crate) fn flush_application<E>(
        &mut self,
        send: impl FnMut(&[u8]) -> Result<usize, E>,
    ) -> bool {
        if !self.send_failed && self.flush(send).is_err() {
            self.send_failed = true;
            self.document = None;
            self.eof = true;
        }
        !self.send_failed
    }

    /// A supervised stream and an interactive application share the
    /// same framing guarantee, including while sending the prelude.
    /// Plain terminal jobs keep their existing best-effort input path.
    pub(crate) fn send_tick(
        &mut self,
        peer: RunPeer,
        application: bool,
        mut send: impl FnMut(&[u8]) -> Result<usize, libos_common::Error>,
    ) -> bool {
        if application || matches!(peer, RunPeer::Supervisor(_)) {
            self.flush_application(|bytes| match send(bytes) {
                Err(libos_common::Error::WouldBlock) => Ok(0),
                Ok(0) | Err(_) => Err(()),
                Ok(n) => Ok(n),
            })
        } else {
            let _ = self.flush(send);
            true
        }
    }

    /// Report only observed conditions. No transcript, escape sequences,
    /// or details from the program are copied to shell history.
    pub(crate) fn application_exit_note(&self, code: i32, presented: bool) -> &'static str {
        if code <= 0 {
            return "";
        }
        if self.send_failed {
            " 端末への入力を送信できませんでした。"
        } else if self.reply_dropped {
            " 端末の問い合わせへの応答をキューに追加できませんでした。"
        } else if self.reply_pending() {
            " 端末の問い合わせへの応答を送信する前に終了しました。"
        } else if !presented {
            " 最初の画面を表示する前に終了しました。"
        } else {
            ""
        }
    }

    /// Queues the end of the input, once.
    pub fn end(&mut self) -> bool {
        if self.document.is_some() || core::mem::replace(&mut self.eof, true) {
            return false;
        }
        self.frame(b'D', b"");
        true
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        let [rh, rl] = (rows as u16).to_be_bytes();
        let [ch, cl] = (cols as u16).to_be_bytes();
        self.frame(b'W', &[rh, rl, ch, cl]);
    }
    pub fn signal(&mut self, signal: i32) {
        // Finish any partially sent frame. A truncated source cannot be
        // compiled because the receiver verifies the confirmed digest.
        if self.document.take().is_some() {
            self.eof = true;
            self.frame(b'D', b"");
        }
        self.frame(b'S', format!("{signal}").as_bytes());
    }

    /// Gives the runner the tool its program asks for panels with
    /// (`lets_ask`), before anything else.
    pub(crate) fn tool(&mut self, text: &str) {
        self.frame(b'T', text.as_bytes());
    }

    /// Asks the runner whether process `pid` is its program's (`Frame::Whose`).
    pub(crate) fn whose(&mut self, pid: u32) {
        self.frame(b'Q', format!("{pid}").as_bytes());
    }

    fn frame(&mut self, kind: u8, body: &[u8]) {
        self.queue.push_back(kind);
        self.queue
            .extend((body.len().min(usize::from(u16::MAX)) as u16).to_be_bytes());
        self.queue.extend(body);
    }

    /// Sends as much as `send` takes.
    pub fn flush<E>(&mut self, mut send: impl FnMut(&[u8]) -> Result<usize, E>) -> Result<(), E> {
        #[cfg(any(debug_assertions, test))]
        if let Some(prefix) = &mut self.prelude {
            if !prefix.flush(&mut send)? {
                return Ok(());
            }
            self.prelude = None;
        }
        loop {
            self.feed_document();
            let (head, _) = self.queue.as_slices();
            if head.is_empty() {
                return Ok(());
            }
            let n = send(head)?;
            if n == 0 {
                return Ok(());
            }
            let sent = n.min(self.queue.len());
            self.through_reply = self.through_reply.saturating_sub(sent);
            self.queue.drain(..sent);
        }
    }
}

impl Default for Typed {
    fn default() -> Self {
        Self::new()
    }
}

/// What a stop does as time goes on: a request to interrupt, one to end,
/// and then a signal the program cannot refuse. Over when the program's end
/// was seen; given up when even the last did not end it.
pub struct Stopping {
    since_ms: u64,
    stage: usize,
}

/// The signals and when after the request each is sent.
const STAGES: [(u64, i32); 6] = [
    (0, 2),
    (800, 15),
    (2_000, 15),
    (3_500, 9),
    (5_000, 9),
    (6_500, 9),
];
const GIVE_UP_MS: u64 = 9_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopMove {
    Wait,
    Signal(i32),
    GiveUp,
}

impl Stopping {
    pub const fn new(now_ms: u64) -> Self {
        Self {
            since_ms: now_ms,
            stage: 0,
        }
    }

    pub fn step(&mut self, now_ms: u64) -> StopMove {
        let spent = now_ms.saturating_sub(self.since_ms);
        match STAGES.get(self.stage) {
            Some((at, signal)) if spent >= *at => {
                self.stage += 1;
                StopMove::Signal(*signal)
            }
            None if spent >= GIVE_UP_MS => StopMove::GiveUp,
            _ => StopMove::Wait,
        }
    }
}

/// `run --emit <tag>`: a copy of the job's output and of its end, written to
/// the serial diagnostic log in lines a host tool reads without the screen
/// (`tools/kagiroi_agent/kagiroi_guest.py`). The terminal shows the job as
/// before. Each line, with its newline, fits one serial write of DisplayOS
/// (256 bytes). That write is not atomic on the serial line: the Kernel's
/// own lines (a process's exit, for one) can land inside it. So every line
/// carries a CRC-32, the end line the SHA-256 and length of the whole, and
/// the caller writes every line twice, the second time a moment later
/// (`run_job::emit_line`); the host keeps the first copy that checks.
///
/// ```text
/// [AGENT][RUN] v1 <tag> pid=<pid> c=<crc32>
/// [AGENT][OUT] v1 <tag> <seq> <crc32 of "<tag> <seq> " and the bytes> <base64 of at most EMIT_FRAME_BYTES>
/// [AGENT][SAID] v1 <tag> <base64 of the words, at most EMIT_NOTE_BYTES> c=<crc32>
/// [AGENT][END] v1 <tag> how=exit|said status=<n>|- code=<n>|- bytes=<n> sent=<n> frames=<n> cut=0|1 sha256=<hex> c=<crc32>
/// [AGENT][REFUSED] v1 <tag> kind=misused|failed why=<base64, at most EMIT_NOTE_BYTES> c=<crc32>
/// ```
///
/// `c=` is the CRC-32 of the line up to the blank before it.
///
/// Output is the wrapper's: the program's standard output and error, in
/// order, as bytes. Past `EMIT_LIMIT` bytes no more `OUT` lines are written
/// (`cut=1`); `bytes` still counts everything. Diagnostic only: no line is a
/// verdict (role=diagnostic_fallback).
pub struct Emit {
    tag: String,
    seq: u32,
    total: u64,
    sent: u64,
    cut: bool,
    hash: sha2::Sha256,
    pending: Vec<u8>,
}

/// Raw bytes in one `OUT` line (192 base64 characters).
pub const EMIT_FRAME_BYTES: usize = 144;
/// The longest tag: letters, digits, `-` and `_`.
pub const EMIT_TAG_MAX: usize = 24;
/// Output copied to the serial log per job.
pub const EMIT_LIMIT: u64 = 4 * 1024 * 1024;
/// A serial line with its newline is one write of at most this many bytes.
pub const EMIT_LINE_MAX: usize = 255;
/// Bytes of words (an end said in words, a refusal) in one line.
pub const EMIT_NOTE_BYTES: usize = 120;

/// `line` with its check: ` c=<CRC-32 of line>`.
fn checked(line: String) -> String {
    let crc = crc32(line.as_bytes());
    format!("{line} c={crc:08x}")
}

impl Emit {
    pub fn new(tag: &str) -> Result<Self, String> {
        if !valid_emit_tag(tag) {
            return Err(format!(
                "--emit の印は英数字と - _ の {EMIT_TAG_MAX} 文字までです"
            ));
        }
        Ok(Self {
            tag: String::from(tag),
            seq: 0,
            total: 0,
            sent: 0,
            cut: false,
            hash: <sha2::Sha256 as sha2::Digest>::new(),
            pending: Vec::new(),
        })
    }

    pub fn tag(&self) -> &str {
        &self.tag
    }

    /// The line for the program's start.
    pub fn started(&self, pid: u32) -> String {
        checked(format!("[AGENT][RUN] v1 {} pid={pid}", self.tag))
    }

    /// Takes output; `line` receives each `OUT` line that became whole.
    pub fn push(&mut self, bytes: &[u8], mut line: impl FnMut(&str)) {
        self.total = self.total.saturating_add(bytes.len() as u64);
        if self.cut {
            return;
        }
        let room = EMIT_LIMIT.saturating_sub(self.sent + self.pending.len() as u64);
        let take = bytes.len().min(usize::try_from(room).unwrap_or(usize::MAX));
        if take < bytes.len() {
            self.cut = true;
        }
        let mut rest = &bytes[..take];
        while !rest.is_empty() {
            let n = (EMIT_FRAME_BYTES - self.pending.len()).min(rest.len());
            self.pending.extend_from_slice(&rest[..n]);
            rest = &rest[n..];
            if self.pending.len() == EMIT_FRAME_BYTES {
                self.frame(&mut line);
            }
        }
    }

    /// Writes what is held as a shorter `OUT` line. Called when no more
    /// output is waiting, so that a program still running (a supervisor
    /// that prints a line and then waits) is seen up to its last byte.
    pub fn flush(&mut self, mut line: impl FnMut(&str)) {
        self.frame(&mut line);
    }

    fn frame(&mut self, line: &mut impl FnMut(&str)) {
        if self.pending.is_empty() {
            return;
        }
        sha2::Digest::update(&mut self.hash, &self.pending);
        let mut covered = format!("{} {} ", self.tag, self.seq).into_bytes();
        covered.extend_from_slice(&self.pending);
        let text = format!(
            "[AGENT][OUT] v1 {} {} {:08x} {}",
            self.tag,
            self.seq,
            crc32(&covered),
            base64(&self.pending)
        );
        self.sent += self.pending.len() as u64;
        self.seq += 1;
        self.pending.clear();
        line(&text);
    }

    /// The last lines: what is left of the output, then the end. `status`
    /// is the shell's status and `code` the wrapper's, when the program
    /// ended by itself; `said` is the words when its end is known only so.
    pub fn end(
        &mut self,
        status: Option<i32>,
        code: Option<i32>,
        said: Option<&str>,
        mut line: impl FnMut(&str),
    ) {
        self.frame(&mut line);
        let digest = sha2::Digest::finalize(core::mem::replace(
            &mut self.hash,
            <sha2::Sha256 as sha2::Digest>::new(),
        ));
        let mut hex = String::with_capacity(64);
        for byte in digest {
            hex.push_str(&format!("{byte:02x}"));
        }
        let number = |value: Option<i32>| value.map_or(String::from("-"), |n| format!("{n}"));
        if let Some(words) = said {
            line(&checked(format!(
                "[AGENT][SAID] v1 {} {}",
                self.tag,
                base64(clip(words.as_bytes()))
            )));
        }
        line(&checked(format!(
            "[AGENT][END] v1 {} how={} status={} code={} bytes={} sent={} frames={} cut={} sha256={hex}",
            self.tag,
            if said.is_some() { "said" } else { "exit" },
            number(status),
            number(code),
            self.total,
            self.sent,
            self.seq,
            u8::from(self.cut),
        )));
    }
}

/// The line for a `run --emit` that started nothing. `misused` is a wrong
/// command line, otherwise the program could not be run.
pub fn emit_refused(tag: &str, misused: bool, why: &str) -> Option<String> {
    valid_emit_tag(tag).then(|| {
        checked(format!(
            "[AGENT][REFUSED] v1 {tag} kind={} why={}",
            if misused { "misused" } else { "failed" },
            base64(clip(why.as_bytes()))
        ))
    })
}

pub fn valid_emit_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= EMIT_TAG_MAX
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// At most `EMIT_NOTE_BYTES`, cut at a character boundary when the bytes
/// are text.
fn clip(bytes: &[u8]) -> &[u8] {
    if bytes.len() <= EMIT_NOTE_BYTES {
        return bytes;
    }
    let mut end = EMIT_NOTE_BYTES;
    while end > 0 && (bytes[end] & 0xc0) == 0x80 {
        end -= 1;
    }
    &bytes[..end]
}

/// CRC-32 (IEEE 802.3, as zlib's `crc32`).
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

/// Standard base64 with padding.
pub fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[(n >> (18 - 6 * i)) as usize & 63]));
            } else {
                out.push('=');
            }
        }
    }
    out
}
