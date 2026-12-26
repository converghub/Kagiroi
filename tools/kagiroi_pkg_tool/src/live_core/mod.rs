//! New code for a program that keeps running.
//!
//! [`desktop`] and [`kernel`] go on with everything they hold when newer code
//! uses the same statics. `script` is the linker script that puts new code in
//! a free place and the statics where the started image has them; `pack`
//! checks that the result really is so and writes the file the running
//! program reads.
//!
//! The desktop also rebuilds what it holds where newer code lays it out
//! differently ([`shapes`]). The Kernel does not: a type whose data lies
//! differently waits for the next start. What cannot go on is told, not
//! guessed.

pub mod desktop;
mod dwarf;
mod elf;
pub mod kernel;
mod layout;
mod shapes;

use anyhow::{Context, Result, bail, ensure};
use dwarf::{Dwarf, tag};
use elf::Elf;
use kagiroi_pkg_format::live_code::word;
use layout::{Change, Layouts, Method, compare};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::Path;

/// The section the statics of the started image are in, in new code.
const KEPT: &str = ".kept";

/// A static of the started image, by the name every build gives it.
struct Kept<'a> {
    symbol: &'a str,
    section: usize,
    address: u64,
    size: u64,
}

/// The name without what differs from build to build: the unit it was
/// exported from, the hash of the crate, and the distances that count it. A
/// type of one field may stand for the field (`.0`).
fn pattern(symbol: &str) -> String {
    let symbol = match symbol.find(".llvm.") {
        Some(end) if symbol[end + 6..].bytes().all(|byte| byte.is_ascii_digit()) => &symbol[..end],
        _ => symbol,
    };
    let symbol = symbol.strip_suffix(".0").unwrap_or(symbol);
    if !symbol.starts_with("_R") {
        return symbol.to_owned();
    }
    let bytes = symbol.as_bytes();
    let mut out = String::with_capacity(symbol.len());
    let mut at = 0;
    while at < bytes.len() {
        let rest = &symbol[at..];
        // An identifier is copied whole: its length stands before it.
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits != 0 && bytes[at] != b'0' {
            let length: usize = rest[..digits].parse().unwrap_or(0);
            let end = (at + digits + length + usize::from(bytes.get(at + digits) == Some(&b'_')))
                .min(bytes.len());
            out.push_str(&symbol[at..end]);
            at = end;
            continue;
        }
        let tail = match bytes[at] {
            b'C' if bytes.get(at + 1) == Some(&b's') => 2,
            b'B' => 1,
            _ => 0,
        };
        let number = rest[tail..]
            .bytes()
            .take_while(u8::is_ascii_alphanumeric)
            .count();
        if tail != 0 && bytes.get(at + tail + number) == Some(&b'_') {
            out.push_str(&rest[..tail]);
            out.push_str("*_");
            at += tail + number + 1;
        } else {
            out.push(bytes[at] as char);
            at += 1;
        }
    }
    out
}

/// The statics of an image, in the order of their addresses.
fn statics<'a>(elf: &'a Elf, sections: &[&str]) -> Vec<Kept<'a>> {
    let mut found: Vec<Kept<'a>> = elf
        .symbols
        .iter()
        .filter(|symbol| {
            symbol.kind == 1
                && symbol.size != 0
                && sections.contains(&elf.sections[symbol.section].name.as_str())
        })
        .map(|symbol| Kept {
            symbol: &symbol.name,
            section: symbol.section,
            address: symbol.address,
            size: symbol.size,
        })
        .collect();
    found.sort_by_key(|one| (one.address, one.symbol));
    found.dedup_by_key(|one| (one.address, one.size));
    found
}

fn by_pattern<'a>(statics: &[Kept<'a>]) -> Result<HashMap<String, (u64, u64)>> {
    let mut found = HashMap::new();
    for one in statics {
        let name = pattern(one.symbol);
        if let Some((address, _)) = found.insert(name, (one.address, one.size)) {
            bail!("{} が {address:#x} にもある", one.symbol);
        }
    }
    Ok(found)
}

/// Names a static's own sections in a linker script.
fn kept_input(out: &mut String, name: &str) {
    for section in ["data", "bss"] {
        let _ = write!(
            out,
            ".{section}.{name} .{section}.{name}.llvm.* .{section}.{name}.0 .{section}.{name}.0.llvm.* "
        );
    }
}

/// An ELF that was not itself linked to go on in a running image.
fn started(path: &Path) -> Result<Elf> {
    let elf = Elf::read(path)?;
    ensure!(
        elf.section(KEPT).is_none(),
        "起動した版ではなく、動かしたまま入れるための版が渡された"
    );
    Ok(elf)
}

