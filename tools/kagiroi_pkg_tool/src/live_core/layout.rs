//! Whether a new version can go on with the data of the running one.
//!
//! The new code finds everything the running version made: its statics, the
//! shell's state and all that these point to. This walks the types of both
//! builds side by side from there and tells every type that lies in memory
//! differently.

use super::dwarf::{Die, Dwarf, tag};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt::Write as _;

/// A type that lies differently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub name: String,
    pub what: String,
    /// How the running data leads to it.
    pub through: String,
}

pub struct Layouts<'a> {
    pub(super) dwarf: &'a Dwarf<'a>,
    /// Whole definitions, for the places that only name a type.
    defined: HashMap<String, u32>,
    statics: HashMap<&'a str, u32>,
    methods: BTreeMap<String, Vec<Method>>,
}

/// A place in a trait's table.
#[derive(Debug, Clone)]
pub struct Method {
    pub name: String,
    /// What it returns and takes, the object itself left out.
    pub types: Vec<Option<u32>>,
}

impl<'a> Layouts<'a> {
    pub fn new(dwarf: &'a Dwarf<'a>) -> Self {
        let mut defined = HashMap::new();
        let mut statics = HashMap::new();
        for (index, die) in dwarf.dies.iter().enumerate() {
            let index = index as u32;
            match die.tag {
                tag::STRUCTURE | tag::UNION | tag::ENUMERATION
                    if !die.declared && !die.name.is_empty() =>
                {
                    defined.entry(dwarf.path(index)).or_insert(index);
                }
                tag::VARIABLE if !die.linkage.is_empty() => {
                    statics.entry(die.linkage).or_insert(index);
                }
                _ => {}
            }
        }
        Self {
            dwarf,
            defined,
            statics,
            methods: BTreeMap::new(),
        }
    }

    /// Methods of every trait with a table in this build, as the names of the
    /// functions behind it say (`super::tables`).
    pub fn with_methods(mut self, methods: BTreeMap<String, Vec<Method>>) -> Self {
        self.methods = methods;
        self
    }

    /// The type of a static, by its symbol.
    pub fn of_static(&self, symbol: &str) -> Option<u32> {
        // The compiler names what it exported from a unit, or left of a
        // static after it dropped unused fields, after the whole.
        let mut name = symbol.split(".llvm.").next().unwrap_or(symbol);
        loop {
            if let Some(&die) = self.statics.get(name) {
                return self.dwarf.target(self.dwarf.die(die));
            }
            let (whole, part) = name.rsplit_once('.')?;
            if !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            name = whole;
        }
    }

    pub fn size(&self, index: u32) -> Option<u64> {
        let index = self.plain(index);
        let die = self.dwarf.die(index);
        match die.tag {
            // The compiler leaves it out.
            tag::POINTER => die.size.or(Some(8)),
            tag::ARRAY => self
                .size(self.dwarf.target(die)?)?
                .checked_mul(self.count(index)?),
            _ => die.size,
        }
    }

    pub fn align(&self, index: u32) -> u64 {
        let index = self.plain(index);
        let die = self.dwarf.die(index);
        match die.tag {
            tag::POINTER => 8,
            tag::BASE | tag::ENUMERATION => die.size.unwrap_or(1),
            tag::ARRAY => self
                .dwarf
                .target(die)
                .map_or(1, |element| self.align(element)),
            _ => die.align.unwrap_or(1),
        }
    }

    /// How many items an array has.
    pub(super) fn count(&self, index: u32) -> Option<u64> {
        let range = self.part(self.plain(index), tag::SUBRANGE)?;
        self.dwarf.die(range).value
    }

    /// The member that a path of names leads to: offset and type.
    pub(super) fn place(&self, index: u32, path: &[&str]) -> Option<(u64, u32)> {
        let (mut at, mut kind) = (0, index);
        for name in path {
            let member = self
                .dwarf
                .parts(self.plain(kind))
                .map(|part| self.dwarf.die(part))
                .find(|die| die.tag == tag::MEMBER && die.name == *name)?;
            at += member.value.unwrap_or(0);
            kind = self.dwarf.target(member)?;
        }
        Some((at, kind))
    }

    /// The type a generic one was given for `name`.
    pub(super) fn argument(&self, index: u32, name: &str) -> Option<u32> {
        let found = self
            .dwarf
            .parts(self.plain(index))
            .map(|part| self.dwarf.die(part))
            .find(|die| die.tag == tag::TYPE_ARGUMENT && die.name == name)?;
        self.dwarf.target(found)
    }

