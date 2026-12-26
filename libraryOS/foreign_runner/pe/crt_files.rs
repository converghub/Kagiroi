//! Process-private, read-only UCRT files. A FILE* names a slot in the
//! guest's CRT header. On the desktop Win32 and NT share the backing
//! store with these streams. There is no host path or descriptor.
use super::*;

const READ_BUDGET: usize = 16 * 1024 * 1024;
const ENOENT: u32 = 2;
const EACCES: u32 = 13;
const EMFILE: u32 = 24;
const EINVAL: u32 = 22;
const FIRST_FD: usize = 3;
// Between the stdin/out/err records and the locale table.
const TABLE: u64 = 0x200;
const STRIDE: u64 = 16;
const _: () = assert!(TABLE + STRIDE * MAX_FILES as u64 <= 0x300);

#[cfg(not(feature = "kapp"))]
struct Snapshot {
    name: Box<str>,
    data: Box<[u8]>,
}

#[derive(Default)]
struct Cursor {
    #[cfg(not(feature = "kapp"))]
    file: usize,
    #[cfg(feature = "kapp")]
    key: String,
    binary: bool,
    pos: usize,
    previous: Option<usize>,
    pushed: Option<u8>,
    eof: bool,
    error: bool,
}

pub(super) struct Inputs {
    #[cfg(not(feature = "kapp"))]
    snapshots: Vec<Snapshot>,
    handles: Vec<Option<Cursor>>,
    remaining: usize,
}

fn fail(base: u64, errno: u32, value: u64) -> Result<u64> {
    write(base + crt::ERRNO, &errno.to_le_bytes())?;
    Ok(value)
}

// A UTF-8 basename of at most MAX_NAME bytes cannot have more UTF-16
// code units. An invalid encoding can never match a selected name.
fn literal(address: u64, wide: bool) -> Result<Option<String>> {
    let mut bytes = Vec::new();
    for i in 0..=MAX_NAME {
        if wide {
            let mut unit = [0; 2];
            read(address + (2 * i) as u64, &mut unit)?;
            if unit == [0; 2] {
                let words: Vec<_> = bytes
                    .chunks_exact(2)
                    .map(|b| u16::from_le_bytes([b[0], b[1]]))
                    .collect();
                return Ok(String::from_utf16(&words).ok());
            }
            bytes.extend_from_slice(&unit);
        } else {
            let mut byte = [0];
            read(address + i as u64, &mut byte)?;
            if byte[0] == 0 {
                return Ok(String::from_utf8(bytes).ok());
            }
            bytes.push(byte[0]);
        }
    }
    Ok(None)
}

impl Cursor {
    fn tell(&self) -> usize {
        if self.pushed.is_some() {
            self.previous.unwrap_or(self.pos)
        } else {
            self.pos
        }
    }

    fn seek(&mut self, base: u64, len: usize, origin: u32, offset: i32) -> Result<u64> {
        let start = match origin {
            0 => 0,
            1 => self.tell(),
            2 => len,
            _ => return fail(base, EINVAL, u64::MAX),
        };
        let next = start as i64 + i64::from(offset);
        if !(0..=i64::from(i32::MAX)).contains(&next) {
            return fail(base, EINVAL, u64::MAX);
        }
        self.pos = next as usize;
        self.previous = None;
        self.pushed = None;
        self.eof = false;
        Ok(0)
    }

    fn byte(&mut self, data: &[u8], remaining: &mut usize) -> Result<Option<u8>> {
        if self.eof {
            return Ok(None);
        }
        if let Some(byte) = self.pushed.take() {
            *remaining = remaining
                .checked_sub(1)
                .ok_or("input file reads exceed 16 MiB")?;
            return Ok(Some(byte));
        }
        let Some(&raw) = data.get(self.pos) else {
            self.eof = true;
            return Ok(None);
        };
        let crlf = !self.binary && raw == b'\r' && data.get(self.pos + 1) == Some(&b'\n');
        let consumed = 1 + usize::from(crlf);
        *remaining = remaining
            .checked_sub(consumed)
            .ok_or("input file reads exceed 16 MiB")?;
        self.previous = Some(self.pos);
        self.pos += consumed;
        if !self.binary && raw == 0x1a {
            self.eof = true;
            return Ok(None);
        }
        Ok(Some(if crlf { b'\n' } else { raw }))
    }

    fn read(
        &mut self,
        data: &[u8],
        remaining: &mut usize,
        dest: u64,
        count: u64,
        line: bool,
    ) -> Result<u64> {
        // Grow only as far as the private snapshot can supply, even for
        // UINT64_MAX. A line may be much shorter than the requested bound.
        let mut buf = Vec::new();
        while (buf.len() as u64) < count {
            let Some(byte) = self.byte(data, remaining)? else {
                break;
            };
            buf.push(byte);
            if line && byte == b'\n' {
                break;
            }
        }
        if line {
            if buf.is_empty() && count != 0 {
                return Ok(0);
            }
            buf.push(0);
        }
        write(dest, &buf)?;
        Ok(if line { dest } else { buf.len() as u64 })
    }
}

