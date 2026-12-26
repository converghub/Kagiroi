//! New code for a desktop (DisplayOS) that keeps running, as the file it reads
//! (`kagiroi_pkg_format::live_code`).
//!
//! Where newer code lays data out differently, the desktop rebuilds the values
//! it holds before the new code runs. How follows from the shapes of both
//! versions, which the file brings along (`kagiroi_pkg_format::live_data`).
//! A static that itself changed its shape cannot stay where the started image
//! has it. The new code then needs a place of its own for it, and a build that
//! gives it one: [`Packed::Again`].

use super::elf::Elf;
use super::layout::Layouts;
use super::shapes::{self, Start};
use super::{
    KEPT, NeedsRestart, Report, by_pattern, kept_input, left_over, methods, no_other_sections,
    pair, pattern, readable, section, started, statics, types,
};
use anyhow::{Context, Result, ensure};
use kagiroi_pkg_format::live_code::{Access, BLOCK, LiveCode, PAGE, SLOTS, Segment};
use kagiroi_pkg_format::live_data::{News, Plan, Shapes};
use sha2::{Digest as _, Sha256};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

/// The step function every version exports.
const ENTRY: &str = "live_turn_v1";
/// Where a started desktop begins. New code never runs it, but goes on with
/// what it made: the functions it handed out and the methods of its objects
/// have to be there.
const START: &str = "_start";
/// What the main loop holds, which no static does.
const HELD: &str = "displayos::root::runtime::loop::live::Held";
/// The sections with statics of a started image.
const SECTIONS: [&str; 2] = [".data", ".bss"];
/// Statics that code of the started version goes on using, whichever version
/// runs: those of the change of versions itself, and the heap.
const FIXED: [&str; 3] = [
    "7runtime4loop4live",
    "7runtime4loop5watch",
    "16GLOBAL_ALLOCATOR",
];

/// The linker script for new code at `slot`, for a desktop started from
/// `base`. The statics `moved` (as [`Packed::Again`] names them) get a place in
/// the new code.
pub fn script(base: &Path, slot: u64, moved: &[String]) -> Result<String> {
    ensure!(
        slot.is_multiple_of(BLOCK) && SLOTS.contains(&slot),
        "{slot:#x} には置けない"
    );
    linked_at(&started(base)?, slot, moved)
}

pub(super) fn linked_at(base: &Elf, slot: u64, moved: &[String]) -> Result<String> {
    let kept = statics(base, &SECTIONS);
    by_pattern(&kept)?;
    let (first, last) = (
        kept.first().context("静的変数が無い")?,
        kept.last().context("静的変数が無い")?,
    );
    let moved: HashSet<&str> = moved.iter().map(String::as_str).collect();
    let mut out = String::from(
        "PHDRS { text PT_LOAD FLAGS(5); rodata PT_LOAD FLAGS(4); data PT_LOAD FLAGS(6); kept PT_NULL; }\n",
    );
    let _ = write!(
        out,
        "ENTRY({ENTRY})\nEXTERN({START})\nSECTIONS {{\n  .kept {:#x} (NOLOAD) : {{\n",
        first.address & !(PAGE - 1)
    );
    for one in &kept {
        let name = pattern(one.symbol);
        if moved.contains(name.as_str()) {
            continue;
        }
        // One that grew moves the next ones: `pack` says which it was.
        let _ = write!(out, "    . = MAX(., {:#x}); *(", one.address);
        kept_input(&mut out, &name);
        out.push_str(")\n");
    }
    let _ = write!(
        out,
        "    . = MAX(., {:#x});
  }} :kept
  . = {slot:#x};
  __executable_start = .;
  .text : {{ *(.text .text.*) }} :text
  .rodata ALIGN(2M) : {{ *(.rodata .rodata.*) KEEP(*(.live_start)) }} :rodata
  .data ALIGN(2M) : {{ QUAD(0) *(.data .data.*) *(.got .got.*) }} :data
  .bss : {{ *(.bss .bss.*) *(COMMON) }} :data
  _end = .;
  /DISCARD/ : {{ *(.eh_frame*) *(.note*) *(.comment) }}
}}
",
        last.address + last.size
    );
    Ok(out)
}

