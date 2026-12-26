//! Read all link metadata from the original file-backed PT_LOAD ranges.
//! A relocation must never change what a subsequent lookup will parse.
use super::*;

const NEEDED: u64 = 1;
const PLTRELSZ: u64 = 2;
const HASH: u64 = 4;
const STRTAB: u64 = 5;
const SYMTAB: u64 = 6;
const RELA: u64 = 7;
const RELASZ: u64 = 8;
const RELAENT: u64 = 9;
const STRSZ: u64 = 10;
const SYMENT: u64 = 11;
const INIT: u64 = 12;
const FINI: u64 = 13;
const SONAME: u64 = 14;
const PLTREL: u64 = 20;
const JMPREL: u64 = 23;
const INIT_ARRAY: u64 = 25;
const FINI_ARRAY: u64 = 26;
const INIT_ARRAYSZ: u64 = 27;
const FINI_ARRAYSZ: u64 = 28;
const FLAGS: u64 = 30;
const PREINIT_ARRAY: u64 = 32;
const PREINIT_ARRAYSZ: u64 = 33;
const RELRSZ: u64 = 35;
const RELR: u64 = 36;
const RELRENT: u64 = 37;
const GNU_HASH: u64 = 0x6fff_fef5;
const RELACOUNT: u64 = 0x6fff_fff9;
const FLAGS_1: u64 = 0x6fff_fffb;
pub(super) const MAX_SYMBOLS: u64 = 65536;
const TABLE: &str = "invalid ELF dynamic table";
const SYMBOL: &str = "invalid ELF symbol";
const HASH_TABLE: &str = "invalid ELF symbol hash table";

pub(super) fn needs_libraries(dynamic: Option<Image<'_>>) -> Result<bool> {
    let Some(d) = dynamic else { return Ok(false) };
    for row in d.0.chunks_exact(16) {
        match Image(row).u64(0)? {
            0 => return Ok(false),
            NEEDED => return Ok(true),
            _ => {}
        }
    }
    Err(TABLE.into())
}

pub(super) fn string<'a>(strings: Image<'a>, offset: u64, limit: usize) -> Result<&'a str> {
    let offset = usize::try_from(offset).map_err(|_| TABLE)?;
    let tail = strings.0.get(offset..).ok_or(TABLE)?;
    let len = tail
        .iter()
        .take(limit + 1)
        .position(|&b| b == 0)
        .ok_or("invalid ELF name")?;
    std::str::from_utf8(&tail[..len]).map_err(|_| "invalid ELF name".into())
}

pub(super) fn library_name<'a>(strings: Image<'a>, offset: u64) -> Result<&'a str> {
    let name = string(strings, offset, MAX_NAME)?;
    check(
        !name.is_empty()
            && name.as_bytes()[0].is_ascii_alphanumeric()
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b'+')),
        "invalid ELF library name",
    )?;
    Ok(name)
}

fn sysv_count(obj: &Object<'_>, addr: u64) -> Result<u64> {
    let h = obj.bytes(addr, 8)?;
    let buckets = h.u32(0)?;
    let count = h.u32(4)?;
    check(
        (1..=MAX_SYMBOLS).contains(&buckets) && (1..=MAX_SYMBOLS).contains(&count),
        HASH_TABLE,
    )?;
    let table = obj.bytes(addr + 8, (buckets + count) * 4)?;
    for row in table.0.chunks_exact(4) {
        check(Image(row).u32(0)? < count, HASH_TABLE)?;
    }
    Ok(count)
}

fn gnu_count(obj: &Object<'_>, addr: u64) -> Result<u64> {
    let h = obj.bytes(addr, 16)?;
    let buckets = h.u32(0)?;
    let first = h.u32(4)?;
    let words = h.u32(8)?;
    check(
        (1..=MAX_SYMBOLS).contains(&buckets)
            && (1..=MAX_SYMBOLS).contains(&first)
            && words.is_power_of_two()
            && words <= MAX_SYMBOLS,
        HASH_TABLE,
    )?;
    let offset = 16 + words * 8;
    let header = obj.bytes(addr, offset + buckets * 4)?;
    // GNU buckets refer to consecutive groups in dynsym. The last group's
    // low-bit terminator gives the count even without section headers.
    let mut last = 0;
    for i in 0..buckets {
        let index = header.u32(offset + i * 4)?;
        check(
            index == 0 || (first..MAX_SYMBOLS).contains(&index),
            HASH_TABLE,
        )?;
        last = last.max(index);
    }
    if last == 0 {
        return Ok(first);
    }
    let chain = addr + offset + buckets * 4;
    for i in last..MAX_SYMBOLS {
        if obj.bytes(chain + (i - first) * 4, 4)?.u32(0)? & 1 != 0 {
            return Ok(i + 1);
        }
    }
    Err(HASH_TABLE.into())
}

