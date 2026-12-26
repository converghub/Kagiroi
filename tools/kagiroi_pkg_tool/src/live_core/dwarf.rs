//! The types of a build, read from its DWARF 4 debug information.
//!
//! Only what decides how data lies in memory is kept: names, sizes, offsets,
//! variants and what a pointer points to.

use super::elf::{Elf, number, text};
use anyhow::{Context, Result, bail, ensure};
use std::collections::HashMap;

pub mod tag {
    pub const ARRAY: u16 = 0x01;
    pub const ENUMERATION: u16 = 0x04;
    pub const PARAMETER: u16 = 0x05;
    pub const MEMBER: u16 = 0x0d;
    pub const POINTER: u16 = 0x0f;
    pub const COMPILE_UNIT: u16 = 0x11;
    pub const STRUCTURE: u16 = 0x13;
    pub const SUBROUTINE: u16 = 0x15;
    pub const TYPEDEF: u16 = 0x16;
    pub const UNION: u16 = 0x17;
    pub const VARIANT: u16 = 0x19;
    pub const SUBRANGE: u16 = 0x21;
    pub const BASE: u16 = 0x24;
    pub const CONST: u16 = 0x26;
    pub const ENUMERATOR: u16 = 0x28;
    pub const SUBPROGRAM: u16 = 0x2e;
    pub const TYPE_ARGUMENT: u16 = 0x2f;
    pub const VARIANT_PART: u16 = 0x33;
    pub const VARIABLE: u16 = 0x34;
    pub const NAMESPACE: u16 = 0x39;
}

pub const NONE: u32 = u32::MAX;

/// One entry. Entries of one unit follow each other in the order of the file,
/// so the parts of an entry are found through `parent` and `next`.
#[derive(Clone, Copy)]
pub struct Die<'a> {
    pub tag: u16,
    pub offset: u32,
    pub parent: u32,
    /// The entry behind this one and its parts.
    pub next: u32,
    pub name: &'a str,
    pub linkage: &'a str,
    /// Offset of the entry of its type.
    pub kind: Option<u32>,
    pub size: Option<u64>,
    pub align: Option<u64>,
    /// Offset in the whole, count of an array, or value of a variant.
    pub value: Option<u64>,
    pub address: Option<u64>,
    /// How the value follows from what lies at `address`, when it is not that.
    pub reading: &'a [u8],
    /// The entry this one completes, as an offset like `kind`; for the type
    /// of a trait's table, the type it is of.
    pub of: Option<u32>,
    pub declared: bool,
}

pub struct Dwarf<'a> {
    pub dies: Vec<Die<'a>>,
    at: HashMap<u32, u32>,
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn fixed(&mut self, width: usize) -> Result<u64> {
        let value = number(self.bytes, self.at, width).context("debug information is cut short")?;
        self.at += width;
        Ok(value)
    }

    fn leb(&mut self) -> Result<u64> {
        let mut value = 0;
        let mut shift = 0;
        loop {
            let byte = self.fixed(1)?;
            if shift < 64 {
                value |= (byte & 0x7f) << shift;
            }
            shift += 7;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
    }

    fn signed(&mut self) -> Result<u64> {
        let start = self.at;
        let value = self.leb()?;
        let bits = 7 * (self.at - start) as u32;
        let negative = self.bytes[self.at - 1] & 0x40 != 0;
        Ok(if negative && bits < 64 {
            value | (u64::MAX << bits)
        } else {
            value
        })
    }

    fn take(&mut self, length: u64) -> Result<&'a [u8]> {
        let end = self.at + length as usize;
        let part = self
            .bytes
            .get(self.at..end)
            .context("debug information is cut short")?;
        self.at = end;
        Ok(part)
    }
}