impl Inputs {
    pub(super) fn new(files: &[InputFile<'_>]) -> Self {
        #[cfg(feature = "kapp")]
        let _ = files;
        Self {
            #[cfg(not(feature = "kapp"))]
            snapshots: files
                .iter()
                .map(|file| Snapshot {
                    name: file.name.into(),
                    data: file.data.into(),
                })
                .collect(),
            handles: (0..MAX_FILES).map(|_| None).collect(),
            remaining: READ_BUDGET,
        }
    }

    fn open(
        &mut self,
        base: u64,
        wide: bool,
        #[cfg(feature = "kapp")] files: &mut winfile::Files,
    ) -> Result<u64> {
        let (path, mode) = (pointer(1)?, pointer(2)?);
        if path == 0 || mode == 0 {
            return fail(base, EINVAL, 0);
        }
        let binary = match literal(mode, wide)?.as_deref() {
            Some("rb") => true,
            Some("r" | "rt") => false,
            Some(m) if m.contains(['w', 'a', '+']) => return fail(base, EACCES, 0),
            _ => return fail(base, EINVAL, 0),
        };
        let Some(name) = literal(path, wide)? else {
            return fail(base, ENOENT, 0);
        };
        if name.is_empty() {
            return fail(base, EINVAL, 0);
        }
        #[cfg(not(feature = "kapp"))]
        let Some(file) = self
            .snapshots
            .iter()
            .position(|s| s.name.as_ref() == name.as_str())
        else {
            return fail(base, ENOENT, 0);
        };
        let Some(slot) = self.handles.iter().position(Option::is_none) else {
            return fail(base, EMFILE, 0);
        };
        #[cfg(feature = "kapp")]
        let key = match files.open_stream(&name) {
            Ok(key) => key,
            Err(5 | 32) => return fail(base, EACCES, 0),
            Err(_) => return fail(base, ENOENT, 0),
        };
        self.handles[slot] = Some(Cursor {
            #[cfg(not(feature = "kapp"))]
            file,
            #[cfg(feature = "kapp")]
            key,
            binary,
            ..Default::default()
        });
        Ok(base + TABLE + STRIDE * slot as u64)
    }

    // Other streams continue to the existing console backend.
    pub(super) fn call(
        &mut self,
        base: u64,
        name: &str,
        #[cfg(feature = "kapp")] files: &mut winfile::Files,
    ) -> Result<Option<u64>> {
        let (a, b, c) = (cpu::reg(1), cpu::reg(2), cpu::reg(8));
        let file = match name {
            "fopen" | "_wfopen" => {
                return self
                    .open(
                        base,
                        name == "_wfopen",
                        #[cfg(feature = "kapp")]
                        files,
                    )
                    .map(Some);
            }
            "fread" | "fwrite" => cpu::reg(9),
            "fgets" => c,
            "ungetc" | "fputc" | "fputs" => b,
            "_fileno" | "fclose" | "fseek" | "ftell" | "rewind" | "fflush" | "feof" | "ferror"
            | "clearerr" | "getc" | "fgetc" => a,
            _ => return Ok(None),
        };
        let offset = file.wrapping_sub(base + TABLE);
        if offset >= MAX_FILES as u64 * STRIDE || !offset.is_multiple_of(STRIDE) {
            return Ok(None);
        }
        let slot = (offset / STRIDE) as usize;
        let handle = &mut self.handles[slot];
        let cursor = handle.as_mut().ok_or("closed UCRT input stream")?;
        #[cfg(not(feature = "kapp"))]
        let data = &self.snapshots[cursor.file].data;
        #[cfg(feature = "kapp")]
        let data = files.stream_bytes(&cursor.key)?;
        let result = match name {
            "_fileno" => (FIRST_FD + slot) as u64,
            "fclose" => {
                #[cfg(feature = "kapp")]
                files.close_stream(&cursor.key)?;
                *handle = None;
                0
            }
            "ftell" => cursor.tell() as u64,
            "fseek" => cursor.seek(base, data.len(), c as u32, b as i32)?,
            "rewind" => {
                cursor.error = false;
                cursor.seek(base, data.len(), 0, 0)?
            }
            "fflush" => 0, // No read-ahead or buffered output.
            "feof" => u64::from(cursor.eof),
            "ferror" => u64::from(cursor.error),
            "clearerr" => {
                cursor.error = false;
                cursor.eof = false;
                0
            }
            "getc" | "fgetc" => cursor
                .byte(data, &mut self.remaining)?
                .map_or(u64::MAX, u64::from),
            "ungetc" if a as i32 == -1 || cursor.previous.is_none() || cursor.pushed.is_some() => {
                u64::MAX
            }
            "ungetc" => {
                cursor.pushed = Some(a as u8);
                cursor.eof = false;
                u64::from(a as u8)
            }
            "fgets" => {
                check(b as i32 > 0, "invalid UCRT line input")?;
                cursor.read(
                    data,
                    &mut self.remaining,
                    pointer(1)?,
                    (b as u32 - 1) as u64,
                    true,
                )?
            }
            "fread" | "fwrite" if b == 0 || c == 0 => 0,
            "fread" => {
                let n = b.checked_mul(c).ok_or(LAYOUT)?;
                cursor.read(data, &mut self.remaining, pointer(1)?, n, false)? / b
            }
            "fwrite" | "fputc" | "fputs" => {
                cursor.error = true;
                fail(base, EACCES, if name == "fwrite" { 0 } else { u64::MAX })?
            }
            _ => return Err("invalid UCRT input stream".into()),
        };
        Ok(Some(result))
    }
}