#[derive(Clone, Copy)]
pub(super) struct Symbol<'a> {
    pub name: &'a str,
    pub version: Option<version::Id<'a>>,
    pub non_default: bool,
    pub value: Option<u64>,
    pub owner: usize,
    pub size: u64,
    pub absolute: bool,
    pub kind: u8,
    pub weak: bool,
    pub exported: bool,
    pub local: bool,
}

impl<'a> Symbol<'a> {
    fn parse(
        obj: &Object<'_>,
        strings: Image<'a>,
        row: Image<'_>,
        owner: usize,
        tls: Option<&tls::Template>,
    ) -> Result<Self> {
        let name = string(strings, row.u32(0)?, 1024)?;
        let binding = row.0[4] >> 4;
        let kind = row.0[4] & 15;
        let visibility = row.0[5];
        let section = row.u16(6)?;
        let offset = row.u64(8)?;
        let size = row.u64(16)?;
        check(
            binding <= 2 && visibility <= 3,
            "unsupported ELF symbol binding",
        )?;
        if kind == 10 {
            check(
                (1..0xff00).contains(&section),
                "invalid ELF IFUNC definition",
            )?;
        }
        check(
            matches!(kind, 0..=2 | 6 | 10),
            "unsupported ELF symbol type",
        )?;
        let value = match section {
            0 => {
                check(offset == 0 && visibility == 0, SYMBOL)?;
                None
            }
            0xfff1 if kind != 6 => Some(offset), // SHN_ABS
            0xff00.. => return Err(SYMBOL.into()),
            _ if kind == 6 => {
                let block = tls.ok_or("missing ELF TLS block")?;
                check(
                    offset < block.size && size <= block.size - offset,
                    "invalid ELF TLS symbol",
                )?;
                Some(offset)
            }
            _ => {
                obj.segment(offset, size)?;
                let addr = obj.bias + offset;
                check(
                    kind != 2 || obj.executable(addr),
                    "invalid ELF function address",
                )?;
                check(
                    kind != 10 || obj.executable(addr),
                    "invalid ELF IFUNC address",
                )?;
                Some(addr)
            }
        };
        check(binding == 0 || !name.is_empty(), SYMBOL)?;
        Ok(Self {
            name,
            version: None,
            non_default: false,
            value,
            owner,
            size,
            absolute: section == 0xfff1,
            kind,
            weak: binding == 2,
            exported: value.is_some() && binding != 0 && matches!(visibility, 0 | 3),
            local: binding == 0 || visibility != 0,
        })
    }
}

// Discover the complete named input graph first. A missing library remains
// actionable even if the chosen executable later needs an unsupported ABI.
pub(super) struct Manifest<'a> {
    pub obj: Object<'a>,
    pub name: Option<&'a str>,
    pub needed: Vec<&'a str>,
    pub tags: BTreeMap<u64, u64>,
    pub strings: Image<'a>,
}

impl<'a> Manifest<'a> {
    pub fn parse(obj: Object<'a>, name: Option<&'a str>) -> Result<Self> {
        let table = obj.dynamic.ok_or("ELF requires a dynamic table")?;
        let mut offsets = Vec::new();
        let mut tags = BTreeMap::new();
        let mut terminated = false;
        for row in table.0.chunks_exact(16) {
            let tag = Image(row).u64(0)?;
            let value = Image(row).u64(8)?;
            match tag {
                0 => {
                    terminated = true;
                    break;
                }
                NEEDED => {
                    check(offsets.len() < MAX_LIBRARIES, "too many ELF dependencies")?;
                    offsets.push(value);
                    continue;
                }
                _ => {}
            }
            check(
                tags.insert(tag, value).is_none(),
                "duplicate ELF dynamic tag",
            )?;
        }
        check(terminated, TABLE)?;
        let get = |k| tags.get(&k).copied().ok_or(TABLE);
        let strings = obj.bytes(get(STRTAB)?, get(STRSZ)?)?;
        check(
            strings.0.first() == Some(&0) && strings.0.last() == Some(&0),
            TABLE,
        )?;
        if let (Some(expected), Ok(offset)) = (name, get(SONAME)) {
            check(
                library_name(strings, offset)? == expected,
                "ELF SONAME mismatch",
            )?;
        }
        let mut needed = Vec::new();
        for offset in offsets {
            let dep = library_name(strings, offset)?;
            check(!needed.contains(&dep), "duplicate ELF dependency")?;
            needed.push(dep);
        }
        Ok(Self {
            obj,
            name,
            needed,
            tags,
            strings,
        })
    }
}

