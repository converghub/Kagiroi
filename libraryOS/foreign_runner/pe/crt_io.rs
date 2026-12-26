//! UCRT byte strings, UTF-16 lengths and three unbuffered, process-local streams.
//! The default CRT text mode translates CRLF. Binary streams use exactly
//! the same bytes as the console's ReadFile and WriteFile paths.
use super::*;

const TEXT: u32 = 0x4000;
const BINARY: u32 = 0x8000;

impl crt::Runtime {
    pub(super) fn c_string(&mut self, addr: u64, bound: Option<u64>) -> Result<Vec<u8>> {
        let max = bound.unwrap_or(u64::MAX).min(LIMIT as u64 + 1);
        let mut bytes = Vec::new();
        let mut chunk = [0; 128];
        while (bytes.len() as u64) < max {
            let p = addr + bytes.len() as u64;
            let n = (max - bytes.len() as u64)
                .min(PAGE - p % PAGE)
                .min(chunk.len() as u64);
            let part = &mut chunk[..n as usize];
            read(p, part)?;
            if let Some(i) = part.iter().position(|&b| b == 0) {
                self.charge(i as u64 + 1)?;
                bytes.extend_from_slice(&part[..i]);
                return Ok(bytes);
            }
            self.charge(n)?;
            bytes.extend_from_slice(part);
        }
        check(
            bound == Some(max) && max <= LIMIT as u64,
            "UCRT string length limit",
        )?;
        Ok(bytes)
    }

    pub(super) fn compare_bytes(&mut self) -> Result<u64> {
        let left = pointer(1)?;
        let right = pointer(2)?;
        let size = cpu::reg(8);
        self.charge(size)?;
        region(left, size)?;
        region(right, size)?;
        // Unlike strcmp, embedded zeroes are ordinary unsigned bytes.
        let mut a = [0; PAGE as usize];
        let mut b = [0; PAGE as usize];
        let mut offset = 0;
        while offset < size {
            let n = (size - offset).min(PAGE) as usize;
            read(left + offset, &mut a[..n])?;
            read(right + offset, &mut b[..n])?;
            for i in 0..n {
                if a[i] != b[i] {
                    return Ok((i32::from(a[i]) - i32::from(b[i])) as u64);
                }
            }
            offset += n as u64;
        }
        Ok(0)
    }

    // Count code units without decoding or requiring a terminator in the
    // bounded forms. Never read another page past a terminator or a bound.
    pub(super) fn length(&mut self, name: &str) -> Result<u64> {
        let addr = pointer(1)?;
        let width = if name.starts_with('w') { 2 } else { 1 };
        let bound = if matches!(name, "strnlen" | "wcsnlen") {
            cpu::reg(2)
        } else {
            u64::MAX
        };
        let max = bound.min((LIMIT / width + 1) as u64) as usize;
        let mut buffer = [0; 256];
        let mut count = 0;
        while count < max {
            let p = addr + (count * width) as u64;
            let page = (PAGE - p % PAGE) as usize;
            let chunk = (page.min(buffer.len()) / width).max(1).min(max - count);
            let bytes = &mut buffer[..chunk * width];
            read(p, bytes)?;
            let end = bytes
                .chunks_exact(width)
                .position(|unit| unit.iter().all(|&byte| byte == 0));
            if let Some(i) = end {
                self.charge(((i + 1) * width) as u64)?;
                return Ok((count + i) as u64);
            }
            self.charge(bytes.len() as u64)?;
            count += chunk;
        }
        check(count * width <= LIMIT, "UCRT string length limit")?;
        Ok(count as u64)
    }

