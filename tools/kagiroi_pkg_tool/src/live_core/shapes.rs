//! The table of a version's data shapes (`kagiroi_pkg_format::live_data`),
//! from its debug information.
//!
//! Only what the statics and the main loop lead to is in it. The containers of
//! the standard library and of `heapless` and `spin` are told apart by name
//! here, so that the desktop only sees how they hold their items.

use super::dwarf::{Die, tag};
use super::elf::{Elf, number};
use super::layout::Layouts;
use super::pattern;
use anyhow::{Context, Result, ensure};
use kagiroi_pkg_format::live_data::{
    Code, Field, Form, Id, Live, Root, Shape, Shapes, Slot, Tree, Variant, Word,
};
use sha2::{Digest as _, Sha256};
use std::collections::{HashMap, HashSet};

/// Where a value of the running version begins.
pub struct Start<'a> {
    pub symbol: &'a str,
    pub say: String,
    pub address: u64,
    pub kind: u32,
}

pub fn print(text: &str) -> u64 {
    let hash = Sha256::digest(text);
    u64::from_le_bytes(hash[..8].try_into().expect("a hash is longer"))
}

/// A path without the arguments of its types.
pub fn bare(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut depth = 0u32;
    let mut before = ' ';
    for one in path.chars() {
        match one {
            '<' => depth += 1,
            '>' if before == '-' => {
                if depth == 0 {
                    out.push(one);
                }
            }
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(one),
            _ => {}
        }
        before = one;
    }
    out
}

/// A type as the source would name it with everything in scope.
pub fn short(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut word = 0;
    let mut chars = path.chars().peekable();
    while let Some(one) = chars.next() {
        if one == ':' && chars.peek() == Some(&':') {
            chars.next();
            out.truncate(word);
            continue;
        }
        out.push(one);
        if !(one.is_alphanumeric() || matches!(one, '_' | '#' | '{' | '}')) {
            word = out.len();
        }
    }
    out.replace(", Global>", ">")
}

struct Making<'a> {
    layouts: &'a Layouts<'a>,
    elf: &'a Elf,
    words: HashMap<String, Word>,
    ids: HashMap<u32, Id>,
    open: Vec<u32>,
    shapes: Vec<Shape>,
    /// Start values by type and field; no field for a whole value.
    starts: HashMap<(String, String), Box<[u8]>>,
    /// The signatures of the function pointers that were reached.
    functions: HashSet<String>,
    subjects: HashSet<String>,
}

const START: &str = "kagiroi_pkg_format::live_data::start::LiveStart";
/// Zero is no value of these.
const NO_ZERO: [&str; 5] = [
    "core::ptr::non_null::NonNull",
    "core::ptr::unique::Unique",
    "core::ptr::alignment::Alignment",
    "core::num::nonzero::NonZero",
    "core::num::niche_types::NonZero",
];
const LIBRARIES: [&str; 6] = [
    "core::",
    "alloc::",
    "std::",
    "heapless::",
    "spin::",
    "hash32::",
];
/// What the Kernel and devices share with a program: the types of the ABI, and
/// whole pages.
const SHARED: &str = "abi::";
const SHARED_ALIGN: u32 = 4096;