/// What [`pack`] found.
#[derive(Debug)]
pub enum Packed {
    Done(Report),
    /// The new code has to be built once more, with a [`script`] that gives
    /// these statics a place of their own.
    Again(Vec<String>),
}

/// Checks new code against the started image and writes its file.
pub fn pack(base: &Path, live: &Path) -> Result<Packed> {
    let (base, live) = pair(base, live)?;
    Ok(match Checked::new(&base, &live, HELD)? {
        Ok(mut checked) => {
            checked.report.bytes = file(&base, &live, &checked)?;
            Packed::Done(checked.report)
        }
        Err(again) => Packed::Again(again),
    })
}

/// New code that can go on with what the started version made.
pub(super) struct Checked {
    pub(super) was: Shapes,
    pub(super) now: Shapes,
    /// The marks of every lock in a static.
    pub(super) words: Vec<u64>,
    pub(super) report: Report,
}

/// The statics of one version, for its table.
struct Told<'a> {
    starts: Vec<Start<'a>>,
    /// Those the compiler dropped parts of, and those of unknown type.
    parts: Vec<&'a str>,
    untold: Vec<&'a str>,
}

impl<'a> Told<'a> {
    fn new(elf: &'a Elf, layouts: &Layouts<'_>, sections: &[&str]) -> Self {
        let mut found = Self {
            starts: Vec::new(),
            parts: Vec::new(),
            untold: Vec::new(),
        };
        for one in statics(elf, sections) {
            match layouts.of_static(one.symbol) {
                Some(kind) if layouts.size(kind) == Some(one.size) => found.starts.push(Start {
                    symbol: one.symbol,
                    say: readable(one.symbol),
                    address: one.address,
                    kind,
                }),
                Some(_) => found.parts.push(one.symbol),
                None => found.untold.push(one.symbol),
            }
        }
        found
    }
}

