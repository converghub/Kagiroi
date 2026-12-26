//! The little of ELF64 (little endian) that live versions need.

use anyhow::{Context, Result, ensure};

pub struct Section {
    pub name: String,
    pub kind: u32,
    pub address: u64,
    pub offset: usize,
    pub size: u64,
}

pub struct Symbol {
    pub name: String,
    pub address: u64,
    pub size: u64,
    /// 1 is data, 2 is code.
    pub kind: u8,
    /// 0 for a mark a linker script gave a fixed value.
    pub section: usize,
}

pub struct Elf {
    pub bytes: Vec<u8>,
    pub sections: Vec<Section>,
    pub symbols: Vec<Symbol>,
}

const NO_BITS: u32 = 8;
const ABSOLUTE: usize = 0xfff1;

pub fn number(bytes: &[u8], at: usize, width: usize) -> Option<u64> {
    let mut value = [0; 8];
    value
        .get_mut(..width)?
        .copy_from_slice(bytes.get(at..at.checked_add(width)?)?);
    Some(u64::from_le_bytes(value))
}

pub fn text(bytes: &[u8], at: usize) -> Option<&str> {
    let rest = bytes.get(at..)?;
    let end = rest.iter().position(|&byte| byte == 0)?;
    std::str::from_utf8(&rest[..end]).ok()
}

impl Elf {
    pub fn read(path: &std::path::Path) -> Result<Self> {
        let bytes = std::fs::read(path).with_context(|| path.display().to_string())?;
        Self::parse(bytes).with_context(|| path.display().to_string())
    }

    pub fn parse(bytes: Vec<u8>) -> Result<Self> {
        ensure!(
            bytes.starts_with(b"\x7fELF\x02\x01"),
            "not a 64-bit little-endian ELF file"
        );
        let short = "the ELF file is cut short";
        let field = |at, width| number(&bytes, at, width).context(short);
        let table = field(0x28, 8)? as usize;
        let (entry, count) = (field(0x3a, 2)? as usize, field(0x3c, 2)? as usize);
        let names = field(0x3e, 2)? as usize;
        let mut raw = Vec::new();
        for index in 0..count {
            let at = table + index * entry;
            raw.push((
                field(at, 4)? as usize,
                field(at + 4, 4)? as u32,
                field(at + 0x10, 8)?,
                field(at + 0x18, 8)? as usize,
                field(at + 0x20, 8)?,
                field(at + 0x28, 4)? as usize,
            ));
        }
        let strings = raw.get(names).context(short)?.3;
        let mut sections = Vec::new();
        for &(name, kind, address, offset, size, _) in &raw {
            sections.push(Section {
                name: text(&bytes, strings + name).context(short)?.to_owned(),
                kind,
                address,
                offset,
                size,
            });
        }
        let mut symbols = Vec::new();
        for &(_, kind, _, offset, size, link) in &raw {
            if kind != 2 {
                continue;
            }
            let strings = raw.get(link).context(short)?.3;
            for at in (offset..offset + size as usize).step_by(24) {
                let section = match field(at + 6, 2)? as usize {
                    0 => continue,
                    ABSOLUTE => 0,
                    section => section,
                };
                if section >= count {
                    continue;
                }
                symbols.push(Symbol {
                    name: text(&bytes, strings + field(at, 4)? as usize)
                        .context(short)?
                        .to_owned(),
                    address: field(at + 8, 8)?,
                    size: field(at + 16, 8)?,
                    kind: bytes[at + 4] & 15,
                    section,
                });
            }
        }
        Ok(Self {
            bytes,
            sections,
            symbols,
        })
    }

    pub fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|section| section.name == name)
    }

    /// The file's bytes of a section; none for one that only takes room.
    pub fn content(&self, section: &Section) -> &[u8] {
        if section.kind == NO_BITS {
            return &[];
        }
        self.bytes
            .get(section.offset..section.offset + section.size as usize)
            .unwrap_or_default()
    }

    /// The file's bytes behind an address of the running image.
    pub fn at(&self, address: u64, size: u64) -> Option<&[u8]> {
        let section = self.sections.iter().find(|section| {
            section.address != 0
                && section.kind != NO_BITS
                && section.address <= address
                && address + size <= section.address + section.size
        })?;
        let start = section.offset + (address - section.address) as usize;
        self.bytes.get(start..start + size as usize)
    }
}