    pub(super) fn string(&mut self, name: &str) -> Result<u64> {
        let left = pointer(1)?;
        if name == "strchr" {
            let value = cpu::reg(2) as u8;
            let bytes = self.c_string(left, None)?;
            // The terminator is part of the search domain.
            return Ok(if value == 0 {
                left + bytes.len() as u64
            } else {
                bytes
                    .iter()
                    .position(|&b| b == value)
                    .map_or(0, |i| left + i as u64)
            });
        }
        if name == "strncpy" {
            let n = cpu::reg(8);
            check(n <= LIMIT as u64, "UCRT string length limit")?;
            self.charge(n)?;
            // Stop reading at the first NUL, but pad through the last
            // destination byte. A truncated copy has no extra terminator.
            let mut bytes = self.c_string(pointer(2)?, Some(n))?;
            bytes.resize(n as usize, 0);
            write(left, &bytes)?;
            return Ok(left);
        }
        if name == "memchr" {
            let value = cpu::reg(2) as u8;
            let size = cpu::reg(8);
            self.charge(size)?;
            let mut buffer = [0; PAGE as usize];
            let mut offset = 0;
            while offset < size {
                let n = (size - offset).min(PAGE);
                let part = &mut buffer[..n as usize];
                read(left + offset, part)?;
                if let Some(i) = part.iter().position(|&b| b == value) {
                    return Ok(left + offset + i as u64);
                }
                offset += n;
            }
            return Ok(0);
        }
        let bound = (name == "strncmp").then(|| cpu::reg(8));
        let a = self.c_string(left, bound)?;
        let b = self.c_string(pointer(2)?, bound)?;
        Ok(match a.cmp(&b) {
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Less => u64::MAX,
            std::cmp::Ordering::Greater => 1,
        })
    }

    fn file(&self, fd: usize) -> u64 {
        self.base + 0x100 + 64 * fd as u64
    }

    pub(super) fn stream(&self, file: u64) -> Result<usize> {
        (0..3)
            .find(|&fd| file == self.file(fd))
            .ok_or("invalid UCRT stream".into())
    }
}

impl Windows {
    // Pushback belongs to the CRT stream. The raw console cursor has
    // already advanced, possibly by two bytes for one CRLF character.
    fn next_byte(&mut self, io: &mut Console) -> Option<u8> {
        let rt = &mut self.runtime;
        if let Some(byte) = rt.pushed.take() {
            return Some(byte);
        }
        if io.cursor == io.input.len() || rt.eof {
            rt.eof = true;
            return None;
        }
        let mut byte = io.input[io.cursor];
        io.cursor += 1;
        if !rt.binary[0] {
            if byte == 0x1a {
                rt.eof = true;
                return None;
            }
            if byte == b'\r' && io.input.get(io.cursor) == Some(&b'\n') {
                io.cursor += 1;
                byte = b'\n';
            }
        }
        rt.read_started = true;
        Some(byte)
    }

    fn crt_input(&mut self, io: &mut Console, ptr: u64, n: u64, line: bool) -> Result<u64> {
        check(!self.text.split(0), "incomplete UTF-16 console input")?;
        let mut buf = Vec::new();
        while (buf.len() as u64) < n {
            let Some(byte) = self.next_byte(io) else {
                break;
            };
            buf.push(byte);
            if line && byte == b'\n' {
                break;
            }
        }
        let count = buf.len();
        if line {
            if count == 0 && n != 0 {
                return Ok(0);
            }
            buf.push(0);
        }
        write(ptr, &buf)?;
        Ok(if line { ptr } else { count as u64 })
    }

    pub(super) fn crt_output(&self, io: &mut Console, fd: usize, bytes: &[u8]) -> Result<()> {
        check(matches!(fd, 1 | 2), "invalid UCRT output stream")?;
        check(
            !self.text.split(fd as u32),
            "incomplete UTF-16 console output",
        )?;
        let binary = self.runtime.binary[fd];
        let extra = if binary {
            0
        } else {
            bytes.iter().filter(|&&b| b == b'\n').count()
        };
        let out = &mut io.output;
        check(
            bytes.len() + extra <= LIMIT - out.stdout.len() - out.stderr.len(),
            "output exceeds 64 KiB",
        )?;
        let stream = if fd == 1 {
            &mut out.stdout
        } else {
            &mut out.stderr
        };
        if extra == 0 {
            stream.extend_from_slice(bytes);
        } else {
            for &b in bytes {
                if b == b'\n' {
                    stream.push(b'\r');
                }
                stream.push(b);
            }
        }
        Ok(())
    }