/// What a version is, beside its file.
#[derive(Debug)]
pub struct Report {
    pub bytes: Vec<u8>,
    pub kept: usize,
    pub new: usize,
    pub types: usize,
    pub words: usize,
    /// Statics whose type the build does not tell.
    pub untold: Vec<String>,
    /// Functions and methods the started version may have handed out that the
    /// new one does not have. A value that holds one keeps it out.
    pub lost: Vec<String>,
    /// Types whose running values are rebuilt.
    pub reshaped: Vec<String>,
    /// What people should know of that.
    pub news: Vec<String>,
}

/// Why a version waits for the next start.
#[derive(Debug, Default)]
pub struct NeedsRestart {
    /// In whole sentences.
    pub reasons: Vec<String>,
    pub types: Vec<Change>,
}

impl std::fmt::Display for NeedsRestart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "動かしたままでは替えられません。持っているデータの形が変わっています"
        )?;
        for one in self.reasons.iter().take(8) {
            write!(f, "\n  {one}")?;
        }
        for change in self.types.iter().take(8) {
            write!(
                f,
                "\n  {}: {}（{}）",
                change.name, change.what, change.through
            )?;
        }
        let more = self.reasons.len().saturating_sub(8) + self.types.len().saturating_sub(8);
        if more != 0 {
            write!(f, "\n  ほかに {more} か所")?;
        }
        Ok(())
    }
}

impl std::error::Error for NeedsRestart {}

/// The started image and the new code for it.
fn pair(base: &Path, live: &Path) -> Result<(Elf, Elf)> {
    std::thread::scope(|scope| {
        let base = scope.spawn(|| started(base));
        let live = Elf::read(live)?;
        Ok((base.join().expect("reading does not panic")?, live))
    })
}

/// Checks that new code goes on with the data of the started image as it is.
/// Gives the report without a file.
/// `sections` are those with statics of the started image.
fn compared(base: &Elf, live: &Elf, sections: &[&str]) -> Result<Report> {
    let (was, now) = types(base, live)?;
    let mut trouble = NeedsRestart::default();
    let started = statics(base, sections);
    let places = by_pattern(&started)?;
    let mut names: HashMap<String, &str> = HashMap::new();
    for one in &started {
        names.insert(pattern(one.symbol), one.symbol);
    }
    let was_layouts = Layouts::new(&was).with_methods(methods(base, &was));
    let now_layouts = Layouts::new(&now).with_methods(methods(live, &now));
    let mut roots = Vec::new();
    let mut untold = Vec::new();
    let (mut kept, mut new) = (0, 0);
    let mut grown = Vec::new();
    let mine = statics(live, &[KEPT, ".data", ".bss"]);
    for one in &mine {
        let name = pattern(one.symbol);
        let Some(&(address, size)) = places.get(&name) else {
            ensure!(
                live.sections[one.section].name != KEPT,
                "{} が起動した版の静的変数の間に置かれた",
                one.symbol
            );
            new += 1;
            continue;
        };
        if size != one.size {
            grown.push(format!(
                "静的変数 {} の大きさが {size} から {} バイトになりました",
                readable(one.symbol),
                one.size
            ));
        } else if grown.is_empty() {
            ensure!(address == one.address, "{} が動いた", one.symbol);
        }
        kept += 1;
        match (
            was_layouts.of_static(names[&name]),
            now_layouts.of_static(one.symbol),
        ) {
            (Some(a), Some(b)) => roots.push((format!("静的変数 {}", readable(one.symbol)), a, b)),
            _ => untold.push(readable(one.symbol)),
        }
    }
    let lies: HashMap<String, &dwarf::Die<'_>> = now_layouts
        .statics()
        .map(|(symbol, die)| (pattern(symbol), die))
        .collect();
    // Constants lie elsewhere in every version.
    let held = base
        .sections
        .iter()
        .filter(|section| sections.contains(&&*section.name))
        .map(|section| section.address..section.address + section.size)
        .collect::<Vec<_>>();
    for (symbol, before) in was_layouts.statics() {
        let (Some(old), Some(after)) = (before.address, lies.get(&pattern(symbol))) else {
            continue;
        };
        if !held.iter().any(|range| range.contains(&old)) {
            continue;
        }
        // 0: the new code does not use it. Behind one that grew, all moved.
        if grown.is_empty()
            && after.address != Some(0)
            && (after.address != Some(old) || after.reading != before.reading)
        {
            trouble.reasons.push(format!(
                "静的変数 {} を、コンパイラーが別の形で持つようになりました",
                readable(symbol)
            ));
        }
    }
    let (changes, types) = compare(&was_layouts, &now_layouts, &roots);
    trouble.types = changes;
    if trouble.types.is_empty() {
        trouble.reasons.append(&mut grown);
    }
    for one in &mine {
        // The compiler dropped parts of it.
        if now_layouts
            .of_static(one.symbol)
            .is_some_and(|kind| now_layouts.size(kind) != Some(one.size))
        {
            trouble.reasons.push(left_over(one.symbol));
        }
    }
    if !trouble.reasons.is_empty() || !trouble.types.is_empty() {
        return Err(trouble.into());
    }
    Ok(Report {
        bytes: Vec::new(),
        kept,
        new,
        types,
        words: 0,
        untold,
        lost: Vec::new(),
        reshaped: Vec::new(),
        news: Vec::new(),
    })
}

