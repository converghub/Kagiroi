//! A small JSON reader over one line of bytes, with no allocation beyond the
//! strings it decodes and no recursion deeper than [`MAX_DEPTH`].
//!
//! It reads values in place: a caller walks an object key by key, decodes
//! the strings and numbers it wants and skips the rest. Every reader returns
//! `None` or `false` on bytes that are not JSON instead of panicking, so a
//! line from another program can be handed to it as it came.
//!
//! Pure code: no statics, no clock, no device. The guest's `codex exec --json`
//! reader and the Codex trail both use it, and host tests include this file.

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

/// Deepest nesting [`JsonCursor::skip_value`] walks before it refuses the
/// value; the top-level value is depth 0.
pub(crate) const MAX_DEPTH: u8 = 32;

pub(crate) struct JsonCursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> JsonCursor<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    /// Byte offset of the next unread byte.
    pub(crate) fn offset(&self) -> usize {
        self.offset
    }

    /// The next byte, without skipping white space.
    pub(crate) fn peek(&self) -> Option<u8> {
        self.bytes.get(self.offset).copied()
    }

    /// Steps over the byte [`Self::peek`] returned.
    pub(crate) fn advance(&mut self) {
        self.offset = self.offset.saturating_add(1).min(self.bytes.len());
    }

    /// Whether every byte has been read.
    pub(crate) fn at_end(&self) -> bool {
        self.offset >= self.bytes.len()
    }

    pub(crate) fn skip_ws(&mut self) {
        while self
            .bytes
            .get(self.offset)
            .is_some_and(|byte| byte.is_ascii_whitespace())
        {
            self.offset += 1;
        }
    }

    pub(crate) fn consume(&mut self, expected: u8) -> bool {
        self.skip_ws();
        if self.bytes.get(self.offset) == Some(&expected) {
            self.offset += 1;
            true
        } else {
            false
        }
    }

    fn consume_exact(&mut self, expected: &[u8]) -> bool {
        if self
            .bytes
            .get(self.offset..self.offset.saturating_add(expected.len()))
            == Some(expected)
        {
            self.offset += expected.len();
            true
        } else {
            false
        }
    }

    fn parse_hex_quad(&mut self) -> Option<u16> {
        let raw = self.bytes.get(self.offset..self.offset.checked_add(4)?)?;
        let mut value = 0u16;
        for byte in raw {
            value = value.checked_mul(16)?;
            value = value.checked_add(match *byte {
                b'0'..=b'9' => u16::from(*byte - b'0'),
                b'a'..=b'f' => u16::from(*byte - b'a' + 10),
                b'A'..=b'F' => u16::from(*byte - b'A' + 10),
                _ => return None,
            })?;
        }
        self.offset += 4;
        Some(value)
    }

    fn push_unicode_escape(&mut self, decoded: &mut Vec<u8>) -> Option<()> {
        let first = self.parse_hex_quad()?;
        let scalar = if (0xd800..=0xdbff).contains(&first) {
            if !self.consume_exact(b"\\u") {
                return None;
            }
            let second = self.parse_hex_quad()?;
            if !(0xdc00..=0xdfff).contains(&second) {
                return None;
            }
            0x1_0000 + ((u32::from(first) - 0xd800) << 10) + (u32::from(second) - 0xdc00)
        } else if (0xdc00..=0xdfff).contains(&first) {
            return None;
        } else {
            u32::from(first)
        };
        let value = core::char::from_u32(scalar)?;
        let mut encoded = [0u8; 4];
        decoded.extend_from_slice(value.encode_utf8(&mut encoded).as_bytes());
        Some(())
    }

    /// Decodes one string: escapes, surrogate pairs, UTF-8 checked. Raw
    /// control characters, lone surrogates and unknown escapes are refused.
    pub(crate) fn parse_string(&mut self) -> Option<String> {
        self.skip_ws();
        if self.bytes.get(self.offset) != Some(&b'"') {
            return None;
        }
        self.offset += 1;
        let mut decoded = Vec::new();
        while let Some(&byte) = self.bytes.get(self.offset) {
            self.offset += 1;
            match byte {
                b'"' => return String::from_utf8(decoded).ok(),
                b'\\' => {
                    let escaped = *self.bytes.get(self.offset)?;
                    self.offset += 1;
                    match escaped {
                        b'"' | b'\\' | b'/' => decoded.push(escaped),
                        b'b' => decoded.push(0x08),
                        b'f' => decoded.push(0x0c),
                        b'n' => decoded.push(b'\n'),
                        b'r' => decoded.push(b'\r'),
                        b't' => decoded.push(b'\t'),
                        b'u' => self.push_unicode_escape(&mut decoded)?,
                        _ => return None,
                    }
                }
                0x00..=0x1f => return None,
                _ => decoded.push(byte),
            }
        }
        None
    }

    pub(crate) fn skip_number(&mut self) -> bool {
        let start = self.offset;
        if self.bytes.get(self.offset) == Some(&b'-') {
            self.offset += 1;
        }
        match self.bytes.get(self.offset) {
            Some(b'0') => self.offset += 1,
            Some(b'1'..=b'9') => {
                self.offset += 1;
                while self.bytes.get(self.offset).is_some_and(u8::is_ascii_digit) {
                    self.offset += 1;
                }
            }
            _ => return false,
        }
        if self.bytes.get(self.offset) == Some(&b'.') {
            self.offset += 1;
            let fraction_start = self.offset;
            while self.bytes.get(self.offset).is_some_and(u8::is_ascii_digit) {
                self.offset += 1;
            }
            if self.offset == fraction_start {
                return false;
            }
        }
        if self
            .bytes
            .get(self.offset)
            .is_some_and(|byte| matches!(*byte, b'e' | b'E'))
        {
            self.offset += 1;
            if self
                .bytes
                .get(self.offset)
                .is_some_and(|byte| matches!(*byte, b'+' | b'-'))
            {
                self.offset += 1;
            }
            let exponent_start = self.offset;
            while self.bytes.get(self.offset).is_some_and(u8::is_ascii_digit) {
                self.offset += 1;
            }
            if self.offset == exponent_start {
                return false;
            }
        }
        self.offset > start
    }

    /// Reads one JSON number that is a whole number fitting `i64`. A
    /// fraction, an exponent or an overflow is `None`.
    pub(crate) fn parse_i64(&mut self) -> Option<i64> {
        self.skip_ws();
        let start = self.offset;
        if !self.skip_number() {
            return None;
        }
        let raw = self.bytes.get(start..self.offset)?;
        let (negative, digits) = match raw.split_first() {
            Some((b'-', rest)) => (true, rest),
            _ => (false, raw),
        };
        let mut value = 0i64;
        for digit in digits {
            if !digit.is_ascii_digit() {
                return None;
            }
            let digit = i64::from(*digit - b'0');
            value = value.checked_mul(10)?;
            value = if negative {
                value.checked_sub(digit)?
            } else {
                value.checked_add(digit)?
            };
        }
        Some(value)
    }

    /// Steps over one value of any kind. Refuses bytes that are not JSON and
    /// nesting deeper than [`MAX_DEPTH`], where `depth` is that of the value.
    pub(crate) fn skip_value(&mut self, depth: u8) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        self.skip_ws();
        match self.bytes.get(self.offset).copied() {
            Some(b'"') => self.parse_string().is_some(),
            Some(b'{') => {
                self.offset += 1;
                self.skip_ws();
                if self.bytes.get(self.offset) == Some(&b'}') {
                    self.offset += 1;
                    return true;
                }
                loop {
                    if self.parse_string().is_none()
                        || !self.consume(b':')
                        || !self.skip_value(depth + 1)
                    {
                        return false;
                    }
                    self.skip_ws();
                    match self.bytes.get(self.offset) {
                        Some(b',') => self.offset += 1,
                        Some(b'}') => {
                            self.offset += 1;
                            return true;
                        }
                        _ => return false,
                    }
                }
            }
            Some(b'[') => {
                self.offset += 1;
                self.skip_ws();
                if self.bytes.get(self.offset) == Some(&b']') {
                    self.offset += 1;
                    return true;
                }
                loop {
                    if !self.skip_value(depth + 1) {
                        return false;
                    }
                    self.skip_ws();
                    match self.bytes.get(self.offset) {
                        Some(b',') => self.offset += 1,
                        Some(b']') => {
                            self.offset += 1;
                            return true;
                        }
                        _ => return false,
                    }
                }
            }
            Some(b't') => self.consume_exact(b"true"),
            Some(b'f') => self.consume_exact(b"false"),
            Some(b'n') => self.consume_exact(b"null"),
            Some(b'-' | b'0'..=b'9') => self.skip_number(),
            _ => false,
        }
    }
}