    pub(super) fn crt_stdio(&mut self, io: &mut Console, name: &str) -> Result<u64> {
        if let Some(result) = self.runtime.files.call(
            self.runtime.base,
            name,
            #[cfg(feature = "kapp")]
            &mut self.desktop.winfiles,
        )? {
            return Ok(result);
        }
        let a = cpu::reg(1);
        let b = cpu::reg(2);
        let c = cpu::reg(8);
        match name {
            "__acrt_iob_func" => {
                check((a as u32) < 3, "only standard UCRT streams are available")?;
                Ok(self.runtime.file(a as u32 as usize))
            }
            "_fileno" => Ok(self.runtime.stream(a)? as u64),
            "_setmode" => {
                let fd = a as u32 as usize;
                check(
                    fd < 3 && matches!(b as u32, TEXT | BINARY),
                    "unsupported UCRT stream mode",
                )?;
                let old = std::mem::replace(&mut self.runtime.binary[fd], b as u32 == BINARY);
                Ok(if old { BINARY } else { TEXT } as u64)
            }
            "feof" => Ok(u64::from(self.runtime.stream(a)? == 0 && self.runtime.eof)),
            "ferror" | "clearerr" => {
                if self.runtime.stream(a)? == 0 && name == "clearerr" {
                    self.runtime.eof = false;
                }
                // Invalid console I/O stops the session immediately.
                Ok(0)
            }
            "getc" | "fgetc" | "ungetc" | "getchar" => {
                let file = if name == "ungetc" { b } else { a };
                check(
                    name == "getchar" || self.runtime.stream(file)? == 0,
                    "invalid UCRT input stream",
                )?;
                check(!self.text.split(0), "incomplete UTF-16 console input")?;
                if name != "ungetc" {
                    return Ok(self.next_byte(io).map_or(u64::MAX, u64::from));
                }
                let rt = &mut self.runtime;
                if a as i32 == -1 || !rt.read_started || rt.pushed.is_some() {
                    return Ok(u64::MAX);
                }
                rt.eof = false;
                rt.pushed = Some(a as u8);
                Ok(u64::from(a as u8))
            }
            "fflush" => {
                if a != 0 {
                    self.runtime.stream(a)?;
                }
                Ok(0) // No buffered data: writes go directly to this session.
            }
            "fgets" => {
                check(
                    self.runtime.stream(c)? == 0 && b as i32 > 0,
                    "invalid UCRT line input",
                )?;
                self.crt_input(io, pointer(1)?, (b as u32 - 1) as u64, true)
            }
            "fread" | "fwrite" => {
                if b == 0 || c == 0 {
                    return Ok(0);
                }
                let fd = self.runtime.stream(cpu::reg(9))?;
                let n = b.checked_mul(c).ok_or(LAYOUT)?;
                if name == "fread" {
                    check(fd == 0, "invalid UCRT input stream")?;
                    return Ok(self.crt_input(io, pointer(1)?, n, false)? / b);
                }
                check(n <= LIMIT as u64, "output exceeds 64 KiB")?;
                let mut bytes = vec![0; n as usize];
                read(a, &mut bytes)?;
                self.crt_output(io, fd, &bytes)?;
                Ok(c)
            }
            "fputc" | "putchar" => {
                let fd = if name == "putchar" {
                    1
                } else {
                    self.runtime.stream(b)?
                };
                self.crt_output(io, fd, &[a as u8])?;
                Ok(u64::from(a as u8))
            }
            "puts" | "fputs" => {
                let mut bytes = self.runtime.c_string(pointer(1)?, None)?;
                let fd = if name == "puts" {
                    bytes.push(b'\n');
                    1
                } else {
                    self.runtime.stream(b)?
                };
                self.crt_output(io, fd, &bytes)?;
                Ok(0)
            }
            _ => Err(format!("unsupported UCRT call {name}")),
        }
    }
}
