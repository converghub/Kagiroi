//! PE32+ image layout. Read all metadata from the supplied immutable file.
//! Map a section writable only while loading and never grant W+X.
use super::*;

#[derive(Clone, Copy)]
struct Section {
    start: u64,
    length: u64,
    file: u64,
    initialized: u64,
    pages: u64,
    access: u32,
}

pub(super) struct Object<'a> {
    image: Image<'a>,
    head: u64,
    span: u64,
    sections: Vec<Section>,
    preferred: u64,
    movable: bool,
    reloc: (u64, u64),
    pub(super) base: u64,
    pub(super) entry: u64,
    pub(super) stack: u64,
    pub(super) exports: (u64, u64),
    pub(super) imports: (u64, u64),
    pub(super) tls: (u64, u64),
    pub(super) delay: (u64, u64),
}

impl<'a> Object<'a> {
    pub(super) fn parse(image: Image<'a>, dll: bool) -> Result<Self> {
        let pe = image.u32(60)?;
        let flags = image.u16(pe + 22)?;
        check(
            image.bytes(0, 2)? == b"MZ"
                && pe >= 64
                && image.u32(pe)? == 0x4550
                && image.u16(pe + 4)? == 0x8664
                && flags & 2 != 0
                && (flags & 0x2000 != 0) == dll,
            if dll {
                "expected an x86-64 Windows DLL"
            } else {
                "expected a Windows x86-64 executable"
            },
        )?;
        let count = u64::from(image.u16(pe + 6)?);
        let size = u64::from(image.u16(pe + 20)?);
        let opt = pe + 24;
        check(
            (1..=96).contains(&count)
                && size >= 112
                && image.u16(opt)? == 0x20b
                && match image.u16(opt + 68)? {
                    3 => true,
                    2 => dll, // A DLL may be built for either Windows subsystem.
                    _ => false,
                },
            "expected a PE32+ console program",
        )?;
        let preferred = image.u64(opt + 24)?;
        let entry = image.u32(opt + 16)?;
        let align = image.u32(opt + 32)?;
        let file_align = image.u32(opt + 36)?;
        let span = image.u32(opt + 56)?;
        let head = image.u32(opt + 60)?;
        let dirs = image.u32(opt + 108)?;
        region(preferred, span)?;
        check(
            preferred != 0
                && preferred % 65536 == 0
                && (1..=128 * 1024 * 1024).contains(&span)
                && (PAGE..=65536).contains(&align)
                && align.is_power_of_two()
                && (512..=align).contains(&file_align)
                && file_align.is_power_of_two()
                && head >= opt + size + 40 * count
                && head <= span
                && head % file_align == 0
                && dirs <= 16
                && 112 + dirs * 8 <= size
                && span % align == 0,
            LAYOUT,
        )?;
        let directory = |i: u64| -> Result<(u64, u64)> {
            if i >= dirs {
                return Ok((0, 0));
            }
            let start = image.u32(opt + 112 + 8 * i)?;
            let bytes = image.u32(opt + 116 + 8 * i)?;
            check(
                (start == 0) == (bytes == 0) && start + bytes <= span,
                LAYOUT,
            )?;
            Ok((start, bytes))
        };
        check(directory(14)? == (0, 0), ".NET requires another runtime")?;
        image.bytes(0, head)?;
        let first = page_size(head)?;
        let mut sections = Vec::new();
        let mut code = false;
        for i in 0..count {
            let p = opt + size + 40 * i;
            let mem = image.u32(p + 8)?;
            let start = image.u32(p + 12)?;
            let raw = image.u32(p + 16)?;
            let file = image.u32(p + 20)?;
            let perm = image.u32(p + 36)? >> 29;
            let length = if mem == 0 { raw } else { mem };
            if length == 0 {
                continue;
            }
            let initialized = length.min(raw);
            let pages = page_size(length)?;
            check(
                start >= first && start % align == 0 && start + pages <= span,
                LAYOUT,
            )?;
            if raw != 0 {
                check(
                    file >= head && file % file_align == 0 && raw % file_align == 0,
                    LAYOUT,
                )?;
                image.bytes(file, raw)?;
            }
            check(
                perm & 2 != 0 && perm & 5 != 5,
                "invalid EXE section permissions",
            )?;
            let access = if perm & 1 != 0 {
                5
            } else if perm & 4 != 0 {
                3
            } else {
                1
            };
            sections.push(Section {
                start,
                length,
                file,
                initialized,
                pages,
                access,
            });
            code |= access == 5 && (start..start + initialized).contains(&entry);
        }
        sections.sort_unstable_by_key(|s| s.start);
        check(
            sections
                .windows(2)
                .all(|p| p[0].start + p[0].pages <= p[1].start),
            "overlapping PE sections",
        )?;
        check(code || (dll && entry == 0), "no executable PE entry point")?;
        let stack = if dll {
            0
        } else {
            page_size(image.u64(opt + 72)?.max(65536))?
        };
        check(stack <= 16 * 1024 * 1024, "oversized stack")?;
        let reloc = directory(5)?;
        check(
            flags & 1 == 0 || reloc.0 == 0,
            "contradictory PE relocation flags",
        )?;
        // A position-independent DLL can have no absolute addresses to fix.
        let movable = dll && flags & 1 == 0 && (reloc.0 != 0 || image.u16(opt + 70)? & 0x40 != 0);
        Ok(Self {
            image,
            head,
            span,
            sections,
            preferred,
            movable,
            reloc,
            base: preferred,
            entry,
            stack,
            exports: directory(0)?,
            imports: directory(1)?,
            tls: directory(9)?,
            delay: directory(13)?,
        })
    }