fn left_over(symbol: &str) -> String {
    format!("静的変数 {} の一部しか残っていません", readable(symbol))
}

/// The types of both builds.
fn types<'a>(base: &'a Elf, live: &'a Elf) -> Result<(Dwarf<'a>, Dwarf<'a>)> {
    std::thread::scope(|scope| {
        let was = scope.spawn(|| Dwarf::read(base));
        let now = Dwarf::read(live)?;
        Ok((was.join().expect("reading does not panic")?, now))
    })
}

/// A symbol's own name and the module before it, for people.
fn readable(symbol: &str) -> String {
    let name = pattern(symbol);
    let mut parts = Vec::new();
    let bytes = name.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let digits = name[at..].bytes().take_while(u8::is_ascii_digit).count();
        let length: usize = name[at..at + digits].parse().unwrap_or(0);
        let start = at + digits + usize::from(bytes.get(at + digits) == Some(&b'_'));
        if length != 0 && start + length <= bytes.len() {
            parts.push(&name[start..start + length]);
            at = start + length;
        } else {
            at += digits.max(1);
        }
    }
    if parts.is_empty() {
        return name;
    }
    parts[parts.len().saturating_sub(2)..].join("::")
}

/// The methods of every trait with a table, in the order of the table.
fn methods(elf: &Elf, dwarf: &Dwarf<'_>) -> BTreeMap<String, Vec<Method>> {
    let functions: HashMap<u64, u32> = dwarf
        .dies
        .iter()
        .enumerate()
        .filter(|(_, die)| die.tag == tag::SUBPROGRAM)
        .filter_map(|(index, die)| {
            Some((die.address.filter(|&address| address != 0)?, index as u32))
        })
        .collect();
    let method = |address: u64| {
        let mut index = functions.get(&address).copied();
        let mut found = Method {
            name: String::new(),
            types: Vec::new(),
        };
        while let Some(at) = index {
            let die = dwarf.die(at);
            if found.name.is_empty() {
                found.name = die.name.split('<').next().unwrap_or("").to_owned();
            }
            if found.types.is_empty() {
                let taken: Vec<_> = dwarf
                    .parts(at)
                    .filter(|&part| dwarf.die(part).tag == tag::PARAMETER)
                    .map(|part| dwarf.target(dwarf.die(part)))
                    .collect();
                if taken.iter().all(Option::is_some) && !taken.is_empty() {
                    found.types.push(dwarf.target(die));
                    found.types.extend(taken.into_iter().skip(1));
                }
            }
            index = die.of.and_then(|whole| dwarf.at(whole));
        }
        found
    };
    let mut found: BTreeMap<String, Vec<Method>> = BTreeMap::new();
    for die in &dwarf.dies {
        let (tag::VARIABLE, Some(address)) = (die.tag, die.address) else {
            continue;
        };
        let Some((_, subject)) = die
            .name
            .strip_suffix(">::{vtable}")
            .and_then(|name| name.rsplit_once(" as "))
        else {
            continue;
        };
        let size = dwarf
            .target(die)
            .and_then(|kind| dwarf.die(kind).size)
            .unwrap_or(0);
        let Some(table) = elf.at(address, size) else {
            continue;
        };
        // Behind drop, size and alignment.
        let methods: Vec<Method> = table
            .chunks_exact(8)
            .skip(3)
            .map(|entry| method(elf::number(entry, 0, 8).unwrap_or(0)))
            .collect();
        // One implementor may leave out what another tells.
        let known = |methods: &[Method]| methods.iter().map(|one| one.types.len()).sum::<usize>();
        match found.get_mut(subject) {
            Some(told) if known(told) >= known(&methods) => {}
            Some(told) => *told = methods,
            None => {
                found.insert(subject.to_owned(), methods);
            }
        }
    }
    found
}

/// Nothing of new code lies where no one put it.
fn no_other_sections(live: &Elf, kept: &[&str]) -> Result<()> {
    let known = [".text", ".rodata", ".data", ".bss"];
    let lost = live.sections.iter().find(|section| {
        let name = &&*section.name;
        section.address != 0 && section.size != 0 && !known.contains(name) && !kept.contains(name)
    });
    match lost {
        Some(section) => bail!("行き先の決まっていない区画 {} がある", section.name),
        None => Ok(()),
    }
}

fn section(elf: &Elf, name: &str) -> Result<(u64, u64)> {
    elf.section(name)
        .map(|section| (section.address, section.size))
        .with_context(|| format!("区画 {name} が無い"))
}

/// The mark of a lock or a borrow of `width` bytes at `address`.
fn mark(address: u64, width: u64) -> Option<u64> {
    matches!(width, 1 | 4 | 8).then(|| word(address, width as u16))
}

#[cfg(test)]
mod carry_tests;
#[cfg(test)]
mod tests;
