//! Narrow, classic C locale integer input for Windows libc++ num_get.
//! The source, optional end pointer and errno belong to this guest.
use super::*;

const EINVAL: u32 = 22;
const ERANGE: u32 = 34;

impl crt::Runtime {
    pub(super) fn integer64(&mut self, signed: bool) -> Result<u64> {
        let source = cpu::reg(1);
        let end = cpu::reg(2);
        let mut base = cpu::reg(8) as u32;
        check(self.valid_locale(cpu::reg(9)), "invalid UCRT C locale")?;
        if source == 0 || (base != 0 && !(2..=36).contains(&base)) {
            if end != 0 {
                store(end, source)?;
            }
            write(self.base + crt::ERRNO, &EINVAL.to_le_bytes())?;
            return Ok(0);
        }

        let bytes = self.c_string(source, None)?;
        let at = |i: usize| bytes.get(i).copied().unwrap_or(0);
        let mut i = 0;
        while matches!(at(i), b' ' | b'\t'..=b'\r') {
            i += 1;
        }
        let negative = at(i) == b'-';
        if negative || at(i) == b'+' {
            i += 1;
        }
        // The leading zero of "0x" remains a digit if no hex digit follows.
        if matches!(base, 0 | 16)
            && at(i) == b'0'
            && matches!(at(i + 1), b'x' | b'X')
            && at(i + 2).is_ascii_hexdigit()
        {
            base = 16;
            i += 2;
        } else if base == 0 {
            base = if at(i) == b'0' { 8 } else { 10 };
        }

        let first = i;
        let limit = if signed {
            i64::MAX as u64 + u64::from(negative)
        } else {
            u64::MAX
        };
        let radix = u64::from(base);
        let cutoff = limit / radix;
        let last = limit % radix;
        let mut value = 0;
        let mut overflow = false;
        // Continue past overflow so endptr skips every valid digit.
        while let Some(digit) = char::from(at(i)).to_digit(base) {
            let digit = u64::from(digit);
            if value > cutoff || (value == cutoff && digit > last) {
                value = limit;
                overflow = true;
            } else {
                value = value * radix + digit;
            }
            i += 1;
        }
        if end != 0 {
            // No conversion points to the original input, even after whitespace.
            store(
                end,
                if first == i {
                    source
                } else {
                    source + i as u64
                },
            )?;
        }
        if overflow {
            write(self.base + crt::ERRNO, &ERANGE.to_le_bytes())?;
        }
        if negative && (signed || !overflow) {
            value = value.wrapping_neg();
        }
        Ok(value)
    }
}
