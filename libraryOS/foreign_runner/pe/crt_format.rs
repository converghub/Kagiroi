//! A byte-oriented subset of UCRT printf. Windows x64 va_list points to
//! eight-byte slots in guest memory, including promoted integer arguments.
//! Parse and render the entire result before touching either destination.
//! No variadic argument is ever a destination, even for modified forms of %n.
use super::*;

const SIZE: &str = "UCRT formatted output exceeds 64 KiB";
const WIDTH: &str = "UCRT format width or precision exceeds 65536";
const INVALID: &str = "invalid or unsupported UCRT format";

struct Scanner<'a> {
    rest: &'a [u8],
    args: u64,
}

#[derive(Default)]
struct Field {
    width: usize,
    precision: Option<usize>,
    left: bool,
    plus: bool,
    blank: bool,
    zero: bool,
    alternate: bool,
}

impl Scanner<'_> {
    fn take(&mut self, token: &[u8]) -> bool {
        if let Some(rest) = self.rest.strip_prefix(token) {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn argument(&mut self, rt: &mut crt::Runtime) -> Result<u64> {
        check(
            self.args != 0 && self.args.is_multiple_of(8),
            "invalid UCRT va_list",
        )?;
        rt.charge(8)?;
        let value = qword(self.args)?;
        self.args += 8;
        Ok(value)
    }

    fn number(&mut self) -> Result<usize> {
        let mut n = 0;
        while let Some((&byte, rest)) = self.rest.split_first() {
            if !byte.is_ascii_digit() {
                break;
            }
            n = n * 10 + usize::from(byte - b'0');
            check(n <= LIMIT, WIDTH)?;
            self.rest = rest;
        }
        Ok(n)
    }

    fn field(&mut self, rt: &mut crt::Runtime) -> Result<Field> {
        let mut f = Field::default();
        while let Some((&byte, rest)) = self.rest.split_first() {
            match byte {
                b'-' => f.left = true,
                b'+' => f.plus = true,
                b' ' => f.blank = true,
                b'0' => f.zero = true,
                b'#' => f.alternate = true,
                _ => break,
            }
            self.rest = rest;
        }
        f.width = if self.take(b"*") {
            let width = self.argument(rt)? as i32;
            f.left |= width < 0;
            width.unsigned_abs() as usize
        } else {
            self.number()?
        };
        if self.take(b".") {
            f.precision = if self.take(b"*") {
                let n = self.argument(rt)? as i32;
                (n >= 0).then_some(n as usize)
            } else {
                Some(self.number()?)
            };
        }
        check(f.width <= LIMIT && f.precision.unwrap_or(0) <= LIMIT, WIDTH)?;
        Ok(f)
    }

    // LLP64: long remains 32-bit. Pointer-sized and long long types use
    // all eight bytes. Default int and char/short arguments use low bits.
    fn bits(&mut self) -> Option<u32> {
        if self.take(b"hh") {
            Some(8)
        } else if self.take(b"h") {
            Some(16)
        } else if self.take(b"ll")
            || self.take(b"I64")
            || self.take(b"z")
            || self.take(b"t")
            || self.take(b"j")
        {
            Some(64)
        } else if self.take(b"l") || self.take(b"I32") {
            Some(32)
        } else if self.take(b"I") {
            Some(64)
        } else {
            None
        }
    }

    fn render(mut self, rt: &mut crt::Runtime) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        while !self.rest.is_empty() {
            let n = self
                .rest
                .iter()
                .position(|&b| b == b'%')
                .unwrap_or(self.rest.len());
            check(n <= LIMIT - out.len(), SIZE)?;
            out.extend_from_slice(&self.rest[..n]);
            self.rest = &self.rest[n..];
            if !self.take(b"%") {
                break;
            }
            if self.take(b"%") {
                check(out.len() < LIMIT, SIZE)?;
                out.push(b'%');
                continue;
            }
            let field = self.field(rt)?;
            let bits = self.bits();
            let (&kind, rest) = self.rest.split_first().ok_or(INVALID)?;
            self.rest = rest;
            match kind {
                b'd' | b'i' | b'u' | b'x' | b'X' | b'o' => {
                    field.integer(&mut out, kind, self.argument(rt)?, bits.unwrap_or(32))?;
                }
                b'c' | b's' if bits.is_none() && !field.zero => {
                    let arg = self.argument(rt)?;
                    if kind == b'c' {
                        field.append(&mut out, b"", 0, &[arg as u8])?;
                    } else if arg == 0 {
                        let n = field.precision.unwrap_or(6).min(6);
                        field.append(&mut out, b"", 0, &b"(null)"[..n])?;
                    } else {
                        let s = rt.c_string(arg, field.precision.map(|n| n as u64))?;
                        field.append(&mut out, b"", 0, &s)?;
                    }
                }
                b'n' => return Err("UCRT %n is disabled".into()),
                _ => return Err(INVALID.into()),
            }
        }
        rt.charge(out.len() as u64)?;
        Ok(out)
    }
}

