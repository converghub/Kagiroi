//! The private Windows console has UTF-8 byte streams and no line editing,
//! echo, input events or VT processing. Its W APIs count UTF-16 code units.
//! They share each byte cursor and the combined output cap with file I/O.
use super::*;

const UTF8: u32 = 65001;
const INVALID_HANDLE: u32 = 6;
const INVALID_PARAMETER: u32 = 87;
const SMALL_BUFFER: u32 = 122;
const INVALID_FLAGS: u32 = 1004;
pub(super) const INVALID_TEXT: u32 = 1113;

#[derive(Default)]
pub(super) struct Stream {
    incoming: Option<u16>,
    outgoing: [Option<u16>; 2],
    work: usize,
}

impl Stream {
    pub(super) fn split(&self, fd: u32) -> bool {
        match fd {
            0 => self.incoming.is_some(),
            1 | 2 => self.outgoing[fd as usize - 1].is_some(),
            _ => false,
        }
    }

    // The instruction meter alone does not cover repeated, large buffer
    // size queries or failed conversions. Bound their total source bytes.
    fn charge(&mut self, bytes: usize) -> Result<()> {
        self.work += bytes;
        check(
            self.work <= 32 * 1024 * 1024,
            "Unicode conversion work limit (32 MiB)",
        )
    }

    fn source(&mut self, address: u64, count: i32, width: usize) -> Result<Vec<u8>> {
        if count != -1 {
            check(
                (1..=LIMIT as i32).contains(&count),
                "Unicode conversion exceeds 65536 units",
            )?;
            let size = count as usize * width;
            self.charge(size)?;
            let mut bytes = vec![0; size];
            read(address, &mut bytes)?;
            return Ok(bytes);
        }
        // NUL-terminated forms include the terminator. A NUL at the end of
        // a mapping must not require the following page to be present.
        let mut bytes = Vec::new();
        let mut buffer = [0; 256];
        while bytes.len() < width * LIMIT {
            let addr = address + bytes.len() as u64;
            let page = (PAGE - addr % PAGE) as usize;
            let size = width * (page / width).max(1);
            let n = size.min(buffer.len()).min(width * LIMIT - bytes.len());
            read(addr, &mut buffer[..n])?;
            let end = buffer[..n]
                .chunks_exact(width)
                .position(|unit| unit.iter().all(|b| *b == 0));
            let taken = end.map_or(n, |i| (i + 1) * width);
            self.charge(taken)?;
            bytes.extend_from_slice(&buffer[..taken]);
            if end.is_some() {
                return Ok(bytes);
            }
        }
        Err("unterminated Unicode string within 65536 units".into())
    }
}

fn units(bytes: &[u8]) -> impl Iterator<Item = u16> + '_ {
    bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn transcode(input: &[u8], to_wide: bool, strict: bool) -> Option<Vec<u8>> {
    if to_wide {
        let text = if strict {
            std::borrow::Cow::Borrowed(std::str::from_utf8(input).ok()?)
        } else {
            String::from_utf8_lossy(input)
        };
        Some(text.encode_utf16().flat_map(u16::to_le_bytes).collect())
    } else {
        let mut text = String::new();
        for ch in char::decode_utf16(units(input)) {
            match ch {
                Ok(c) => text.push(c),
                Err(_) if strict => return None,
                Err(_) => text.push(char::REPLACEMENT_CHARACTER),
            }
        }
        Some(text.into_bytes())
    }
}

// Decode just one scalar. Checking the whole remaining buffer on each
// one-unit ReadConsoleW call would make long input quadratic.
fn scalar(input: &[u8]) -> Option<char> {
    let width = match *input.first()? {
        0..=0x7f => 1,
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return None,
    };
    std::str::from_utf8(input.get(..width)?)
        .ok()?
        .chars()
        .next()
}

impl Windows {
    pub(super) fn mode(&mut self, api: Api, sp: u64, fd: u32) -> Result<Action> {
        match api {
            Api::GetCP => return self.complete(sp, u64::from(UTF8)),
            Api::SetCP => {
                return if cpu::reg(1) as u32 == UTF8 {
                    self.complete(sp, 1)
                } else {
                    self.fail(sp, INVALID_PARAMETER)
                };
            }
            _ => (),
        }
        if fd > 2 || cpu::reg(1) != u64::from(FIRST + fd) {
            return self.fail(sp, INVALID_HANDLE);
        }
        if matches!(api, Api::ConsoleMode) {
            let dst = pointer(2)?;
            if dst == 0 {
                return self.fail(sp, INVALID_PARAMETER);
            }
            write(dst, &0u32.to_le_bytes())?;
        } else if cpu::reg(2) as u32 != 0 {
            return self.fail(sp, INVALID_PARAMETER);
        }
        self.complete(sp, 1)
    }

