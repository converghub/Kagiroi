//! The classic C locale used by narrow Windows libc++ streams. UTF-8 text
//! passes through the streams byte-for-byte. Only ASCII bytes are classified.
//! All guest-visible pointers refer to the private UCRT page, after FILE[3].
//! No request consults or changes the host's locale.
use super::*;

pub(super) const NAMES: &[&str] = &[
    "___lc_codepage_func",
    "___mb_cur_max_func",
    "__pctype_func",
    "_configthreadlocale",
    "_create_locale",
    "_free_locale",
    "localeconv",
    "setlocale",
];

const CTYPE: u64 = 0x300;
const INFO: u64 = 0x500;
const NAME: u64 = 0x510;
const DOT: u64 = 0x518;
const CONV: u64 = 0x520;
const HANDLES: u64 = 0x600;
const INVALID: &str = "invalid UCRT C locale";

#[derive(Default)]
pub(super) struct Locale {
    ready: bool,
    per_thread: bool,
    live: u64,
}

// Win64 UCRT corecrt_wctype.h masks. Non-ASCII bytes and EOF have no
// classification in this single-byte locale.
fn classify(byte: u8) -> u16 {
    match byte {
        b'A'..=b'F' => 0x101 | 0x80,
        b'G'..=b'Z' => 0x101,
        b'a'..=b'f' => 0x102 | 0x80,
        b'g'..=b'z' => 0x102,
        b'0'..=b'9' => 0x04 | 0x80,
        b' ' => 0x08 | 0x40,
        b'\t'..=b'\r' => 0x08 | 0x20,
        _ if byte.is_ascii_control() => 0x20,
        _ if byte.is_ascii_punctuation() => 0x10,
        _ => 0,
    }
}

impl crt::Runtime {
    fn init_locale(&mut self) -> Result<()> {
        if self.locale.ready {
            return Ok(());
        }
        let base = self.base;
        let mut table = [0; 512];
        for byte in 0..=u8::MAX {
            let at = 2 * byte as usize;
            table[at..at + 2].copy_from_slice(&classify(byte).to_le_bytes());
        }
        write(base + CTYPE, &table)?;
        // threadlocinfo under _UCRT: pctype pointer, MB_CUR_MAX=1 and
        // lc_codepage=0. The zero entry before the table represents EOF.
        store(base + INFO, base + CTYPE)?;
        store(base + INFO + 8, 1)?;
        write(base + NAME, b"C\0")?;
        write(base + DOT, b".\0\0\0")?;
        // Win64 lconv: ten narrow pointers, eight signed char fields with
        // CHAR_MAX for unsupported money formats, then eight wide pointers.
        for (offset, count) in [(0, 10), (88, 8)] {
            for i in 0..count {
                let value = base + DOT + if i == 0 { 0 } else { 2 };
                store(base + CONV + offset + i * 8, value)?;
            }
        }
        write(base + CONV + 80, &[127; 8])?;
        self.locale.ready = true;
        Ok(())
    }

    fn handle_bit(&self, addr: u64) -> Option<u64> {
        let relative = addr.checked_sub(self.base + HANDLES)?;
        if !relative.is_multiple_of(16) || relative >= 64 * 16 {
            return None;
        }
        let bit = 1u64 << (relative / 16);
        (self.locale.live & bit != 0).then_some(bit)
    }

    pub(super) fn valid_locale(&self, addr: u64) -> bool {
        addr == 0 || self.handle_bit(addr).is_some()
    }