    /// The parts of one variant of an enum.
    pub(super) fn variant(&self, index: u32, name: &str) -> Option<u32> {
        let part = self.part(self.plain(index), tag::VARIANT_PART)?;
        self.variants(part)
            .into_values()
            .find(|(one, _)| *one == name)?
            .1
    }

    /// Behind the wrappers that lie exactly as what they hold.
    pub(super) fn bottom(&self, mut index: u32) -> u32 {
        loop {
            index = self.plain(index);
            let inner = match self.dwarf.die(index).name.split('<').next() {
                Some("UnsafeCell" | "MaybeUninit" | "ManuallyDrop") => "value",
                Some("MaybeDangling") => "__0",
                _ => return index,
            };
            match self.place(index, &[inner]) {
                Some((0, inside)) => index = inside,
                _ => return index,
            }
        }
    }

    /// Whether a value of this type has a pointer in itself.
    pub(super) fn points(&self, index: u32) -> bool {
        let index = self.plain(index);
        let die = self.dwarf.die(index);
        let inside = |die: &Die<'_>| self.dwarf.target(die).is_some_and(|one| self.points(one));
        match die.tag {
            tag::BASE | tag::ENUMERATION => false,
            tag::ARRAY => inside(die),
            tag::STRUCTURE | tag::UNION if !die.declared => {
                self.members(index).iter().any(inside)
                    || self.part(index, tag::VARIANT_PART).is_some_and(|part| {
                        self.variants(part)
                            .values()
                            .any(|(_, kind)| kind.is_some_and(|kind| self.points(kind)))
                    })
            }
            _ => true,
        }
    }