    pub(super) fn convert(&mut self, api: Api, sp: u64) -> Result<Action> {
        let to_wide = matches!(api, Api::ToWide);
        let flags = cpu::reg(2) as u32;
        let src = pointer(8)?;
        let count = cpu::reg(9) as i32;
        let dst = qword(sp + 40)?;
        let capacity = qword(sp + 48)? as i32;
        if cpu::reg(1) as u32 != UTF8
            || count == 0
            || count < -1
            || capacity < 0
            || src == 0
            || src == dst
            || (!to_wide && (qword(sp + 56)? != 0 || qword(sp + 64)? != 0))
        {
            return self.fail(sp, INVALID_PARAMETER);
        }
        // MB_ERR_INVALID_CHARS and WC_ERR_INVALID_CHARS respectively.
        let strict = if to_wide { 8 } else { 0x80 };
        if flags != 0 && flags != strict {
            return self.fail(sp, INVALID_FLAGS);
        }
        let input = self.text.source(src, count, if to_wide { 1 } else { 2 })?;
        let Some(bytes) = transcode(&input, to_wide, flags != 0) else {
            return self.fail(sp, INVALID_TEXT);
        };
        let needed = bytes.len() / if to_wide { 2 } else { 1 };
        if capacity != 0 {
            if dst == 0 || (capacity as usize) < needed {
                return self.fail(sp, SMALL_BUFFER);
            }
            write(dst, &bytes)?;
        }
        self.complete(sp, needed as u64)
    }

    pub(super) fn wide_io(
        &mut self,
        io: &mut Console,
        api: Api,
        sp: u64,
        fd: u32,
    ) -> Result<Action> {
        let sending = matches!(api, Api::WriteWide);
        if fd > 2 || (fd != 0) != sending || cpu::reg(1) != u64::from(FIRST + fd) {
            return self.fail(sp, INVALID_HANDLE);
        }
        let ptr = pointer(2)?;
        let count = cpu::reg(8) as u32 as usize;
        let result = pointer(9)?;
        // No reserved flags, asynchronous operations or input event control.
        if qword(sp + 40)? != 0 || (ptr == 0 && count != 0) || (!sending && result == 0) {
            return self.fail(sp, INVALID_PARAMETER);
        }
        if sending {
            check(count <= LIMIT, "output exceeds 64 KiB")?;
            self.text.charge(count * 2)?;
            let mut input = vec![0; count * 2];
            read(ptr, &mut input)?;
            let slot = fd as usize - 1;
            let mut value: Vec<_> = self.text.outgoing[slot]
                .into_iter()
                .chain(units(&input))
                .collect();
            // Hold one trailing high surrogate across calls on this handle.
            // Never join a pair across stdout, stderr or different launches.
            let high = if matches!(value.last().copied(), Some(0xd800..=0xdbff)) {
                value.pop()
            } else {
                None
            };
            let Ok(text) = String::from_utf16(&value) else {
                return self.fail(sp, INVALID_TEXT);
            };
            let out = &mut io.output;
            check(
                text.len() <= LIMIT - out.stdout.len() - out.stderr.len(),
                "output exceeds 64 KiB",
            )?;
            if result != 0 {
                write(result, &(count as u32).to_le_bytes())?;
            }
            let target = if fd == 1 {
                &mut out.stdout
            } else {
                &mut out.stderr
            };
            target.extend_from_slice(text.as_bytes());
            self.text.outgoing[slot] = high;
        } else {
            let mut cursor = io.cursor;
            let mut pending = self.text.incoming;
            let mut bytes = Vec::new();
            while bytes.len() / 2 < count {
                if let Some(low) = pending.take() {
                    bytes.extend_from_slice(&low.to_le_bytes());
                    continue;
                }
                if cursor == io.input.len() {
                    break;
                }
                let Some(ch) = scalar(&io.input[cursor..]) else {
                    // A byte reader may have stopped inside a UTF-8 sequence.
                    // Let it finish instead of discarding or replaying bytes.
                    if bytes.is_empty() {
                        return self.fail(sp, INVALID_TEXT);
                    }
                    break;
                };
                let mut pair = [0; 2];
                let encoded = ch.encode_utf16(&mut pair);
                let room = count - bytes.len() / 2;
                if encoded.len() > room {
                    if !bytes.is_empty() {
                        break;
                    }
                    pending = Some(encoded[1]);
                }
                for unit in encoded.iter().take(room) {
                    bytes.extend_from_slice(&unit.to_le_bytes());
                }
                cursor += ch.len_utf8();
            }
            write(ptr, &bytes)?;
            write(result, &((bytes.len() / 2) as u32).to_le_bytes())?;
            self.text.incoming = pending;
            io.cursor = cursor;
        }
        self.complete(sp, 1)
    }
}