    fn section(&self, rva: u64, bytes: u64) -> Result<&Section> {
        let index = self.sections.partition_point(|s| s.start <= rva);
        let section = self
            .sections
            .get(index.checked_sub(1).ok_or(LAYOUT)?)
            .ok_or(LAYOUT)?;
        check(
            bytes > 0
                && rva
                    .checked_add(bytes)
                    .is_some_and(|end| end <= section.start + section.length),
            LAYOUT,
        )?;
        Ok(section)
    }

    /// Import and export records must fit in the file-backed, non-code part
    /// of a section. Never use the zero-filled tail to terminate a string.
    pub(super) fn table(&self, rva: u64, size: u64) -> Result<Image<'a>> {
        let s = self.section(rva, size)?;
        check(
            s.access != 5 && rva + size <= s.start + s.initialized,
            "invalid PE table",
        )?;
        Ok(Image(self.image.bytes(s.file + rva - s.start, size)?))
    }

    pub(super) fn name(&self, rva: u64, end: u64) -> Result<String> {
        let s = self.section(rva, 1)?;
        let limit = (s.start + s.initialized).min(end);
        check(rva < limit, "invalid PE name")?;
        let raw = self.table(rva, (limit - rva).min(256))?.0;
        let n = raw
            .iter()
            .position(|&b| b == 0)
            .ok_or("unterminated PE name")?;
        check(
            n != 0 && raw[..n].iter().all(|b| (32..=126).contains(b)),
            "invalid PE name",
        )?;
        String::from_utf8(raw[..n].to_vec()).map_err(|_| LAYOUT.into())
    }

    pub(super) fn exported_address(&self, rva: u64) -> Result<u64> {
        let s = self.section(rva, 1)?;
        check(
            s.access != 5 || rva < s.start + s.initialized,
            "invalid code export",
        )?;
        Ok(self.base + rva)
    }

    pub(super) fn writable(&self, rva: u64, bytes: u64) -> Result<()> {
        check(
            self.section(rva, bytes)?.access == 3,
            "expected writable PE data",
        )
    }

    pub(super) fn executable(&self, rva: u64) -> Result<()> {
        let s = self.section(rva, 1)?;
        check(
            s.access == 5 && rva < s.start + s.initialized,
            "expected executable PE code",
        )
    }

    /// Absolute VAs in TLS and delay thunks must refer to this image and
    /// agree with the actual DIR64 fixups. End-of-template can be one past.
    pub(super) fn relocated_rva(&self, field: u64) -> Result<Option<u64>> {
        let raw = self.table(field, 8)?.u64(0)?;
        let actual = qword(self.base + field)?;
        if raw == 0 {
            check(actual == 0, "unexpected PE pointer relocation")?;
            return Ok(None);
        }
        let rva = raw
            .checked_sub(self.preferred)
            .ok_or("invalid PE absolute pointer")?;
        check(
            rva <= self.span && self.base + rva == actual,
            "invalid or missing PE pointer relocation",
        )?;
        Ok(Some(rva))
    }

    pub(super) fn place(&self) -> Result<()> {
        let first = page_size(self.head)?;
        map(self.base, first)?;
        write(self.base, self.image.bytes(0, self.head)?)?;
        seal(self.base, first, 1)?;
        for s in &self.sections {
            map(self.base + s.start, s.pages)?;
            if s.initialized > 0 {
                write(
                    self.base + s.start,
                    self.image.bytes(s.file, s.initialized)?,
                )?;
            }
        }
        self.relocate()
    }

    fn relocate(&self) -> Result<()> {
        let (rva, size) = self.reloc;
        if size == 0 {
            return Ok(());
        }
        check(size <= 2 * 1024 * 1024, "PE relocation table too large")?;
        let table = self.table(rva, size)?;
        let mut fixes = Vec::new();
        let mut offset = 0;
        while offset < size {
            let page = table.u32(offset)?;
            let block = table.u32(offset + 4)?;
            check(
                page % PAGE == 0
                    && page < self.span
                    && block >= 8
                    && block % 4 == 0
                    && block <= size - offset,
                "invalid PE relocation block",
            )?;
            for i in ((offset + 8)..(offset + block)).step_by(2) {
                let item = table.u16(i)?;
                if item >> 12 == 0 {
                    continue; // IMAGE_REL_BASED_ABSOLUTE padding
                }
                check(item >> 12 == 10, "expected an AMD64 DIR64 relocation")?;
                let target = page + (item & 0xfff) as u64;
                let s = self.section(target, 8)?;
                check(
                    target + 8 <= s.start + s.initialized && fixes.len() < 131072,
                    "invalid PE relocation target",
                )?;
                fixes.push(target);
            }
            offset += block;
        }
        fixes.sort_unstable();
        check(
            fixes.windows(2).all(|p| p[0] + 8 <= p[1]),
            "overlapping DIR64 relocations",
        )?;
        if self.base != self.preferred {
            let delta = self.base.wrapping_sub(self.preferred);
            for target in fixes {
                let addr = self.base + target;
                store(addr, qword(addr)?.wrapping_add(delta))?;
            }
        }
        Ok(())
    }

    #[cfg(feature = "kapp")]
    pub(super) fn register(&self, space: &mut winmem::Space) -> Result<()> {
        let header = (self.base, self.base + page_size(self.head)?, 1);
        let sections = self
            .sections
            .iter()
            .map(|s| (self.base + s.start, self.base + s.start + s.pages, s.access));
        space.image(
            self.base,
            self.span,
            std::iter::once(header).chain(sections),
        );
        Ok(())
    }

    pub(super) fn finish(&self) -> Result<()> {
        for s in &self.sections {
            seal(self.base + s.start, s.pages, s.access)?;
        }
        Ok(())
    }
}

