//! Process-local literal arguments. The ABI uses UTF-8 for narrow strings
//! and UTF-16LE for wide ones. Quoting is needed only for GetCommandLine;
//! the CRT arrays never pass through a parser or a shell.
use super::*;

pub(super) const ARGC: u64 = 0;
pub(super) const ARGV: u64 = 8;
pub(super) const ENV: u64 = 16;
pub(super) const WARGV: u64 = 40;
pub(super) const WENV: u64 = 48;
const PROGRAM: &str = "program.exe";
// The C locale's last 16-byte handle ends at 0xa00. Both pointer vectors,
// including program name and trailing NULL, fit in the rest of this page.
const TABLE: u64 = 0xa00;
const VECTOR: u64 = 8 * (MAX_ARGS + 2) as u64;
const TEXT: u64 = TABLE + 2 * VECTOR;

// In a quoted CRT argument, backslashes before a quote are doubled, plus
// one to escape a literal quote. This includes the closing delimiter.
fn command_line(args: &[&str]) -> String {
    let mut line = PROGRAM.to_owned();
    for arg in args {
        line.push(' ');
        if !arg.is_empty() && !arg.contains([' ', '\t', '"', '\r', '\n']) {
            line.push_str(arg);
            continue;
        }
        line.push('"');
        let mut slashes = 0;
        for ch in arg.chars() {
            if ch == '\\' {
                slashes += 1;
                continue;
            }
            if ch == '"' {
                slashes = 2 * slashes + 1;
            }
            line.extend(std::iter::repeat_n('\\', slashes));
            line.push(ch);
            slashes = 0;
        }
        line.extend(std::iter::repeat_n('\\', 2 * slashes));
        line.push('"');
    }
    line
}

pub(super) struct Arguments {
    text: Vec<u8>,
    offsets: [Vec<u64>; 2],
    command: [u64; 2],
    pub(super) pages: u64,
}

impl Arguments {
    // Session::load has checked the shared argument and byte budgets.
    pub(super) fn new(args: &[&str]) -> Result<Self> {
        let line = command_line(args);
        let mut text = Vec::new();
        let mut offsets = [Vec::new(), Vec::new()];
        let mut command = [0; 2];
        for i in 0..2 {
            if !text.len().is_multiple_of(2) {
                text.push(0);
            }
            let mut append = |s: &str| {
                let offset = TEXT + text.len() as u64;
                if i == 0 {
                    text.extend_from_slice(s.as_bytes());
                    text.push(0);
                } else {
                    for unit in s.encode_utf16().chain([0]) {
                        text.extend_from_slice(&unit.to_le_bytes());
                    }
                }
                offset
            };
            offsets[i].push(append(PROGRAM));
            for arg in args {
                offsets[i].push(append(arg));
            }
            command[i] = append(&line);
        }
        let pages = page_size(TEXT + text.len() as u64)?;
        Ok(Self {
            text,
            offsets,
            command,
            pages,
        })
    }

    #[cfg(feature = "kapp")]
    pub(super) fn wide_line_bytes(&self) -> Result<u16> {
        // The UTF-16 line and its terminator are the final item in text.
        let bytes = TEXT + self.text.len() as u64 - self.command[1] - 2;
        check(
            bytes <= u16::MAX as u64 - 2,
            "command line exceeds UNICODE_STRING",
        )?;
        Ok(bytes as u16)
    }

    pub(super) fn install(&self, base: u64) -> Result<()> {
        write(base + TEXT, &self.text)?;
        for (i, entries) in self.offsets.iter().enumerate() {
            let vector = base + TABLE + i as u64 * VECTOR;
            for (j, offset) in entries.iter().enumerate() {
                store(vector + 8 * j as u64, base + offset)?;
            }
            store(vector + 8 * entries.len() as u64, 0)?;
        }
        self.configure(base, true)?;
        environment(base, false)?;
        environment(base, true)
    }

    pub(super) fn configure(&self, base: u64, enabled: bool) -> Result<()> {
        let count = self.offsets[0].len() as u64;
        // With no filesystem to enumerate, wildcard arguments remain literal.
        // Disabling argv selects the already allocated trailing null slot.
        let vector = base + TABLE + if enabled { 0 } else { 8 * count };
        store(base + ARGC, if enabled { count } else { 0 })?;
        store(base + ARGV, vector)?;
        store(base + WARGV, vector + VECTOR)
    }

    pub(super) fn line(&self, base: u64, wide: bool) -> u64 {
        base + self.command[usize::from(wide)]
    }
}

// No name, directory, command or variable from the host environment.
pub(super) fn environment(base: u64, wide: bool) -> Result<()> {
    let (slot, empty) = if wide { (WENV, 0x58) } else { (ENV, 0x50) };
    store(base + slot, base + empty)?;
    store(base + empty, 0)
}