    // libc++ queries the classic codecvt facet during stream initialization
    // and resets it when flushing. The C locale is stateless: one unsigned
    // byte maps to the same wchar_t, not to a partial UTF-8 sequence.
    pub(super) fn single_byte(&self, name: &str, sp: u64) -> Result<u64> {
        const EILSEQ: u32 = 42;
        let a = cpu::reg(1);
        let b = cpu::reg(2);
        let c = cpu::reg(8);
        if name == "_mbtowc_l" {
            check(self.valid_locale(cpu::reg(9)), INVALID)?;
            if b == 0 {
                return Ok(0); // stateless encoding query
            }
            if c == 0 {
                write(self.base + crt::ERRNO, &EILSEQ.to_le_bytes())?;
                return Ok(u64::MAX);
            }
            let mut byte = [0; 1];
            read(b, &mut byte)?;
            if a != 0 {
                write(a, &u16::from(byte[0]).to_le_bytes())?;
            }
            return Ok(u64::from(byte[0] != 0));
        }
        let secure = name == "wcrtomb_s";
        let (dest, value, state) = if secure {
            check((b == 0) == (c == 0), "invalid UCRT wcrtomb_s buffer")?;
            (b, cpu::reg(9) as u16, qword(sp + 40)?)
        } else {
            (a, b as u16, c)
        };
        check(
            state == 0 || qword(state)? == 0,
            "non-initial UCRT multibyte state",
        )?;
        let error = dest != 0 && value > u16::from(u8::MAX);
        if error {
            write(self.base + crt::ERRNO, &EILSEQ.to_le_bytes())?;
        } else if dest != 0 {
            write(dest, &[value as u8])?;
        }
        let n = if error { u64::MAX } else { 1 };
        if !secure {
            return Ok(n);
        }
        if a != 0 {
            store(a, n)?;
        }
        Ok(if error { u64::from(EILSEQ) } else { 0 })
    }

    pub(super) fn locale_call(&mut self, name: &str) -> Result<u64> {
        self.init_locale()?;
        let a = cpu::reg(1);
        let b = cpu::reg(2);
        let category = a as u32;
        match name {
            "___lc_codepage_func" => Ok(0),
            "___mb_cur_max_func" => Ok(1),
            "__pctype_func" => Ok(self.base + CTYPE),
            "localeconv" => Ok(self.base + CONV),
            "_configthreadlocale" => {
                let old = if self.locale.per_thread { 1 } else { 2 };
                match category {
                    0 => {}
                    1 => self.locale.per_thread = true,
                    2 => self.locale.per_thread = false,
                    _ => {
                        write(self.base + crt::ERRNO, &22u32.to_le_bytes())?;
                        return Ok(u64::MAX);
                    }
                }
                Ok(old)
            }
            "setlocale" | "_create_locale" => {
                if category > 5 || (b != 0 && self.c_string(b, None)?.as_slice() != b"C") {
                    return Ok(0);
                }
                if name == "setlocale" {
                    return Ok(self.base + NAME);
                }
                if b == 0 {
                    return Ok(0);
                }
                let slot = self.locale.live.trailing_ones();
                if slot == 64 {
                    write(self.base + crt::ERRNO, &12u32.to_le_bytes())?;
                    return Ok(0);
                }
                let addr = self.base + HANDLES + 16 * u64::from(slot);
                store(addr, self.base + INFO)?;
                store(addr + 8, 0)?; // no multibyte locale
                self.locale.live |= 1u64 << slot;
                Ok(addr)
            }
            "_free_locale" => {
                if a != 0 {
                    let bit = self.handle_bit(a).ok_or(INVALID)?;
                    self.locale.live &= !bit;
                    write(a, &[0; 16])?;
                }
                Ok(0)
            }
            _ => Err(INVALID.into()),
        }
    }

    pub(super) fn ctype(&self, name: &str) -> Result<u64> {
        let c = cpu::reg(1) as i32;
        let locale = match name {
            "_isctype_l" => cpu::reg(8),
            "_tolower_l" | "_toupper_l" => cpu::reg(2),
            _ => 0,
        };
        check(self.valid_locale(locale), INVALID)?;
        check((-1..=255).contains(&c), "invalid UCRT byte character")?;
        if name == "_isctype_l" {
            return Ok(u64::from(classify(c as u8)) & cpu::reg(2));
        }
        if c == -1 {
            return Ok(u64::MAX);
        }
        let byte = c as u8;
        Ok(u64::from(match name {
            "tolower" | "_tolower_l" => byte.to_ascii_lowercase(),
            "toupper" | "_toupper_l" => byte.to_ascii_uppercase(),
            _ => return Err(INVALID.into()),
        }))
    }
}