impl Checked {
    /// `held` is the type of what the main loop holds. The inner error names
    /// the statics that need a place in the new code.
    pub(super) fn new(base: &Elf, live: &Elf, held: &str) -> Result<Result<Self, Vec<String>>> {
        let (was, now) = types(base, live)?;
        let was_layouts = Layouts::new(&was).with_methods(methods(base, &was));
        let now_layouts = Layouts::new(&now).with_methods(methods(live, &now));
        let places = by_pattern(&statics(base, &SECTIONS))?;
        let mine = statics(live, &[KEPT, ".data", ".bss"]);
        by_pattern(&mine)?;
        let kept = section(live, KEPT)?;
        let at_home = |address: u64| (kept.0..kept.0 + kept.1).contains(&address);
        let mut displaced = Vec::new();
        let mut end = 0;
        for one in &mine {
            let place = places.get(&pattern(one.symbol));
            if at_home(one.address) {
                let (address, _) = place.with_context(|| {
                    format!("{} が起動した版の静的変数の間に置かれた", one.symbol)
                })?;
                // The compiler wants it on a rounder address than before. One
                // that only had to make room for others touches the one before.
                if *address != one.address && one.address > end {
                    displaced.push(one.symbol);
                }
                end = one.address + one.size;
            }
        }
        let mut reasons = held_otherwise(base, &was_layouts, &now_layouts);
        let told = Told::new(live, &now_layouts, &[KEPT, ".data", ".bss"]);
        reasons.extend(told.parts.iter().map(|symbol| left_over(symbol)));
        let before = Told::new(base, &was_layouts, &SECTIONS);
        let started = shapes::table(
            base,
            &was_layouts,
            &before.starts,
            Some(was_layouts.of_name(held).context(
                "起動した版が、動かしたままの組み替えに対応していない（起動し直すと対応する）",
            )?),
        )?;
        let mut shapes = shapes::table(
            live,
            &now_layouts,
            &told.starts,
            Some(
                now_layouts
                    .of_name(held)
                    .with_context(|| format!("新しい版に {held} が無い"))?,
            ),
        )?;
        // The new code brings no bytes for the statics that stay where they
        // are. What they began with is in the started image.
        let began: HashMap<u64, usize> = (0..started.roots.len())
            .map(|index| (started.roots[index].name, index))
            .collect();
        for index in 0..shapes.roots.len() {
            let root = &shapes.roots[index];
            if let Some(&first) = began.get(&root.name)
                && at_home(root.at)
                && started.shape(started.roots[first].of).size == shapes.shape(root.of).size
            {
                shapes.roots[index].image = started.roots[first].image.clone();
            }
        }
        // Nothing but their size tells whether these are still the same.
        for one in &mine {
            if at_home(one.address)
                && told.untold.contains(&one.symbol)
                && places
                    .get(&pattern(one.symbol))
                    .is_some_and(|(_, size)| *size != one.size)
            {
                reasons.push(format!(
                    "静的変数 {} の大きさが変わりました（型が分からず、組み替えられません）",
                    readable(one.symbol)
                ));
            }
        }
        let mut plan = Plan::new(&started, &shapes);
        reasons.extend(plan.troubles());
        let mut again = Vec::new();
        let mut outgrown: Vec<&str> = plan
            .outgrown()
            .filter(|&index| at_home(shapes.roots[index].at))
            .map(|index| told.starts[index].symbol)
            .collect();
        if outgrown.is_empty() {
            outgrown = displaced;
        }
        for symbol in outgrown {
            if FIXED.iter().any(|name| symbol.contains(name)) {
                reasons.push(format!(
                    "静的変数 {} は、起動した版も使い続けます",
                    readable(symbol)
                ));
            } else {
                again.push(pattern(symbol));
            }
        }
        // A part of a static that is whole in the other version.
        let halves: HashSet<String> = before.parts.iter().map(|one| pattern(one)).collect();
        for one in &told.starts {
            if halves.contains(&pattern(one.symbol)) {
                reasons.push(left_over(one.symbol));
            }
        }
        if !reasons.is_empty() {
            return Err(NeedsRestart {
                reasons,
                ..NeedsRestart::default()
            }
            .into());
        }
        if !again.is_empty() {
            return Ok(Err(again));
        }
        let mut words = Vec::new();
        for one in &told.starts {
            now_layouts.held(one.kind, one.address, &mut words);
        }
        words.sort_unstable();
        words.dedup();
        let kept = mine.iter().filter(|one| at_home(one.address)).count();
        let report = Report {
            bytes: Vec::new(),
            kept,
            new: mine.len() - kept,
            types: shapes.shapes.len(),
            words: words.len(),
            untold: told.untold.iter().map(|symbol| readable(symbol)).collect(),
            lost: lost(base, &was_layouts, &started, &shapes),
            reshaped: plan.reshaped(),
            news: plan.news().iter().map(sentence).collect(),
        };
        Ok(Ok(Self {
            was: started,
            now: shapes,
            words,
            report,
        }))
    }
}

/// Statics the compiler keeps in another form than the source says, and in
/// another one than before.
fn held_otherwise(base: &Elf, was: &Layouts<'_>, now: &Layouts<'_>) -> Vec<String> {
    let lies: HashMap<String, _> = now
        .statics()
        .map(|(symbol, die)| (pattern(symbol), die))
        .collect();
    // Constants lie elsewhere in every version.
    let held: Vec<_> = base
        .sections
        .iter()
        .filter(|section| SECTIONS.contains(&&*section.name))
        .map(|section| section.address..section.address + section.size)
        .collect();
    let mut found = Vec::new();
    for (symbol, before) in was.statics() {
        let (Some(old), Some(after)) = (before.address, lies.get(&pattern(symbol))) else {
            continue;
        };
        // 0: the new code does not use it.
        if held.iter().any(|range| range.contains(&old))
            && after.address != Some(0)
            && after.reading != before.reading
        {
            found.push(format!(
                "静的変数 {} を、コンパイラーが別の形で持つようになりました",
                readable(symbol)
            ));
        }
    }
    found.sort();
    found
}

