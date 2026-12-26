//! Read-only PE32+ image data for the Windows personality. No address space,
//! executable mapping, relocation, or process authority is acquired here.
//! A caller supplies one stable file snapshot for the lifetime of the image.

mod imports;
pub use imports::{Import, ImportKind, Symbol};
#[cfg(test)]
mod tests;

pub const PAGE_SIZE: usize = 4096;
const MAX_SECTIONS: usize = 96;
const PAGE: u32 = PAGE_SIZE as u32;
const EXECUTE: u32 = 0x2000_0000;
const READ: u32 = 0x4000_0000;
const WRITE: u32 = 0x8000_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Read,
    Format,
    Machine,
    Layout,
    Permissions,
    Unmapped,
    Imports,
    Limit,
}

pub trait Snapshot {
    fn byte_len(&self) -> u64;
    /// Return an error if even one byte could not be read.
    fn read_exact_at(&self, offset: u64, out: &mut [u8]) -> Result<(), Error>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Machine {
    Arm64,
    Amd64,
}

#[derive(Clone, Copy, Default)]
struct Section {
    start: u32,
    size: u32,
    offset: u32,
    raw: u32,
    flags: u32,
}

impl Section {
    fn initialized(self) -> u32 {
        self.raw.min(self.size)
    }
    fn contains(self, rva: u32, len: u32) -> bool {
        rva >= self.start
            && u64::from(rva) + u64::from(len) <= u64::from(self.start) + u64::from(self.size)
    }
}

pub struct Image<S> {
    source: S,
    machine: Machine,
    dll: bool,
    subsystem: u16,
    size: u32,
    entry: u32,
    sections: [Section; MAX_SECTIONS + 1],
    count: usize,
    imports: [(u32, u32); 2],
}

fn word(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn dword(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

impl<S: Snapshot> Image<S> {
    /// Accept native PE32+ GUI and console images. Only the DOS, PE, optional
    /// and section headers are read. The disk length can exceed SizeOfImage.
    pub fn open(source: S, expected: Machine) -> Result<Self, Error> {
        let mut dos = [0u8; 64];
        source.read_exact_at(0, &mut dos)?;
        let pe = u64::from(dword(&dos, 60));
        if &dos[..2] != b"MZ" || pe < 64 {
            return Err(Error::Format);
        }
        let mut file = [0u8; 24];
        source.read_exact_at(pe, &mut file)?;
        let flags = word(&file, 22);
        if &file[..4] != b"PE\0\0" || flags & 2 == 0 {
            return Err(Error::Format);
        }
        let machine = match word(&file, 4) {
            0xaa64 => Machine::Arm64,
            0x8664 => Machine::Amd64,
            _ => return Err(Error::Machine),
        };
        if expected != machine {
            return Err(Error::Machine);
        }
        let count = usize::from(word(&file, 6));
        let opt_size = usize::from(word(&file, 20));
        let mut opt = [0u8; 112 + 16 * 8];
        if !(1..=MAX_SECTIONS).contains(&count) || !(112..=opt.len()).contains(&opt_size) {
            return Err(Error::Layout);
        }
        source.read_exact_at(pe + 24, &mut opt[..opt_size])?;
        let subsystem = word(&opt, 68);
        let dirs = dword(&opt, 108);
        if word(&opt, 0) != 0x20b
            || !matches!(subsystem, 2 | 3)
            || dirs > 16
            || 112 + dirs as usize * 8 > opt_size
            || (dirs > 14 && opt[224..232] != [0; 8])
        {
            return Err(Error::Format);
        }
        let size = dword(&opt, 56);
        let headers = dword(&opt, 60);
        let align = dword(&opt, 32);
        let raw_align = dword(&opt, 36);
        let table = pe + 24 + opt_size as u64;
        if !align.is_power_of_two()
            || !(PAGE..=65536).contains(&align)
            || !raw_align.is_power_of_two()
            || !(512..=align).contains(&raw_align)
            || !size.is_multiple_of(align)
            || !headers.is_multiple_of(raw_align)
            || table + count as u64 * 40 > u64::from(headers)
            || headers > size
            || u64::from(headers) > source.byte_len()
        {
            return Err(Error::Layout);
        }

        let mut sections = [Section::default(); MAX_SECTIONS + 1];
        sections[0] = Section {
            start: 0,
            size: headers,
            offset: 0,
            raw: headers,
            flags: READ,
        };
        for i in 1..=count {
            let mut b = [0u8; 40];
            source.read_exact_at(table + (i - 1) as u64 * 40, &mut b)?;
            let raw = dword(&b, 16);
            let virtual_size = dword(&b, 8);
            let s = Section {
                start: dword(&b, 12),
                size: if virtual_size == 0 { raw } else { virtual_size },
                offset: dword(&b, 20),
                raw,
                flags: dword(&b, 36),
            };
            if s.flags & READ == 0 || s.flags & (WRITE | EXECUTE) == WRITE | EXECUTE {
                return Err(Error::Permissions);
            }
            let end = u64::from(s.offset) + u64::from(raw);
            let last = sections[i - 1];
            if s.size == 0
                || !s.start.is_multiple_of(align)
                || s.start < last.start + last.size
                || u64::from(s.start) + u64::from(s.size) > u64::from(size)
                || (raw != 0
                    && (!raw.is_multiple_of(raw_align)
                        || !s.offset.is_multiple_of(raw_align)
                        || end > source.byte_len()
                        || sections[..i].iter().any(|p| {
                            p.raw != 0
                                && u64::from(s.offset) < u64::from(p.offset) + u64::from(p.raw)
                                && u64::from(p.offset) < end
                        })))
            {
                return Err(Error::Layout);
            }
            sections[i] = s;
        }
        let entry = dword(&opt, 16);
        let dll = flags & 0x2000 != 0;
        if (entry != 0 || !dll)
            && !sections[1..=count].iter().any(|s| {
                s.flags & EXECUTE != 0 && entry >= s.start && entry - s.start < s.initialized()
            })
        {
            return Err(Error::Layout);
        }
        let mut imports = [(0, 0); 2];
        for (slot, idx) in [1, 13].into_iter().enumerate() {
            if idx >= dirs {
                continue;
            }
            let off = 112 + idx as usize * 8;
            let (rva, len) = (dword(&opt, off), dword(&opt, off + 4));
            if (rva, len) != (0, 0) {
                if len == 0
                    || !sections[1..=count]
                        .iter()
                        .any(|s| s.contains(rva, len) && rva - s.start + len <= s.initialized())
                {
                    return Err(Error::Imports);
                }
                imports[slot] = (rva, len);
            }
        }
        Ok(Self {
            source,
            machine,
            dll,
            subsystem,
            size,
            entry,
            sections,
            count,
            imports,
        })
    }

    pub fn machine(&self) -> Machine {
        self.machine
    }
    pub fn is_dll(&self) -> bool {
        self.dll
    }
    pub fn subsystem(&self) -> u16 {
        self.subsystem
    }
    pub fn image_size(&self) -> u32 {
        self.size
    }
    pub fn entry_rva(&self) -> u32 {
        self.entry
    }
    pub fn source(&self) -> &S {
        &self.source
    }

    fn section(&self, rva: u32) -> Result<Section, Error> {
        let list = &self.sections[..=self.count];
        let i = list.partition_point(|s| s.start <= rva);
        let s = list[i - 1]; // Header starts at zero.
        if !s.contains(rva, 1) {
            return Err(Error::Unmapped);
        }
        Ok(s)
    }

    /// Copy the requested page only. Virtual tails and alignment slack are
    /// zero-filled. Never expose raw alignment padding, overlays or certificates.
    pub fn read_page(&self, rva: u32, out: &mut [u8; PAGE_SIZE]) -> Result<(), Error> {
        if !rva.is_multiple_of(PAGE) {
            return Err(Error::Unmapped);
        }
        let s = self.section(rva)?;
        let delta = rva - s.start;
        let n = s.initialized().saturating_sub(delta).min(PAGE) as usize;
        out[n..].fill(0);
        if n != 0 {
            self.source
                .read_exact_at(u64::from(s.offset) + u64::from(delta), &mut out[..n])?;
        }
        Ok(())
    }
}
