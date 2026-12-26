//! GNU symbol versions. Version indices are local to each object. Translate
//! them to a selected provider and a version name before binding anything.
use super::dynamic::{Manifest, Symbol, library_name, string};
use super::*;

const VERSYM: u64 = 0x6fff_fff0;
const VERDEF: u64 = 0x6fff_fffc;
const VERDEFNUM: u64 = 0x6fff_fffd;
const VERNEED: u64 = 0x6fff_fffe;
const VERNEEDNUM: u64 = 0x6fff_ffff;
const BAD: &str = "invalid versioned ELF symbols";
const LIMIT_ROWS: u64 = 4096;

pub(super) type Id<'a> = (usize, &'a str);

#[derive(Default)]
pub(super) struct Versions<'a> {
    pub provided: BTreeSet<&'a str>,
    pub required: BTreeSet<Id<'a>>,
    ids: BTreeMap<u16, Id<'a>>,
    versym: Option<u64>,
}

fn table(tags: &BTreeMap<u64, u64>, addr: u64, num: u64) -> Result<(u64, u64)> {
    match (tags.get(&addr), tags.get(&num)) {
        (None, None) => Ok((0, 0)),
        (Some(&base), Some(&count)) if (1..=LIMIT_ROWS).contains(&count) => Ok((base, count)),
        _ => Err(BAD.into()),
    }
}

// Each nonterminal next offset advances past the entire current record.
// Require a terminator at the advertised count as well as bounded PT_LOAD.
fn next(offset: u64, width: u64, more: bool) -> Result<()> {
    check(
        if more {
            offset >= width && offset % 4 == 0
        } else {
            offset == 0
        },
        BAD,
    )
}

fn version_name<'a>(strings: Image<'a>, offset: u64) -> Result<&'a str> {
    let name = string(strings, offset, 256)?;
    check(!name.is_empty(), BAD)?;
    Ok(name)
}

// Both vd_hash and vna_hash are the ELF (SysV) hash, even with DT_GNU_HASH.
fn hash(name: &str) -> u64 {
    let mut h = 0u32;
    for byte in name.bytes() {
        h = (h << 4).wrapping_add(u32::from(byte));
        let high = h & 0xf000_0000;
        h = (h ^ (high >> 24)) & !high;
    }
    u64::from(h)
}

impl<'a> Versions<'a> {
    pub fn parse(
        m: &Manifest<'a>,
        owner: usize,
        providers: &BTreeMap<&str, usize>,
    ) -> Result<Self> {
        let mut versions = Self::default();
        let (mut base, count) = table(&m.tags, VERDEF, VERDEFNUM)?;
        let (mut need, needed) = table(&m.tags, VERNEED, VERNEEDNUM)?;
        versions.versym = m.tags.get(&VERSYM).copied();
        check(versions.versym.is_some() || count + needed == 0, BAD)?;
        let mut remaining = LIMIT_ROWS;
        let mut parents = Vec::new();
        for i in 0..count {
            let rec = m.obj.bytes(base, 20)?;
            let flags = rec.u16(2)?;
            let id = rec.u16(4)?;
            let n = u64::from(rec.u16(6)?);
            let delta = rec.u32(16)?;
            check(
                rec.u16(0)? == 1
                    && flags & !3 == 0
                    && (1..0x8000).contains(&id)
                    && (id == 1) == (flags & 1 != 0)
                    && (1..=remaining).contains(&n),
                BAD,
            )?;
            remaining -= n;
            next(rec.u32(12)?, 20, true)?;
            let mut cursor = base + rec.u32(12)?;
            for j in 0..n {
                let aux = m.obj.bytes(cursor, 8)?;
                let name = version_name(m.strings, aux.u32(0)?)?;
                if j == 0 {
                    check(
                        rec.u32(8)? == hash(name)
                            && versions.ids.insert(id, (owner, name)).is_none(),
                        BAD,
                    )?;
                    if id > 1 {
                        check(versions.provided.insert(name), BAD)?;
                    }
                } else {
                    parents.push(name);
                }
                let step = aux.u32(4)?;
                next(step, 8, j + 1 < n)?;
                cursor += step;
            }
            next(delta, cursor + 8 - base, i + 1 < count)?;
            base += delta;
        }
        for name in parents {
            check(versions.provided.contains(name), BAD)?;
        }
        for i in 0..needed {
            let rec = m.obj.bytes(need, 16)?;
            let name = library_name(m.strings, rec.u32(4)?)?;
            check(
                m.needed.contains(&name),
                "ELF version provider is not a direct dependency",
            )?;
            let provider = *providers.get(name).ok_or(BAD)?;
            let n = u64::from(rec.u16(2)?);
            check(rec.u16(0)? == 1 && (1..=remaining).contains(&n), BAD)?;
            remaining -= n;
            let delta = rec.u32(12)?;
            next(rec.u32(8)?, 16, true)?;
            let mut cursor = need + rec.u32(8)?;
            for j in 0..n {
                let aux = m.obj.bytes(cursor, 16)?;
                let id = aux.u16(6)?;
                let name = version_name(m.strings, aux.u32(8)?)?;
                check(
                    aux.u16(4)? & !2 == 0
                        && (2..0x8000).contains(&id)
                        && aux.u32(0)? == hash(name)
                        && versions.ids.insert(id, (provider, name)).is_none()
                        && versions.required.insert((provider, name)),
                    BAD,
                )?;
                let step = aux.u32(12)?;
                next(step, 16, j + 1 < n)?;
                cursor += step;
            }
            next(delta, cursor + 16 - need, i + 1 < needed)?;
            need += delta;
        }
        Ok(versions)
    }

    pub fn apply(&self, obj: &Object<'_>, symbols: &mut [Symbol<'a>]) -> Result<()> {
        let Some(base) = self.versym else {
            return Ok(());
        };
        let table = obj.bytes(base, symbols.len() as u64 * 2)?;
        check(table.u16(0)? == 0, BAD)?;
        for (index, symbol) in symbols.iter_mut().enumerate() {
            let raw = table.u16(index as u64 * 2)?;
            match raw {
                0 => {
                    symbol.exported = false;
                    // TLS relaxation can leave an unused undefined entry
                    // such as __tls_get_addr with VER_NDX_LOCAL. It cannot
                    // resolve against another image. A relocation requiring
                    // that local value will fail in resolve().
                    if symbol.value.is_some() || !symbol.weak {
                        symbol.local = true;
                    }
                }
                1 => {}
                _ => {
                    let id = raw & 0x7fff;
                    check(id > 1, BAD)?;
                    let key = *self.ids.get(&id).ok_or(BAD)?;
                    check(key.0 != symbol.owner || symbol.value.is_some(), BAD)?;
                    symbol.version = Some(key);
                    symbol.non_default = raw & 0x8000 != 0;
                }
            }
        }
        Ok(())
    }
}