fn space(used: &[(u64, u64)], span: u64) -> Result<u64> {
    let mut base = 0x2_0000_0000;
    while let Some(&(_, end)) = used.iter().find(|&&(lo, hi)| base + span > lo && base < hi) {
        base = (end + 65535) & !65535;
    }
    region(base, span)?;
    Ok(base)
}

pub(super) fn private_space(
    objects: &[Object<'_>],
    reserved: Option<(u64, u64)>,
    span: u64,
) -> Result<u64> {
    let used = objects
        .iter()
        .map(|o| (o.base, o.base + o.span))
        .chain(reserved)
        .collect::<Vec<_>>();
    space(&used, span)
}

// Reserve the EXE, stack and all fixed images first. A whole image, including
// gaps, belongs to exactly one module. Fall back to disjoint 64 KiB bases.
pub(super) fn assign(objects: &mut [Object<'_>]) -> Result<()> {
    let mut used = vec![(STACK_TOP - objects[0].stack, STACK_TOP)];
    #[cfg(feature = "kapp")]
    used.push((winmem::SHARED, winmem::SHARED + PAGE));
    for movable in [false, true] {
        for object in objects.iter_mut().filter(|m| m.movable == movable) {
            let available = |base| {
                used.iter()
                    .all(|&(lo, hi)| base + object.span <= lo || hi <= base)
            };
            let mut base = object.preferred;
            if !available(base) {
                check(movable, "fixed PE images overlap")?;
                base = space(&used, object.span)?;
            }
            region(base, object.span)?;
            object.base = base;
            used.push((base, base + object.span));
        }
    }
    Ok(())
}