    /// What a function takes and gives, by the names of the types.
    pub(super) fn signature(&self, index: u32) -> String {
        let name = |die: &Die<'_>| {
            self.dwarf
                .target(die)
                .map_or_else(|| "()".to_owned(), |kind| self.dwarf.path(self.plain(kind)))
        };
        let mut text = name(self.dwarf.die(index));
        for part in self.dwarf.parts(index) {
            let die = self.dwarf.die(part);
            if die.tag == tag::PARAMETER {
                text.push('|');
                text.push_str(&name(die));
            }
        }
        text
    }

    /// The signature of a function; what its entry leaves out stands in the
    /// one it completes.
    pub(super) fn signature_of(&self, index: u32) -> String {
        let mut found = self.signature(index);
        let mut at = index;
        while let Some(whole) = self.dwarf.die(at).of.and_then(|whole| self.dwarf.at(whole)) {
            let told = self.signature(whole);
            if told.len() > found.len() {
                found = told;
            }
            at = whole;
        }
        found
    }

    /// The methods of a trait's table, by the names of what they take.
    pub(super) fn methods_told(&self, subject: &str) -> String {
        let mut text = String::new();
        for method in self.methods.get(subject).into_iter().flatten() {
            text.push_str(&method.name);
            for kind in &method.types {
                text.push('|');
                text.push_str(
                    &kind.map_or_else(String::new, |kind| self.dwarf.path(self.plain(kind))),
                );
            }
            text.push(';');
        }
        text
    }

    pub fn of_name(&self, path: &str) -> Option<u32> {
        self.defined.get(path).copied()
    }

    /// The names of the tables of methods that lie at `places`.
    pub(super) fn tables_at(&self, places: &std::collections::HashSet<u64>) -> Vec<String> {
        self.dwarf
            .dies
            .iter()
            .filter(|die| die.tag == tag::VARIABLE && die.name.ends_with("::{vtable}"))
            .filter(|die| die.address.is_some_and(|at| places.contains(&at)))
            .map(|die| die.name.to_string())
            .collect()
    }

    /// Every static the source names, with where it lies.
    pub fn statics(&self) -> impl Iterator<Item = (&'a str, &Die<'a>)> {
        self.statics
            .iter()
            .map(|(&symbol, &die)| (symbol, self.dwarf.die(die)))
    }

    /// Behind what only gives another name, and at the whole definition.
    pub(super) fn plain(&self, mut index: u32) -> u32 {
        loop {
            let die = self.dwarf.die(index);
            if matches!(die.tag, tag::TYPEDEF | tag::CONST)
                && let Some(target) = self.dwarf.target(die)
            {
                index = target;
            } else if die.declared
                && let Some(&whole) = self.defined.get(&self.dwarf.path(index))
                && whole != index
            {
                return whole;
            } else {
                return index;
            }
        }
    }

    pub(super) fn members(&self, index: u32) -> Vec<Die<'a>> {
        let mut found: Vec<Die<'a>> = self
            .dwarf
            .parts(index)
            .map(|part| *self.dwarf.die(part))
            .filter(|die| die.tag == tag::MEMBER)
            .collect();
        found.sort_by_key(|die| (die.value, die.name));
        found
    }

    pub(super) fn part(&self, index: u32, kind: u16) -> Option<u32> {
        self.dwarf
            .parts(index)
            .find(|&part| self.dwarf.die(part).tag == kind)
    }

    /// The variants of an enum with data: discriminant, name and type.
    pub(super) fn variants(&self, part: u32) -> BTreeMap<Option<u64>, (&'a str, Option<u32>)> {
        self.dwarf
            .parts(part)
            .filter(|&one| self.dwarf.die(one).tag == tag::VARIANT)
            .map(|one| {
                let member = self.members(one).into_iter().next();
                (
                    self.dwarf.die(one).value,
                    (
                        member.map_or("", |die| die.name),
                        member.and_then(|die| self.dwarf.target(&die)),
                    ),
                )
            })
            .collect()
    }

    fn enumerators(&self, index: u32) -> BTreeMap<Option<u64>, &'a str> {
        self.dwarf
            .parts(index)
            .map(|part| self.dwarf.die(part))
            .filter(|die| die.tag == tag::ENUMERATOR)
            .map(|die| (die.value, die.name))
            .collect()
    }

    /// The marks of all locks and borrows that lie in a static of this type
    /// itself, not behind a pointer.
    pub fn held(&self, index: u32, address: u64, words: &mut Vec<u64>) {
        let index = self.plain(index);
        let die = self.dwarf.die(index);
        match die.tag {
            tag::ARRAY => {
                let (Some(target), Some(count)) = (
                    self.dwarf.target(die),
                    self.part(index, tag::SUBRANGE)
                        .and_then(|range| self.dwarf.die(range).value),
                ) else {
                    return;
                };
                let element = self.plain(target);
                let mut first = Vec::new();
                self.held(element, 0, &mut first);
                let step = self.size(element).unwrap_or(0);
                if !first.is_empty() {
                    for at in 0..count {
                        words.extend(first.iter().map(|word| word + address + at * step));
                    }
                }
            }
            tag::STRUCTURE => {
                let path = self.dwarf.path(index);
                let mark = if path.starts_with("spin::mutex::spin::SpinMutex<")
                    || path.starts_with("spin::rwlock::RwLock<")
                {
                    "lock"
                } else if path.starts_with("core::cell::RefCell<") {
                    "borrow"
                } else {
                    ""
                };
                for member in self.members(index) {
                    let Some(target) = self.dwarf.target(&member) else {
                        continue;
                    };
                    let at = address + member.value.unwrap_or(0);
                    if member.name == mark {
                        let width = self.dwarf.die(self.plain(target)).size.unwrap_or(0);
                        words.extend(super::mark(at, width));
                    } else {
                        self.held(target, at, words);
                    }
                }
            }
            _ => {}
        }
    }

    /// Tells a type from others of its name: closures and the like share one.
    pub(super) fn mark(&self, index: u32) -> String {
        let die = self.dwarf.die(index);
        let mut mark = format!("{}|{}|{:?}", self.dwarf.path(index), die.tag, die.size);
        for member in self.members(index) {
            let _ = write!(mark, "|{}@{:?}", member.name, member.value);
            if let Some(target) = self.dwarf.target(&member) {
                mark.push_str(self.dwarf.die(target).name);
            }
        }
        if matches!(die.tag, tag::POINTER | tag::ARRAY)
            && let Some(target) = self.dwarf.target(die)
        {
            mark.push_str(&self.dwarf.path(target));
        }
        if die.tag == tag::ARRAY
            && let Some(range) = self.part(index, tag::SUBRANGE)
        {
            let _ = write!(mark, "|{:?}", self.dwarf.die(range).value);
        }
        if die.tag == tag::SUBROUTINE {
            for part in self.dwarf.parts(index) {
                if let Some(target) = self.dwarf.target(self.dwarf.die(part)) {
                    let _ = write!(mark, "|{}", self.dwarf.path(target));
                }
            }
        }
        mark
    }
}

