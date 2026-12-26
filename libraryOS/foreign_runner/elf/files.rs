//! Read-only, per-session input files. A guest pathname is a lookup key
//! into these byte snapshots. It is never interpreted by a host filesystem.
use super::process::{BAD_FD, MISSING};
use super::*;

const FIRST: u32 = 4; // 0..2 are pipes. 3 is reserved for interpreter startup.
const OPEN_LIMIT: usize = 16;
const READ_LIMIT: usize = 16 * 1024 * 1024;
const AT_FDCWD: u32 = (-100_i32) as u32;
const READ_ONLY: u64 = (-30_i64) as u64;
const TOO_MANY: u64 = (-24_i64) as u64;
const CLOEXEC: u32 = 0x80000;
const NONBLOCK: u32 = 0x800;
const LARGEFILE: u32 = 0x8000;
const ALLOWED: u32 = CLOEXEC | NONBLOCK | LARGEFILE | 0x20000 | 0x100; // NOFOLLOW, NOCTTY
const PREFIX: &[u8] = b"/input/";

enum Key {
    Input(Box<str>),
    CType,
}

impl Key {
    fn matches(&self, path: &[u8]) -> bool {
        match self {
            Self::Input(name) => path.strip_prefix(PREFIX).unwrap_or(path) == name.as_bytes(),
            // Do not strip /input/ from a locale lookup. An ordinary input
            // named LC_CTYPE can neither supply nor shadow this capability.
            Self::CType => path == b"/usr/lib/locale/C.utf8/LC_CTYPE",
        }
    }
}

struct Snapshot {
    key: Key,
    data: Box<[u8]>,
}

#[derive(Clone)]
struct Handle {
    file: usize,
    // dup3 shares an open file's cursor. A separate open does not.
    position: Rc<Cell<u64>>,
    flags: u32,
}

pub(super) struct Inputs {
    files: Vec<Snapshot>,
    handles: Vec<Option<Handle>>,
    stdin: Option<Handle>,
    redirected: bool,
    remaining: usize,
}