/// The shapes everything in `starts` leads to; `state` is what the main loop
/// holds.
pub fn table(
    elf: &Elf,
    layouts: &Layouts<'_>,
    roots: &[Start<'_>],
    state: Option<u32>,
) -> Result<Shapes> {
    let mut making = Making {
        layouts,
        elf,
        words: HashMap::new(),
        ids: HashMap::new(),
        open: Vec::new(),
        shapes: Vec::new(),
        starts: starts(elf, layouts)?,
        functions: HashSet::new(),
        subjects: HashSet::new(),
    };
    let mut found = Shapes::default();
    for root in roots {
        found.roots.push(Root {
            name: print(&pattern(root.symbol)),
            say: making.word(&root.say),
            at: root.address,
            of: making.id(root.kind),
            image: image(elf.at(root.address, layouts.size(root.kind).unwrap_or(0))),
        });
    }
    found.state = state.map(|state| making.id(state));
    making.all()?;
    // A table in the data leads to the type behind it, and that to more.
    let mut told = 0;
    loop {
        found.code = making.code();
        making.all()?;
        let now = making.shapes.len() + making.functions.len() + making.subjects.len();
        if now == told {
            break;
        }
        told = now;
    }
    found.shapes = making.shapes;
    let mut words: Vec<(String, Word)> = making.words.into_iter().collect();
    words.sort_by_key(|(_, at)| *at);
    found.words = words.into_iter().map(|(word, _)| word).collect();
    merge(&mut found);
    Ok(found)
}

/// What of a static's first value is not zero.
fn image(bytes: Option<&[u8]>) -> Vec<(u32, Box<[u8]>)> {
    let bytes = bytes.unwrap_or_default();
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(skip) = bytes[at..].iter().position(|&byte| byte != 0) {
        let start = at + skip;
        // A short gap costs less than a new entry.
        let end = bytes[start..]
            .windows(8)
            .position(|part| part.iter().all(|&byte| byte == 0))
            .map_or(bytes.len(), |length| start + length);
        found.push((start as u32, bytes[start..end].into()));
        at = end;
    }
    found
}

/// The start values the source gives (`live_start!`).
fn starts(elf: &Elf, layouts: &Layouts<'_>) -> Result<HashMap<(String, String), Box<[u8]>>> {
    let mut found = HashMap::new();
    for (symbol, die) in layouts.statics() {
        let (Some(address), Some(kind)) = (die.address, layouts.dwarf.target(die)) else {
            continue;
        };
        let kind = layouts.plain(kind);
        if address == 0 || bare(&layouts.dwarf.path(kind)) != START {
            continue;
        }
        let told = || format!("はじめの値 {symbol} が読めない");
        let whole = layouts
            .dwarf
            .parts(kind)
            .find(|&part| {
                let die = layouts.dwarf.die(part);
                die.tag == tag::TYPE_ARGUMENT && die.name == "Whole"
            })
            .and_then(|part| layouts.dwarf.target(layouts.dwarf.die(part)))
            .with_context(told)?;
        let (field, _) = layouts
            .place(kind, &["field", "data_ptr"])
            .with_context(told)?;
        let (length, _) = layouts
            .place(kind, &["field", "length"])
            .with_context(told)?;
        let (value, of) = layouts.place(kind, &["value"]).with_context(told)?;
        let word = |at| {
            elf.at(address + at, 8)
                .and_then(|bytes| number(bytes, 0, 8))
        };
        let (at, length) = (
            word(field).with_context(told)?,
            word(length).with_context(told)?,
        );
        let name = match length {
            0 => "",
            _ => std::str::from_utf8(elf.at(at, length).with_context(told)?)?,
        };
        let size = layouts.size(of).with_context(told)?;
        let bytes = elf.at(address + value, size).with_context(told)?;
        found.insert(
            (layouts.dwarf.path(layouts.plain(whole)), name.to_owned()),
            bytes.into(),
        );
    }
    Ok(found)
}

impl<'a> Making<'a> {
    fn word(&mut self, text: &str) -> Word {
        let next = self.words.len() as Word;
        *self.words.entry(text.to_owned()).or_insert(next)
    }

    fn id(&mut self, index: u32) -> Id {
        let index = self.layouts.plain(index);
        let next = self.ids.len() as Id;
        *self.ids.entry(index).or_insert_with(|| {
            self.open.push(index);
            next
        })
    }

    fn all(&mut self) -> Result<()> {
        let mut made: Vec<(Id, Shape)> = Vec::new();
        while let Some(index) = self.open.pop() {
            let id = self.ids[&index];
            made.push((id, self.shape(index)?));
        }
        made.sort_by_key(|(id, _)| *id);
        self.shapes.extend(made.into_iter().map(|(_, shape)| shape));
        ensure!(self.shapes.len() == self.ids.len(), "形の番号が合わない");
        Ok(())
    }

    fn shape(&mut self, index: u32) -> Result<Shape> {
        let path = self.layouts.dwarf.path(index);
        let name = bare(&path);
        let size = self.layouts.size(index);
        let form = match size {
            Some(_) => self.form(index, &path, &name)?,
            None => Form::Unknown {
                pointers: true,
                inside: print(&path),
            },
        };
        let align = self.layouts.align(index).max(1) as u32;
        let library = LIBRARIES.iter().any(|one| name.starts_with(one));
        let start = self.starts.get(&(path.clone(), String::new())).cloned();
        Ok(Shape {
            name: print(&name),
            say: self.word(&short(&path)),
            size: size.unwrap_or(0),
            align,
            library,
            shared: name.starts_with(SHARED) || align >= SHARED_ALIGN,
            natural: !NO_ZERO.iter().any(|one| name.starts_with(one)),
            form,
            start,
        })
    }

    fn unknown(&self, index: u32, path: &str) -> Form {
        Form::Unknown {
            pointers: self.layouts.points(index),
            inside: print(&format!("{path}|{}", self.layouts.mark(index))),
        }
    }

    fn form(&mut self, index: u32, path: &str, name: &str) -> Result<Form> {
        let layouts = self.layouts;
        let die = *layouts.dwarf.die(index);
        Ok(match die.tag {
            tag::BASE => match name {
                "u8" | "u16" | "u32" | "u64" | "usize" => Form::Whole { signed: false },
                "i8" | "i16" | "i32" | "i64" | "isize" => Form::Whole { signed: true },
                _ => Form::Plain,
            },
            tag::ENUMERATION => {
                let mut names = Vec::new();
                for part in layouts.dwarf.parts(index) {
                    let one = layouts.dwarf.die(part);
                    if one.tag == tag::ENUMERATOR {
                        names.push((one.value.unwrap_or(0), self.word(one.name)));
                    }
                }
                Form::Names(names)
            }
            tag::POINTER => {
                let Some(target) = layouts.dwarf.target(&die) else {
                    return Ok(Form::Address { of: None });
                };
                if layouts.dwarf.die(layouts.plain(target)).tag == tag::SUBROUTINE {
                    self.functions
                        .insert(layouts.signature(layouts.plain(target)));
                    return Ok(Form::Function);
                }
                let of = self.id(target);
                if name == "alloc::boxed::Box" {
                    Form::Owner { of }
                } else if path.starts_with('&') {
                    Form::Reference { of }
                } else {
                    Form::Address { of: Some(of) }
                }
            }
            tag::ARRAY => {
                let of = layouts.dwarf.target(&die).context("並びの型が無い")?;
                let count = layouts.count(index).unwrap_or(0);
                Form::Row {
                    of: self.id(of),
                    count,
                }
            }
            tag::STRUCTURE => match self.held(index, path, name)? {
                Some(form) => form,
                None => self.composed(index, path)?,
            },
            tag::UNION if name == "core::mem::maybe_uninit::MaybeUninit" => {
                let (at, of) = layouts.place(index, &["value"]).context("値の型が無い")?;
                ensure!(at == 0, "{path} の値が先頭に無い");
                Form::Maybe { of: self.id(of) }
            }
            _ => self.unknown(index, path),
        })
    }

    /// The containers, and what only a pair of words tells.
    fn held(&mut self, index: u32, path: &str, name: &str) -> Result<Option<Form>> {
        let layouts = self.layouts;
        let place = |path: &[&str]| layouts.place(index, path);
        let at = |path: &[&str]| place(path).map(|(at, _)| at as u32);
        let odd = || format!("{path} の持ち方が分からない");
        let pointed = |path: &[&str]| {
            let (at, pointer) = place(path)?;
            let die = layouts.dwarf.die(layouts.plain(pointer));
            (die.tag == tag::POINTER).then_some(())?;
            Some((at as u32, layouts.dwarf.target(die)?))
        };
        if let (Some((at, of)), Some(length)) = (pointed(&["data_ptr"]), at(&["length"])) {
            return Ok(Some(Form::Slice {
                of: self.id(of),
                owner: name == "alloc::boxed::Box",
                at,
                length,
            }));
        }
        if let (Some(at), Some(table), Some((_, of))) =
            (at(&["pointer"]), at(&["vtable"]), pointed(&["pointer"]))
        {
            let subject = layouts.dwarf.path(layouts.plain(of));
            let Some(subject) = subject.strip_prefix("dyn ") else {
                return Ok(Some(self.unknown(index, path)));
            };
            self.subjects.insert(subject.to_owned());
            return Ok(Some(Form::Object {
                owner: name == "alloc::boxed::Box",
                at,
                table,
                subject: print(subject),
                methods: print(&layouts.methods_told(subject)),
            }));
        }
        Ok(Some(match name {
            "alloc::vec::Vec" => {
                let inner = ["buf", "inner", "ptr", "pointer", "pointer"];
                let argument = layouts.argument(index, "T").with_context(odd)?;
                Form::List {
                    of: self.id(argument),
                    at: at(&inner).with_context(odd)?,
                    capacity: at(&["buf", "inner", "cap", "__0"]).with_context(odd)?,
                    length: at(&["len"]).with_context(odd)?,
                }
            }
            "alloc::collections::vec_deque::VecDeque" => {
                let inner = ["buf", "inner", "ptr", "pointer", "pointer"];
                let argument = layouts.argument(index, "T").with_context(odd)?;
                Form::Ring {
                    of: self.id(argument),
                    at: at(&inner).with_context(odd)?,
                    capacity: at(&["buf", "inner", "cap", "__0"]).with_context(odd)?,
                    first: at(&["head"]).with_context(odd)?,
                    length: at(&["len"]).with_context(odd)?,
                }
            }
            "alloc::sync::Arc" | "alloc::rc::Rc" => {
                if let Some((0, of)) = pointed(&["ptr", "pointer"]) {
                    return Ok(Some(Form::Owner { of: self.id(of) }));
                }
                // Many items: nothing in them can move if they are bytes.
                match pointed(&["ptr", "pointer", "data_ptr"]) {
                    Some((_, of)) if !layouts.points(of) => Form::Plain,
                    _ => self.unknown(index, path),
                }
            }
            "alloc::collections::btree::map::BTreeMap" => {
                Form::Tree(Box::new(self.tree(index).with_context(odd)?))
            }
            "heapless::vec::VecInner" | "heapless::vec::Vec" => {
                let (from, of, count) = self.shelf(index).with_context(odd)?;
                let (length, kind) = place(&["len"]).with_context(odd)?;
                Form::Shelf {
                    of,
                    at: from,
                    count,
                    live: Live::Length(Slot {
                        at: length as u32,
                        width: layouts.size(kind).with_context(odd)? as u8,
                    }),
                }
            }
            "heapless::deque::DequeInner" | "heapless::deque::Deque" => {
                let (from, of, count) = self.shelf(index).with_context(odd)?;
                Form::Shelf {
                    of,
                    at: from,
                    count,
                    live: Live::Ends {
                        front: at(&["front"]).with_context(odd)?,
                        back: at(&["back"]).with_context(odd)?,
                        full: Some(at(&["full"]).with_context(odd)?),
                    },
                }
            }
            "heapless::spsc::QueueInner" | "heapless::spsc::Queue" => {
                let (from, of, count) = self.shelf(index).with_context(odd)?;
                Form::Shelf {
                    of,
                    at: from,
                    count,
                    live: Live::Ends {
                        front: at(&["head"]).with_context(odd)?,
                        back: at(&["tail"]).with_context(odd)?,
                        full: None,
                    },
                }
            }
            "spin::once::Once" => {
                let (value, of) = place(&["data"]).with_context(odd)?;
                Form::Once {
                    of: self.id(layouts.bottom(of)),
                    status: at(&["status"]).with_context(odd)?,
                    value: value as u32,
                }
            }
            _ => return Ok(None),
        }))
    }

    /// Where a value with room for a fixed number of items has them.
    fn shelf(&mut self, index: u32) -> Option<(u32, Id, u64)> {
        let (at, buffer) = self.layouts.place(index, &["buffer"])?;
        let buffer = self.layouts.bottom(buffer);
        let of = self.layouts.dwarf.target(self.layouts.dwarf.die(buffer))?;
        let count = self.layouts.count(buffer).filter(|count| *count != 0)?;
        Some((at as u32, self.id(self.layouts.bottom(of)), count))
    }

    fn tree(&mut self, index: u32) -> Option<Tree> {
        let layouts = self.layouts;
        let at = |of, path: &[&str]| layouts.place(of, path).map(|(at, _)| at as u32);
        let (root, held) = layouts.place(index, &["root"])?;
        let some = layouts.variant(held, "Some")?;
        let (node, reference) = layouts.place(some, &["__0"])?;
        let from = (root + node) as u32;
        let (pointer, kind) = layouts.place(reference, &["node", "pointer"])?;
        let leaf = layouts
            .dwarf
            .target(layouts.dwarf.die(layouts.plain(kind)))?;
        let leaf = layouts.plain(leaf);
        let size = (layouts.size(leaf)? as u32, layouts.align(leaf) as u32);
        // `InternalNode` is a leaf with twelve edges behind it.
        let inner = (size.0 + 12 * 8).next_multiple_of(size.1);
        Some(Tree {
            key: self.id(layouts.argument(index, "K")?),
            value: self.id(layouts.argument(index, "V")?),
            node: from + pointer as u32,
            height: from + at(reference, &["height"])?,
            length: at(index, &["length"])?,
            leaf: size,
            inner: (inner, size.1),
            parent: at(leaf, &["parent"])?,
            parent_index: at(leaf, &["parent_idx"])?,
            count: at(leaf, &["len"])?,
            keys: at(leaf, &["keys"])?,
            values: at(leaf, &["vals"])?,
            edges: size.0,
        })
    }

    /// A struct, a tuple or an enum with data.
    fn composed(&mut self, index: u32, path: &str) -> Result<Form> {
        let layouts = self.layouts;
        if let Some(part) = layouts.part(index, tag::VARIANT_PART) {
            let tag = layouts.members(part).into_iter().next().and_then(|die| {
                Some(Slot {
                    at: die.value? as u32,
                    width: layouts.size(layouts.dwarf.target(&die)?)? as u8,
                })
            });
            let mut of = Vec::new();
            for (value, (name, kind)) in layouts.variants(part) {
                of.push(Variant {
                    name: self.word(name),
                    value,
                    of: kind.map(|kind| self.id(kind)),
                });
            }
            return Ok(if of.is_empty() || (tag.is_none() && of.len() != 1) {
                self.unknown(index, path)
            } else {
                Form::Variants { tag, of }
            });
        }
        let members: Vec<Die<'a>> = layouts
            .dwarf
            .parts(index)
            .map(|part| *layouts.dwarf.die(part))
            .filter(|die| die.tag == tag::MEMBER)
            .collect();
        let mut fields = Vec::new();
        for member in members {
            let kind = layouts
                .dwarf
                .target(&member)
                .with_context(|| format!("{path} の欄 {} の型が無い", member.name))?;
            let start = (path.to_owned(), member.name.to_owned());
            fields.push(Field {
                name: self.word(member.name),
                at: member.value.unwrap_or(0) as u32,
                of: self.id(kind),
                start: self.starts.get(&start).cloned(),
            });
        }
        Ok(Form::Fields(fields))
    }

    /// The code the data may point to.
    fn code(&mut self) -> Vec<Code> {
        let layouts = self.layouts;
        let mut found = Vec::new();
        let mut signatures: HashMap<u64, String> = HashMap::new();
        for (index, die) in layouts.dwarf.dies.iter().enumerate() {
            match die.tag {
                tag::SUBPROGRAM => {
                    if let Some(address) = die.address.filter(|&address| address != 0) {
                        signatures.insert(address, layouts.signature_of(index as u32));
                    }
                }
                tag::VARIABLE => {
                    let Some(address) = die.address.filter(|&address| address != 0) else {
                        continue;
                    };
                    let Some((_, subject)) = die
                        .name
                        .strip_suffix(">::{vtable}")
                        .and_then(|name| name.rsplit_once(" as "))
                    else {
                        continue;
                    };
                    let of = layouts
                        .dwarf
                        .target(die)
                        .and_then(|kind| layouts.dwarf.at(layouts.dwarf.die(kind).of?));
                    if let (true, Some(of)) = (self.subjects.contains(subject), of) {
                        found.push(Code {
                            at: address,
                            name: print(die.name),
                            table: Some((self.id(of), print(subject))),
                        });
                    }
                }
                _ => {}
            }
        }
        for symbol in &self.elf.symbols {
            if symbol.kind != 2 || symbol.size == 0 {
                continue;
            }
            // Without a signature, its name is all there is to go by.
            let fits = signatures
                .get(&symbol.address)
                .is_none_or(|one| self.functions.contains(one));
            if fits && !self.functions.is_empty() {
                found.push(Code {
                    at: symbol.address,
                    name: print(&pattern(&symbol.name)),
                    table: None,
                });
            }
        }
        found.sort_by_key(|code| (code.at, code.name));
        found.dedup();
        found
    }
}

/// Every unit of the build tells the types it uses once more. Types that are
/// the same all the way down get one number.
fn merge(found: &mut Shapes) {
    let mut class: Vec<Id> = vec![0; found.shapes.len()];
    let mut count = 1;
    loop {
        let mut known: HashMap<(Id, Shape), Id> = HashMap::new();
        let next: Vec<Id> = found
            .shapes
            .iter()
            .enumerate()
            .map(|(at, shape)| {
                let mut shape = shape.clone();
                ids(&mut shape.form, &mut |id| *id = class[*id as usize]);
                let next = known.len() as Id;
                *known.entry((class[at], shape)).or_insert(next)
            })
            .collect();
        class = next;
        if known.len() == count {
            break;
        }
        count = known.len();
    }
    let mut shapes: Vec<Option<Shape>> = vec![None; count];
    for (at, shape) in found.shapes.drain(..).enumerate() {
        shapes[class[at] as usize].get_or_insert(shape);
    }
    found.shapes = shapes.into_iter().flatten().collect();
    let turn = |id: &mut Id| *id = class[*id as usize];
    for shape in &mut found.shapes {
        ids(&mut shape.form, &mut |id| turn(id));
    }
    for root in &mut found.roots {
        turn(&mut root.of);
    }
    if let Some(state) = &mut found.state {
        turn(state);
    }
    for code in &mut found.code {
        if let Some((of, _)) = &mut code.table {
            turn(of);
        }
    }
}

/// Every type a shape leads to.
fn ids(form: &mut Form, with: &mut dyn FnMut(&mut Id)) {
    match form {
        Form::Fields(fields) => fields.iter_mut().for_each(|field| with(&mut field.of)),
        Form::Variants { of, .. } => of
            .iter_mut()
            .filter_map(|one| one.of.as_mut())
            .for_each(with),
        Form::Address { of } => of.iter_mut().for_each(with),
        Form::Tree(tree) => {
            with(&mut tree.key);
            with(&mut tree.value);
        }
        Form::Row { of, .. }
        | Form::Owner { of }
        | Form::Reference { of }
        | Form::Slice { of, .. }
        | Form::List { of, .. }
        | Form::Ring { of, .. }
        | Form::Shelf { of, .. }
        | Form::Once { of, .. }
        | Form::Maybe { of } => with(of),
        Form::Plain | Form::Whole { .. } | Form::Names(_) | Form::Function => {}
        Form::Object { .. } | Form::Unknown { .. } => {}
    }
}