struct Step {
    was: u32,
    now: u32,
    from: usize,
    label: String,
}

/// Walks both builds from `roots` (what the running version keeps, with its
/// type in each build).
pub fn compare(
    was: &Layouts<'_>,
    now: &Layouts<'_>,
    roots: &[(String, u32, u32)],
) -> (Vec<Change>, usize) {
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut steps: Vec<Step> = Vec::new();
    let mut open: VecDeque<usize> = VecDeque::new();
    for (name, a, b) in roots {
        open.push_back(steps.len());
        steps.push(Step {
            was: *a,
            now: *b,
            from: usize::MAX,
            label: name.clone(),
        });
    }
    let mut changes: BTreeMap<String, Change> = BTreeMap::new();
    while let Some(at) = open.pop_front() {
        let (a, b) = (was.plain(steps[at].was), now.plain(steps[at].now));
        if !seen.insert((was.mark(a), now.mark(b))) {
            continue;
        }
        let mut next: Vec<(String, u32, u32)> = Vec::new();
        if let Some(what) = differ(was, a, now, b, &mut next) {
            let name = was.dwarf.path(a);
            changes.entry(name.clone()).or_insert_with(|| Change {
                name,
                what,
                through: way(&steps, at),
            });
            continue;
        }
        for (label, a, b) in next {
            open.push_back(steps.len());
            steps.push(Step {
                was: a,
                now: b,
                from: at,
                label,
            });
        }
    }
    (changes.into_values().collect(), seen.len())
}

fn way(steps: &[Step], mut at: usize) -> String {
    let mut labels = Vec::new();
    while at != usize::MAX {
        if !steps[at].label.is_empty() {
            labels.push(steps[at].label.as_str());
        }
        at = steps[at].from;
    }
    labels.reverse();
    labels.join(" > ")
}

/// How two types differ by themselves; what they lead to goes to `next`.
fn differ(
    was: &Layouts<'_>,
    a: u32,
    now: &Layouts<'_>,
    b: u32,
    next: &mut Vec<(String, u32, u32)>,
) -> Option<String> {
    let (old, new) = (was.dwarf.die(a), now.dwarf.die(b));
    if old.tag != new.tag {
        return Some("別の種類の型になりました".to_owned());
    }
    if old.declared != new.declared {
        return Some("中身が片方の版にしかありません".to_owned());
    }
    if !matches!(old.tag, tag::POINTER | tag::ARRAY | tag::SUBROUTINE)
        && was.dwarf.path(a) != now.dwarf.path(b)
    {
        return Some(format!("{} に替わりました", now.dwarf.path(b)));
    }
    if old.size != new.size && old.tag != tag::POINTER {
        // The members say more, when they differ.
        return Some(members(was, a, now, b, &mut Vec::new()).unwrap_or_else(|| {
            format!(
                "大きさが {} から {} バイトになりました",
                old.size.unwrap_or(0),
                new.size.unwrap_or(0)
            )
        }));
    }
    match old.tag {
        tag::POINTER | tag::ARRAY => {
            let count = |of: &Layouts<'_>, index| {
                of.part(index, tag::SUBRANGE)
                    .and_then(|range| of.dwarf.die(range).value)
            };
            if count(was, a) != count(now, b) {
                return Some(format!(
                    "並びの数が {} から {} になりました",
                    count(was, a).unwrap_or(0),
                    count(now, b).unwrap_or(0)
                ));
            }
            if let (Some(a), Some(b)) = (was.dwarf.target(old), now.dwarf.target(new)) {
                next.push((String::new(), a, b));
            }
            None
        }
        tag::ENUMERATION => {
            let (old, new) = (was.enumerators(a), now.enumerators(b));
            (old != new).then(|| {
                let changed = new
                    .iter()
                    .find(|(value, name)| old.get(*value) != Some(*name))
                    .or_else(|| {
                        old.iter()
                            .find(|(value, name)| new.get(*value) != Some(*name))
                    });
                format!(
                    "選択肢 {} の番号が合いません",
                    changed.map_or("", |(_, name)| name)
                )
            })
        }
        tag::SUBROUTINE => {
            let parts = |of: &Layouts<'_>, index| -> Vec<u32> {
                of.dwarf
                    .target(of.dwarf.die(index))
                    .into_iter()
                    .chain(
                        of.dwarf
                            .parts(index)
                            .filter_map(|part| of.dwarf.target(of.dwarf.die(part))),
                    )
                    .collect()
            };
            let (old, new) = (parts(was, a), parts(now, b));
            if old.len() != new.len() {
                return Some("関数の引数の数が変わりました".to_owned());
            }
            next.extend(old.into_iter().zip(new).map(|(a, b)| (String::new(), a, b)));
            None
        }
        _ => members(was, a, now, b, next).or_else(|| methods(was, a, now, next)),
    }
}