impl Inputs {
    pub fn new(files: &[InputFile<'_>], ctype: Option<&[u8]>) -> Self {
        // Session::load has validated names, uniqueness and both individual
        // and aggregate sizes. Copy once, never once per open.
        Self {
            files: files
                .iter()
                .map(|f| Snapshot {
                    key: Key::Input(f.name.into()),
                    data: f.data.into(),
                })
                .chain(ctype.map(|data| Snapshot {
                    key: Key::CType,
                    data: data.into(),
                }))
                .collect(),
            handles: Vec::new(),
            stdin: None,
            redirected: false,
            remaining: READ_LIMIT,
        }
    }

    fn find(&self, at: u64) -> Result<Option<usize>> {
        let mut path = [0; PREFIX.len() + MAX_NAME + 1];
        for i in 0..path.len() {
            read(at + i as u64, &mut path[i..=i])?;
            if path[i] == 0 {
                return Ok(self.files.iter().position(|f| f.key.matches(&path[..i])));
            }
        }
        Ok(None)
    }

    fn open(&mut self, at: u64, flags: u32) -> Result<u64> {
        if flags & !ALLOWED != 0 {
            return Ok(READ_ONLY);
        }
        let Some(file) = self.find(at)? else {
            return Ok(MISSING);
        };
        let slot = self
            .handles
            .iter()
            .position(Option::is_none)
            .unwrap_or(self.handles.len());
        if slot == OPEN_LIMIT {
            return Ok(TOO_MANY);
        }
        if slot == self.handles.len() {
            self.handles.push(None);
        }
        self.handles[slot] = Some(Handle {
            file,
            position: Rc::new(Cell::new(0)),
            flags,
        });
        Ok(u64::from(FIRST) + slot as u64)
    }

    fn stat(&self, file: usize, dest: u64) -> Result<u64> {
        process::stat(
            dest,
            1024 + file as u64,
            0o100444,
            self.files[file].data.len() as u64,
        )
    }

    fn read(&mut self, h: &Handle, dest: u64, count: u64, at: Option<u64>) -> Result<u64> {
        let data = &self.files[h.file].data;
        let position = at.unwrap_or_else(|| h.position.get());
        let available = (data.len() as u64).saturating_sub(position);
        let size = available.min(count).min(LIMIT as u64) as usize;
        if size == 0 {
            return Ok(0);
        }
        check(size <= self.remaining, "input file reads exceed 16 MiB")?;
        // A positive size implies position < data.len(), even in wasm32.
        let start = position as usize;
        write(dest, &data[start..start + size])?;
        self.remaining -= size;
        if at.is_none() {
            h.position.set(position + size as u64);
        }
        Ok(size as u64)
    }

    fn seek(&self, h: &Handle) -> u64 {
        let origin = match cpu::reg(2) as u32 {
            0 => 0,
            1 => h.position.get(),
            2 => self.files[h.file].data.len() as u64,
            _ => return INVALID,
        };
        let Some(offset) = origin.checked_add_signed(cpu::reg(6) as i64) else {
            return INVALID;
        };
        if offset > i64::MAX as u64 {
            return INVALID;
        }
        h.position.set(offset);
        offset
    }

    // glibc 2.36 locale/loadlocale.c falls back to read(2) on ENOSYS.
    // Recognize only its exact read-only private whole-file request. No
    // mapping, new permissions or exemption from the read budget is needed.
    fn locale_read_fallback(&self) -> bool {
        let Some(slot) = (cpu::reg(8) as u32).checked_sub(FIRST) else {
            return false;
        };
        let Some(Some(h)) = self.handles.get(slot as usize) else {
            return false;
        };
        let file = &self.files[h.file];
        matches!(file.key, Key::CType)
            && cpu::reg(7) == 0
            && cpu::reg(6) == file.data.len() as u64
            && cpu::reg(2) == 1
            && cpu::reg(10) == 2
            && cpu::reg(9) == 0
    }

    pub fn invoke(&mut self, nr: u32, fd: u32) -> Result<Option<u64>> {
        if self.files.is_empty() {
            return Ok(matches!(nr, 2 | 257).then_some(MISSING));
        }
        match nr {
            2 => return self.open(pointer(7)?, cpu::reg(6) as u32).map(Some),
            9 if self.locale_read_fallback() => return Ok(Some((-38_i64) as u64)), // ENOSYS
            21 => {
                if self.find(pointer(7)?)?.is_none() {
                    return Ok(Some(MISSING));
                }
                return Ok(Some(match cpu::reg(6) as u32 {
                    0 | 4 => 0,                // F_OK, R_OK
                    1..=7 => (-13_i64) as u64, // EACCES
                    _ => INVALID,
                }));
            }
            257 if fd == AT_FDCWD => return self.open(pointer(6)?, cpu::reg(2) as u32).map(Some),
            257 => return Ok(Some(BAD_FD)),
            262 if fd == AT_FDCWD => {
                if !matches!(cpu::reg(10), 0 | 0x100) {
                    return Ok(Some(MISSING));
                }
                let Some(file) = self.find(pointer(6)?)? else {
                    return Ok(Some(MISSING));
                };
                return self.stat(file, pointer(2)?).map(Some);
            }
            0 | 1 | 3 | 5 | 8 | 16..=20 | 72 | 221 | 262 | 292
                if fd >= 3 || (fd == 0 && self.redirected) => {}
            _ => return Ok(None),
        }
        let slot = if fd == 0 {
            &mut self.stdin
        } else if let Some(slot) = fd
            .checked_sub(FIRST)
            .and_then(|n| self.handles.get_mut(n as usize))
        {
            slot
        } else {
            return Ok(Some(BAD_FD));
        };
        let Some(mut h) = slot.clone() else {
            return Ok(Some(BAD_FD));
        };
        if nr == 3 {
            *slot = None;
            return Ok(Some(0));
        }
        let result = match nr {
            0 => self.read(&h, pointer(6)?, cpu::reg(2), None)?,
            5 => self.stat(h.file, pointer(6)?)?,
            8 => self.seek(&h),
            16 => -25_i64 as u64, // ENOTTY
            17 => {
                let position = cpu::reg(10);
                if position > i64::MAX as u64 {
                    return Ok(Some(INVALID));
                }
                self.read(&h, pointer(6)?, cpu::reg(2), Some(position))?
            }
            19 => {
                let mut room = LIMIT as u64;
                Linux::vectors(pointer(6)?, cpu::reg(2) as u32, |dest, count| {
                    let n = self.read(&h, dest, room.min(count), None)?;
                    room -= n;
                    Ok(n)
                })?
            }
            72 => match cpu::reg(6) {
                1 => u64::from(h.flags & CLOEXEC != 0),         // F_GETFD
                3 => u64::from(h.flags & NONBLOCK | LARGEFILE), // F_GETFL
                _ => INVALID,
            },
            221 if cpu::reg(10) <= 5 && cpu::reg(2) <= i64::MAX as u64 => 0,
            221 => INVALID,
            262 if process::empty_path()? => self.stat(h.file, pointer(2)?)?,
            262 => MISSING,
            292 => {
                // GNU freopen can replace stdin with a selected file. No
                // other target, including stdout, stderr or fd 3, is valid.
                let flags = cpu::reg(2) as u32;
                if fd == 0
                    || cpu::reg(6) != 0
                    || flags & !CLOEXEC != 0
                    || matches!(self.files[h.file].key, Key::CType)
                {
                    return Ok(Some(INVALID));
                }
                h.flags = (h.flags & !CLOEXEC) | flags;
                self.stdin = Some(h);
                // Closing this copy must not resurrect the previous pipe.
                self.redirected = true;
                0
            }
            _ => BAD_FD, // write, pwrite64, writev
        };
        Ok(Some(result))
    }
}