pub(super) struct Module<'a> {
    pub obj: Object<'a>,
    pub versions: version::Versions<'a>,
    pub tls: Option<tls::Template>,
    pub symbols: Vec<Symbol<'a>>,
    pub rela: Image<'a>,
    pub plt: Image<'a>,
    pub relr: Image<'a>,
    tags: BTreeMap<u64, u64>,
}

impl<'a> Module<'a> {
    pub fn parse(
        manifest: Manifest<'a>,
        owner: usize,
        symbols_left: &mut u64,
        providers: &BTreeMap<&str, usize>,
    ) -> Result<Self> {
        let versions = version::Versions::parse(&manifest, owner, providers)?;
        let Manifest {
            obj,
            name,
            tags,
            strings,
            ..
        } = manifest;
        let tls = tls::Template::parse(&obj)?;
        for &tag in tags.keys() {
            match tag {
                // DT_PLTGOT, DT_RPATH, DT_DEBUG and DT_RUNPATH have no
                // side effects here. Bind eagerly, never search directories.
                PLTRELSZ | 3 | HASH | STRTAB | SYMTAB | RELA | RELASZ | RELAENT | STRSZ
                | SYMENT | INIT | SONAME | 15 | PLTREL | 21 | JMPREL | INIT_ARRAY
                | INIT_ARRAYSZ | 29 | FLAGS | PREINIT_ARRAY | PREINIT_ARRAYSZ | RELRSZ | RELR
                | RELRENT | GNU_HASH | RELACOUNT | FLAGS_1 | 24 => {}
                FINI | FINI_ARRAY | FINI_ARRAYSZ => {}
                22 => return Err("ELF text relocations are not supported".into()),
                0x6fff_fff0 | 0x6fff_fffc..=0x6fff_ffff => {}
                _ => return Err(format!("unsupported ELF dynamic tag {tag:#x}")),
            }
        }
        let get = |k| tags.get(&k).copied().ok_or(TABLE);
        check(
            get(FLAGS).unwrap_or(0) & !0x19 == 0 && get(FLAGS_1).unwrap_or(0) & !0x0800_0001 == 0,
            "unsupported ELF dynamic flags",
        )?;
        if name.is_some() {
            check(
                get(FLAGS_1).unwrap_or(0) & 0x0800_0000 == 0,
                "PIE is not an ELF library",
            )?;
            check(
                !tags.contains_key(&PREINIT_ARRAY) && !tags.contains_key(&PREINIT_ARRAYSZ),
                TABLE,
            )?;
        }
        let count = match (get(HASH), get(GNU_HASH)) {
            (Ok(a), Ok(b)) => {
                let n = sysv_count(&obj, a)?;
                check(n == gnu_count(&obj, b)?, HASH_TABLE)?;
                n
            }
            (Ok(a), _) => sysv_count(&obj, a)?,
            (_, Ok(b)) => gnu_count(&obj, b)?,
            _ => return Err("ELF lacks a dynamic symbol hash table".into()),
        };
        check(count <= *symbols_left, "too many ELF symbols")?;
        *symbols_left -= count;
        check(get(SYMENT)? == 24, SYMBOL)?;
        let symtab = obj.bytes(get(SYMTAB)?, count * 24)?;
        check(symtab.bytes(0, 24)? == [0; 24], SYMBOL)?;
        let mut symbols = Vec::with_capacity(count as usize);
        for row in symtab.0.chunks_exact(24) {
            symbols.push(Symbol::parse(
                &obj,
                strings,
                Image(row),
                owner,
                tls.as_ref(),
            )?);
        }
        versions.apply(&obj, &mut symbols)?;
        let rows = |addr, size, width| -> Result<Image<'a>> {
            match (get(addr), get(size)) {
                (Ok(base), Ok(len)) if len % width == 0 => obj.bytes(base, len),
                (Err(_), Err(_)) => Ok(Image(&[])),
                _ => Err("invalid ELF relocation table".into()),
            }
        };
        let rela = rows(RELA, RELASZ, 24u64)?;
        let plt = rows(JMPREL, PLTRELSZ, 24u64)?;
        let relr = rows(RELR, RELRSZ, 8u64)?;
        check(
            (rela.0.is_empty() || get(RELAENT)? == 24)
                && (plt.0.is_empty() || get(PLTREL)? == RELA)
                && (relr.0.is_empty() || get(RELRENT)? == 8),
            TABLE,
        )?;
        let relative = get(RELACOUNT).unwrap_or(0);
        check(relative <= rela.0.len() as u64 / 24, TABLE)?;
        for i in 0..relative {
            check(rela.u64(24 * i + 8)? == 8, TABLE)?;
        }
        Ok(Self {
            obj,
            versions,
            tls,
            symbols,
            rela,
            plt,
            relr,
            tags,
        })
    }

    pub fn search_path(&self) -> bool {
        self.tags.contains_key(&15)
            || self.tags.contains_key(&29)
            || self.tags.get(&FLAGS).is_some_and(|flags| flags & 1 != 0)
    }

    pub fn named(&self) -> bool {
        self.tags.contains_key(&SONAME)
    }

    // These bytes are used before any deferred resolver can run. Never
    // expose an unresolved pointer through a copied template or callback.
    pub fn indirect_target(&self, addr: u64) -> Result<bool> {
        if self.tls.as_ref().is_some_and(|t| t.overlaps(addr, 8)) {
            return Ok(false);
        }
        for (base, size) in [
            (PREINIT_ARRAY, PREINIT_ARRAYSZ),
            (INIT_ARRAY, INIT_ARRAYSZ),
            (FINI_ARRAY, FINI_ARRAYSZ),
        ] {
            if let (Some(&start), Some(&length)) = (self.tags.get(&base), self.tags.get(&size)) {
                let begin = self.obj.bias.checked_add(start).ok_or(TABLE)?;
                let end = begin.checked_add(length).ok_or(TABLE)?;
                if addr < end && addr + 8 > begin {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    pub fn preinit(&self, plan: &mut lifecycle::Plan) -> Result<()> {
        self.callbacks(None, PREINIT_ARRAY, PREINIT_ARRAYSZ, &mut plan.initializers)
    }

    pub fn callbacks_for_load(&self, plan: &mut lifecycle::Plan) -> Result<()> {
        self.callbacks(Some(INIT), INIT_ARRAY, INIT_ARRAYSZ, &mut plan.initializers)?;
        // Collect in initialization order. The linker reverses the whole
        // queue, including each FINI_ARRAY and the relative order of DSOs.
        self.callbacks(Some(FINI), FINI_ARRAY, FINI_ARRAYSZ, &mut plan.finalizers)
    }

    fn callbacks(
        &self,
        single: Option<u64>,
        start: u64,
        size: u64,
        output: &mut Vec<u64>,
    ) -> Result<()> {
        if let Some(&value) = single.and_then(|tag| self.tags.get(&tag)) {
            check(output.len() < 1024, "too many ELF callbacks")?;
            let address = self.obj.bias.checked_add(value).ok_or(TABLE)?;
            check(
                self.obj.executable(address),
                "invalid ELF initializer or finalizer",
            )?;
            output.push(address);
        }
        match (self.tags.get(&start), self.tags.get(&size)) {
            (None, None) => {}
            (Some(&addr), Some(&len)) => {
                check(
                    len % 8 == 0 && len / 8 + output.len() as u64 <= 1024,
                    "invalid ELF initializer array or finalizer array",
                )?;
                self.obj.segment(addr, len)?;
                for i in 0..len / 8 {
                    output.push(qword(self.obj.bias + addr + 8 * i)?);
                }
            }
            _ => return Err(TABLE.into()),
        }
        Ok(())
    }
}