enum Value<'a> {
    Number(u64),
    Text(&'a str),
    /// An offset in this unit, or in all of the debug information.
    Entry(u64),
    Block(&'a [u8]),
}

fn value<'a>(
    form: u64,
    from: &mut Cursor<'a>,
    unit: usize,
    strings: &'a [u8],
) -> Result<Value<'a>> {
    Ok(match form {
        0x01 | 0x07 | 0x20 => Value::Number(from.fixed(8)?),
        0x05 => Value::Number(from.fixed(2)?),
        0x06 | 0x17 => Value::Number(from.fixed(4)?),
        0x0b | 0x0c => Value::Number(from.fixed(1)?),
        0x0d => Value::Number(from.signed()?),
        0x0f => Value::Number(from.leb()?),
        0x19 => Value::Number(1),
        0x08 => {
            let found = text(from.bytes, from.at).context("debug information is cut short")?;
            from.at += found.len() + 1;
            Value::Text(found)
        }
        0x0e => Value::Text(text(strings, from.fixed(4)? as usize).context("a name is missing")?),
        0x10 => Value::Entry(from.fixed(4)?),
        0x11 => Value::Entry(unit as u64 + from.fixed(1)?),
        0x12 => Value::Entry(unit as u64 + from.fixed(2)?),
        0x13 => Value::Entry(unit as u64 + from.fixed(4)?),
        0x14 => Value::Entry(unit as u64 + from.fixed(8)?),
        0x15 => Value::Entry(unit as u64 + from.leb()?),
        0x03 => {
            let length = from.fixed(2)?;
            Value::Block(from.take(length)?)
        }
        0x04 => {
            let length = from.fixed(4)?;
            Value::Block(from.take(length)?)
        }
        0x0a => {
            let length = from.fixed(1)?;
            Value::Block(from.take(length)?)
        }
        0x09 | 0x18 => {
            let length = from.leb()?;
            Value::Block(from.take(length)?)
        }
        other => bail!("unknown form {other:#x} in the debug information"),
    })
}

struct Shape {
    tag: u16,
    parts: bool,
    fields: Vec<(u64, u64)>,
}

fn shapes(bytes: &[u8], at: usize) -> Result<HashMap<u64, Shape>> {
    let mut from = Cursor { bytes, at };
    let mut found = HashMap::new();
    loop {
        let code = from.leb()?;
        if code == 0 {
            return Ok(found);
        }
        let tag = from.leb()? as u16;
        let parts = from.fixed(1)? != 0;
        let mut fields = Vec::new();
        loop {
            let field = (from.leb()?, from.leb()?);
            if field == (0, 0) {
                break;
            }
            fields.push(field);
        }
        found.insert(code, Shape { tag, parts, fields });
    }
}