/// See [`Report::lost`].
fn lost(base: &Elf, layouts: &Layouts<'_>, was: &Shapes, now: &Shapes) -> Vec<String> {
    let there: HashSet<u64> = now.code.iter().map(|code| code.name).collect();
    // A place is known when one of its names is.
    let known: HashSet<u64> = was
        .code
        .iter()
        .filter(|code| there.contains(&code.name))
        .map(|code| code.at)
        .collect();
    let gone: HashSet<u64> = was.code.iter().map(|code| code.at).collect();
    let gone: HashSet<u64> = gone.difference(&known).copied().collect();
    let functions = base
        .symbols
        .iter()
        .filter(|symbol| symbol.kind == 2 && gone.contains(&symbol.address))
        .map(|symbol| readable(&symbol.name));
    let tables = layouts.tables_at(&gone);
    let mut found: Vec<String> = functions.chain(tables).collect();
    found.sort();
    found.dedup();
    found
}

fn sentence(news: &News) -> String {
    match news {
        News::Added {
            whole,
            field,
            start,
        } => format!("{whole} に欄 {field} が増えます（{start} から始まります）"),
        News::Replaced {
            whole,
            field,
            start,
        } => format!("{whole} の欄 {field} は別の型になりました（{start} から始め直します）"),
        News::Dropped { whole, field } => format!("{whole} の欄 {field} がなくなります"),
        News::Restarted { root } => format!("{root} は別の型になりました（はじめの値に戻ります）"),
    }
}

fn file(base: &Elf, live: &Elf, checked: &Checked) -> Result<Vec<u8>> {
    no_other_sections(live, &[KEPT])?;
    let mut hash = Sha256::new();
    let mut ranges = [(0, 0); 2];
    for (range, name) in ranges.iter_mut().zip([".text", ".rodata"]) {
        *range = section(base, name)?;
        hash.update(base.content(base.section(name).context("区画が無い")?));
    }
    let (text, rodata) = (section(live, ".text")?, section(live, ".rodata")?);
    let data = section(live, ".data")?;
    let end = section(live, ".bss").map_or(data.0 + data.1, |(start, size)| start + size);
    let mut offset = PAGE;
    let mut place = |access, address, file: u64, size| {
        let segment = Segment {
            access,
            address,
            offset,
            file,
            size,
        };
        offset = (offset + file).next_multiple_of(PAGE);
        segment
    };
    let shapes = [checked.was.encode(), checked.now.encode()];
    let head = LiveCode {
        entry: live
            .symbols
            .iter()
            .find(|symbol| symbol.name == ENTRY)
            .with_context(|| format!("{ENTRY} が無い"))?
            .address,
        base: ranges,
        base_digest: hash.finalize().into(),
        segments: [
            place(Access::Code, text.0, text.1, text.1),
            place(Access::Constants, rodata.0, rodata.1, rodata.1),
            place(Access::Data, data.0, data.1, end - data.0),
        ],
        words: checked.words.len(),
        shapes: [shapes[0].len() as u64, shapes[1].len() as u64],
    };
    let mut bytes = head
        .encode()
        .map_err(|why| anyhow::anyhow!("新しいコードの形: {why}"))?;
    for (segment, name) in head.segments.iter().zip([".text", ".rodata", ".data"]) {
        bytes.resize(segment.offset as usize, 0);
        bytes.extend_from_slice(live.content(live.section(name).context("区画が無い")?));
    }
    bytes.resize(head.words_offset() as usize, 0);
    for word in &checked.words {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    bytes.extend(shapes.into_iter().flatten());
    ensure!(
        bytes.len() as u64 == head.bytes(),
        "ファイルの長さが合わない"
    );
    Ok(bytes)
}