impl Field {
    fn append(&self, out: &mut Vec<u8>, prefix: &[u8], zeros: usize, bytes: &[u8]) -> Result<()> {
        let n = prefix.len() + zeros + bytes.len();
        let spaces = self.width.saturating_sub(n);
        check(n + spaces <= LIMIT - out.len(), SIZE)?;
        if !self.left {
            out.resize(out.len() + spaces, b' ');
        }
        out.extend_from_slice(prefix);
        out.resize(out.len() + zeros, b'0');
        out.extend_from_slice(bytes);
        if self.left {
            out.resize(out.len() + spaces, b' ');
        }
        Ok(())
    }

    fn integer(&self, out: &mut Vec<u8>, kind: u8, value: u64, bits: u32) -> Result<()> {
        let shift = 64 - bits;
        let signed = matches!(kind, b'd' | b'i');
        let number = ((value << shift) as i64) >> shift;
        let mut magnitude = if signed {
            number.unsigned_abs()
        } else {
            (value << shift) >> shift
        };
        let radix = match kind {
            b'o' => 8,
            b'x' | b'X' => 16,
            _ => 10,
        };
        let prefix: &[u8] = match kind {
            _ if signed && number < 0 => b"-",
            _ if signed && self.plus => b"+",
            _ if signed && self.blank => b" ",
            b'x' if self.alternate && magnitude != 0 => b"0x",
            b'X' if self.alternate && magnitude != 0 => b"0X",
            _ => b"",
        };

        let alphabet = if kind == b'X' {
            b"0123456789ABCDEF"
        } else {
            b"0123456789abcdef"
        };
        let mut digits = [0; 22]; // 64 bits in octal
        let mut first = digits.len();
        while magnitude != 0 {
            first -= 1;
            digits[first] = alphabet[(magnitude % radix) as usize];
            magnitude /= radix;
        }
        let bytes = &digits[first..];
        let mut min = self.precision.unwrap_or(1);
        if self.alternate && kind == b'o' {
            min = min.max(bytes.len() + 1);
        }
        if self.zero && !self.left && self.precision.is_none() {
            min = min.max(self.width.saturating_sub(prefix.len()));
        }
        self.append(out, prefix, min.saturating_sub(bytes.len()), bytes)
    }
}

impl Windows {
    pub(super) fn crt_format(&mut self, io: &mut Console, name: &str, sp: u64) -> Result<u64> {
        // The default MinGW options (wide-specifier compatibility, standard
        // rounding) do not affect the supported narrow integer conversions.
        const DEFAULTS: u64 = 0x04 | 0x20;
        const LEGACY_SNPRINTF: u64 = 0x01;
        const STANDARD_SNPRINTF: u64 = 0x02;
        let options = cpu::reg(1) & !DEFAULTS;
        let dest = cpu::reg(2);
        let (format, args, stream) = if name == "__stdio_common_vfprintf" {
            check(
                options == 0 && self.runtime.valid_locale(cpu::reg(9)),
                "unsupported UCRT printf options or locale",
            )?;
            (
                pointer(8)?,
                qword(sp + 40)?,
                Some(self.runtime.stream(dest)?),
            )
        } else {
            let count = cpu::reg(8);
            check(
                (options == STANDARD_SNPRINTF
                    || (cfg!(feature = "kapp") && options == LEGACY_SNPRINTF))
                    && self.runtime.valid_locale(qword(sp + 40)?),
                "unsupported UCRT snprintf options or locale",
            )?;
            // Always require a bounded count. Never honor the sentinel
            // count used by unbounded sprintf.
            check(
                count <= LIMIT as u64 + 1 && (dest != 0 || count == 0),
                "invalid UCRT snprintf buffer or count",
            )?;
            (pointer(9)?, qword(sp + 48)?, None)
        };
        let fmt = self.runtime.c_string(format, None)?;
        let mut bytes = Scanner { rest: &fmt, args }.render(&mut self.runtime)?;
        let len = bytes.len() as u64;
        if let Some(fd) = stream {
            self.crt_output(io, fd, &bytes)?;
        } else if options == LEGACY_SNPRINTF {
            // _snprintf may fill the entire buffer without a terminator.
            // An exact fit succeeds, a truncated result reports -1.
            let count = cpu::reg(8);
            if len < count {
                bytes.push(0);
            } else {
                bytes.truncate(count as usize);
            }
            if count != 0 {
                write(dest, &bytes)?;
            }
            if len > count && dest != 0 {
                return Ok(u64::MAX);
            }
        } else if cpu::reg(8) != 0 {
            bytes.truncate(cpu::reg(8) as usize - 1);
            bytes.push(0);
            write(dest, &bytes)?;
        }
        Ok(len)
    }
}