impl<'a> Dwarf<'a> {
    pub fn read(elf: &'a Elf) -> Result<Self> {
        let part = |name| {
            elf.section(name)
                .map_or(&[][..], |section| elf.content(section))
        };
        let (info, abbreviations, strings) = (
            part(".debug_info"),
            part(".debug_abbrev"),
            part(".debug_str"),
        );
        ensure!(!info.is_empty(), "the build has no debug information");
        let mut dies: Vec<Die<'a>> = Vec::new();
        let mut known: HashMap<usize, HashMap<u64, Shape>> = HashMap::new();
        let mut from = Cursor { bytes: info, at: 0 };
        while from.at < info.len() {
            let unit = from.at;
            let length = from.fixed(4)? as usize;
            let end = unit + 4 + length;
            let version = from.fixed(2)?;
            ensure!(version == 4, "DWARF {version} where DWARF 4 is read");
            let shape_at = from.fixed(4)? as usize;
            ensure!(from.fixed(1)? == 8, "addresses are not 64 bits");
            if let std::collections::hash_map::Entry::Vacant(slot) = known.entry(shape_at) {
                slot.insert(shapes(abbreviations, shape_at)?);
            }
            let shapes = &known[&shape_at];
            // The entries whose parts are being read; `NONE` for one not kept.
            let mut open: Vec<u32> = Vec::new();
            while from.at < end {
                let offset = from.at;
                let code = from.leb()?;
                if code == 0 {
                    if let Some(done) = open.pop()
                        && done != NONE
                    {
                        dies[done as usize].next = dies.len() as u32;
                    }
                    if open.is_empty() {
                        break;
                    }
                    continue;
                }
                let shape = shapes.get(&code).context("an entry of unknown shape")?;
                let parent = open
                    .iter()
                    .rev()
                    .copied()
                    .find(|&one| one != NONE)
                    .unwrap_or(NONE);
                let mut die = Die {
                    tag: shape.tag,
                    offset: offset as u32,
                    parent,
                    next: 0,
                    name: "",
                    linkage: "",
                    kind: None,
                    size: None,
                    align: None,
                    value: None,
                    address: None,
                    reading: &[],
                    of: None,
                    declared: false,
                };
                for &(field, form) in &shape.fields {
                    let value = value(form, &mut from, unit, strings)?;
                    match (field, value) {
                        (0x03, Value::Text(name)) => die.name = name,
                        (0x6e, Value::Text(name)) => die.linkage = name,
                        (0x49, Value::Entry(kind)) => die.kind = Some(kind as u32),
                        // What this one completes: its declaration, or the
                        // function every inlined copy of it is of.
                        (0x47 | 0x31 | 0x1d, Value::Entry(whole)) => {
                            die.of = Some(whole as u32);
                        }
                        (0x0b, Value::Number(size)) => die.size = Some(size),
                        (0x88, Value::Number(align)) => die.align = Some(align),
                        // Offset in the whole, enumerator, variant, array length.
                        (0x38 | 0x1c | 0x16 | 0x37, Value::Number(number)) => {
                            die.value = Some(number)
                        }
                        (0x2f, Value::Number(last)) => die.value = Some(last.wrapping_add(1)),
                        (0x02, Value::Block(place)) if place.first() == Some(&3) => {
                            die.address = number(place, 1, 8);
                            die.reading = place.get(9..).unwrap_or_default();
                        }
                        (0x11, Value::Number(start)) if shape.tag == tag::SUBPROGRAM => {
                            die.address = Some(start);
                        }
                        (0x3c, Value::Number(_)) => die.declared = true,
                        _ => {}
                    }
                }
                let keep = match shape.tag {
                    tag::ARRAY
                    | tag::ENUMERATION
                    | tag::MEMBER
                    | tag::POINTER
                    | tag::STRUCTURE
                    | tag::SUBROUTINE
                    | tag::TYPEDEF
                    | tag::UNION
                    | tag::VARIANT
                    | tag::SUBRANGE
                    | tag::BASE
                    | tag::CONST
                    | tag::ENUMERATOR
                    | tag::SUBPROGRAM
                    | tag::TYPE_ARGUMENT
                    | tag::VARIANT_PART
                    | tag::NAMESPACE => true,
                    tag::PARAMETER => {
                        parent != NONE
                            && matches!(
                                dies[parent as usize].tag,
                                tag::SUBROUTINE | tag::SUBPROGRAM
                            )
                            && open.last() == Some(&parent)
                    }
                    tag::VARIABLE => die.address.is_some() || !die.linkage.is_empty(),
                    _ => false,
                };
                let index = dies.len() as u32;
                if keep {
                    die.next = index + 1;
                    dies.push(die);
                }
                if shape.parts {
                    open.push(if keep { index } else { NONE });
                } else if open.is_empty() {
                    break;
                }
            }
            from.at = end;
        }
        let at = dies
            .iter()
            .enumerate()
            .map(|(index, die)| (die.offset, index as u32))
            .collect();
        Ok(Self { dies, at })
    }

    pub fn die(&self, index: u32) -> &Die<'a> {
        &self.dies[index as usize]
    }

    /// The entry at an offset.
    pub fn at(&self, offset: u32) -> Option<u32> {
        self.at.get(&offset).copied()
    }

    pub fn target(&self, die: &Die<'_>) -> Option<u32> {
        self.at.get(&die.kind?).copied()
    }

    /// The direct parts of an entry.
    pub fn parts(&self, index: u32) -> impl Iterator<Item = u32> + '_ {
        let end = self.die(index).next;
        let mut at = index + 1;
        std::iter::from_fn(move || {
            (at < end).then(|| {
                let part = at;
                at = self.die(part).next.max(part + 1);
                part
            })
        })
    }

    /// The name with the modules it lies in.
    pub fn path(&self, index: u32) -> String {
        let mut names = vec![self.die(index).name];
        let mut at = self.die(index).parent;
        while at != NONE {
            let die = self.die(at);
            if die.tag != tag::COMPILE_UNIT && !die.name.is_empty() {
                names.push(die.name);
            }
            at = die.parent;
        }
        names.reverse();
        names.join("::")
    }
}