/// The methods behind a `dyn Trait`: an object made by the running version
/// brings that version's table along.
fn methods(
    was: &Layouts<'_>,
    a: u32,
    now: &Layouts<'_>,
    next: &mut Vec<(String, u32, u32)>,
) -> Option<String> {
    let name = was.dwarf.path(a);
    let subject = name.strip_prefix("dyn ")?;
    if let Some(closure) = subject.strip_prefix("core::ops::function::") {
        // The name tells all there is; what is handed over has its own form.
        let taken = closure
            .split_once('(')
            .and_then(|(_, rest)| rest.rsplit_once(')'));
        for name in taken.map_or("", |(taken, _)| taken).split(", ") {
            let name = name.trim_start_matches('&').trim_start_matches("mut ");
            if let (Some(a), Some(b)) = (was.of_name(name), now.of_name(name)) {
                next.push((name.to_owned(), a, b));
            }
        }
        return None;
    }
    let (old, new) = (was.methods.get(subject)?, now.methods.get(subject)?);
    if !old
        .iter()
        .map(|one| &one.name)
        .eq(new.iter().map(|one| &one.name))
    {
        return Some("メソッドの並びが変わりました".to_owned());
    }
    for (old, new) in old.iter().zip(new) {
        if old.types.len() != new.types.len() {
            return Some(format!("メソッド {} の引数の数が変わりました", new.name));
        }
        for types in old.types.iter().zip(&new.types) {
            match types {
                (Some(a), Some(b)) => next.push((new.name.clone(), *a, *b)),
                (None, None) => {}
                _ => return Some(format!("メソッド {} の戻り値が変わりました", new.name)),
            }
        }
    }
    None
}

fn members(
    was: &Layouts<'_>,
    a: u32,
    now: &Layouts<'_>,
    b: u32,
    next: &mut Vec<(String, u32, u32)>,
) -> Option<String> {
    let (old, new) = (was.members(a), now.members(b));
    let old_names: HashSet<&str> = old.iter().map(|die| die.name).collect();
    let new_names: HashSet<&str> = new.iter().map(|die| die.name).collect();
    if let Some(gone) = old.iter().find(|die| !new_names.contains(die.name)) {
        return Some(format!("欄 {} がなくなりました", gone.name));
    }
    if let Some(come) = new.iter().find(|die| !old_names.contains(die.name)) {
        return Some(format!("欄 {} が増えました", come.name));
    }
    for (old, new) in old.iter().zip(&new) {
        if old.name != new.name || old.value != new.value {
            return Some(format!("欄 {} の位置が変わりました", new.name));
        }
        if let (Some(a), Some(b)) = (was.dwarf.target(old), now.dwarf.target(new)) {
            next.push((old.name.to_owned(), a, b));
        }
    }
    let (old, new) = (
        was.part(a, tag::VARIANT_PART),
        now.part(b, tag::VARIANT_PART),
    );
    let (Some(old), Some(new)) = (old, new) else {
        return (old.is_some() != new.is_some()).then(|| "選択肢の持ち方が変わりました".to_owned());
    };
    // Where the discriminant lies.
    let place = |of: &Layouts<'_>, part| of.members(part).first().map(|die| (die.value, die.size));
    if place(was, old) != place(now, new) {
        return Some("選択肢の番号の位置が変わりました".to_owned());
    }
    let (old, new) = (was.variants(old), now.variants(new));
    for (value, (name, kind)) in &old {
        match new.get(value) {
            Some((other, _)) if other != name => {
                return Some(format!("選択肢 {name} の番号が {other} に替わりました"));
            }
            Some((_, other)) => {
                if let (Some(a), Some(b)) = (kind, other) {
                    next.push((name.to_string(), *a, *b));
                }
            }
            None => return Some(format!("選択肢 {name} がなくなりました")),
        }
    }
    new.iter()
        .find(|(value, _)| !old.contains_key(*value))
        .map(|(_, (name, _))| format!("選択肢 {name} が増えました"))
}
