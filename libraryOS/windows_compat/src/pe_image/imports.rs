//! Enumerate static dependencies without resolving symbols or invoking callbacks
//! in the image. Delayed imports must not be counted as load-time dependencies.
use super::{Error, Image, PAGE, PAGE_SIZE, Snapshot, dword};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImportKind {
    Load,
    Delay,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Symbol<'a> {
    Name(&'a str),
    Ordinal(u16),
}

pub struct Import<'a> {
    pub kind: ImportKind,
    pub library: &'a str,
    pub symbol: Symbol<'a>,
}

// Keep independent pages for the descriptor array, lookup tables and names.
// A name may straddle pages. A zero in an uninitialized tail is not a terminator.
struct Cursor {
    page: [u8; PAGE_SIZE],
    base: Option<u32>,
    valid: usize,
}

impl Cursor {
    fn new() -> Self {
        Self {
            page: [0; PAGE_SIZE],
            base: None,
            valid: 0,
        }
    }

    fn span<S: Snapshot>(&mut self, image: &Image<S>, at: u32) -> Result<&[u8], Error> {
        let base = at & !(PAGE - 1);
        if self.base != Some(base) {
            let section = image.section(at)?;
            self.valid = section
                .initialized()
                .saturating_sub(base - section.start)
                .min(PAGE) as usize;
            image.read_page(base, &mut self.page)?;
            self.base = Some(base);
        }
        let offset = (at - base) as usize;
        if offset >= self.valid {
            return Err(Error::Imports);
        }
        Ok(&self.page[offset..self.valid])
    }

    fn copy<S: Snapshot>(
        &mut self,
        image: &Image<S>,
        mut at: u32,
        mut dst: &mut [u8],
    ) -> Result<(), Error> {
        while !dst.is_empty() {
            let src = self.span(image, at)?;
            let n = src.len().min(dst.len());
            dst[..n].copy_from_slice(&src[..n]);
            dst = &mut dst[n..];
            at = at.checked_add(n as u32).ok_or(Error::Imports)?;
        }
        Ok(())
    }

    fn name<'a, S: Snapshot>(
        &mut self,
        image: &Image<S>,
        mut at: u32,
        dst: &'a mut [u8],
    ) -> Result<&'a str, Error> {
        let mut used = 0;
        while used < dst.len() {
            let src = self.span(image, at)?;
            let len = src.len().min(dst.len() - used);
            let n = src[..len].iter().position(|&b| b == 0).unwrap_or(len);
            dst[used..used + n].copy_from_slice(&src[..n]);
            used += n;
            if n < len {
                if used == 0 || !dst[..used].iter().all(u8::is_ascii_graphic) {
                    return Err(Error::Imports);
                }
                return core::str::from_utf8(&dst[..used]).map_err(|_| Error::Imports);
            }
            at = at.checked_add(n as u32).ok_or(Error::Imports)?;
        }
        Err(Error::Limit)
    }
}

impl<S: Snapshot> Image<S> {
    /// Visit only the selected table. Startup can skip the entire delay table,
    /// including the symbol strings. Discard earlier observations
    /// on any error, including an unterminated descriptor or thunk sequence.
    pub fn visit_imports(
        &self,
        kind: ImportKind,
        mut visit: impl FnMut(Import<'_>),
    ) -> Result<(), Error> {
        let (rva, len) = self.imports[usize::from(kind == ImportKind::Delay)];
        if len == 0 {
            return Ok(());
        }
        let mut descriptors = Cursor::new();
        let mut thunks = Cursor::new();
        // Library names and symbol names live in separate ranges in Chrome.
        // Alternating between them using one page would evict both on every DLL.
        let mut libraries = Cursor::new();
        let mut names = Cursor::new();
        let mut remaining = 65536usize;
        let width = if kind == ImportKind::Load { 20 } else { 32 };
        let mut at = rva;
        loop {
            if at > rva + len || rva + len - at < width {
                return Err(Error::Imports);
            }
            if (at - rva) / width > 1024 {
                return Err(Error::Limit);
            }
            let mut desc = [0u8; 32];
            descriptors.copy(self, at, &mut desc[..width as usize])?;
            if desc == [0; 32] {
                break;
            }
            let (dll, mut lookup, mut iat) = match kind {
                ImportKind::Load => {
                    let original = dword(&desc, 0);
                    let iat = dword(&desc, 16);
                    (
                        dword(&desc, 12),
                        if original == 0 { iat } else { original },
                        iat,
                    )
                }
                ImportKind::Delay if dword(&desc, 0) == 1 => {
                    (dword(&desc, 4), dword(&desc, 16), dword(&desc, 12))
                }
                _ => return Err(Error::Imports),
            };
            if dll == 0 || lookup == 0 || iat == 0 {
                return Err(Error::Imports);
            }
            let mut library_buf = [0u8; 256];
            let library = libraries.name(self, dll, &mut library_buf)?;
            loop {
                let mut thunk = [0u8; 8];
                thunks.copy(self, lookup, &mut thunk)?;
                if !self.section(iat)?.contains(iat, 8) {
                    return Err(Error::Imports);
                }
                let value = u64::from_le_bytes(thunk);
                if value == 0 {
                    break;
                }
                remaining = remaining.checked_sub(1).ok_or(Error::Limit)?;
                let mut buf = [0u8; 1024];
                let symbol = if value >> 63 == 1 {
                    if value & 0x7fff_ffff_ffff_0000 != 0 {
                        return Err(Error::Imports);
                    }
                    Symbol::Ordinal(value as u16)
                } else {
                    let hint = u32::try_from(value).map_err(|_| Error::Imports)?;
                    names.copy(self, hint, &mut [0u8; 2])?;
                    Symbol::Name(names.name(
                        self,
                        hint.checked_add(2).ok_or(Error::Imports)?,
                        &mut buf,
                    )?)
                };
                visit(Import {
                    kind,
                    library,
                    symbol,
                });
                lookup = lookup.checked_add(8).ok_or(Error::Imports)?;
                iat = iat.checked_add(8).ok_or(Error::Imports)?;
            }
            at += width;
        }
        Ok(())
    }
}
