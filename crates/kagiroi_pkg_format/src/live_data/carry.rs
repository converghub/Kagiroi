//! 動いている値を、[`Plan`] のとおりに新しい形へ組み替える。
//!
//! 新しい形の値は、まだ誰も見ない新しい場所に作る。前からある場所には、最後にまとめて番地だけを
//! 書く。だから途中でやめても、前の版はそのまま続けられる。前の場所は返さない。知らない所から
//! まだ指されていても、読めるままにしておく。

use super::plan::{Both, Way, none};
use super::{Form, Id, Live, ONCE_DONE, Plan, Root, Shape, Slot, TREE_KEYS, Tree};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// 組み替えるプログラムのメモリー。
pub trait Memory {
    fn read(&self, at: u64, into: &mut [u8]);
    fn write(&mut self, at: u64, bytes: &[u8]);
    fn copy(&mut self, from: u64, to: u64, length: u64);
    fn clear(&mut self, at: u64, length: u64);
    /// 0 で埋めた、新しい版が後で返せる場所。
    fn allocate(&mut self, size: u64, align: u64) -> Option<u64>;
    /// 書けない所（どれかの版の定数）。中の番地を直すときは、写しを作って、そちらを指させる。
    fn fixed(&self, _at: u64) -> bool {
        false
    }
    /// 前の版よりさらに前の版の、コードの番地の名前（[`super::Code::name`]）。
    fn older_code(&self, _at: u64) -> Option<u64> {
        None
    }
}

/// 組み替えの頼み方。
#[derive(Debug, Clone, Copy, Default)]
pub struct Order {
    /// 主ループの状態の場所。
    pub state: Option<u64>,
    /// 新しい版で表せない値を、断らずに、はじめの値に替える。前の版に戻るときに使う。
    pub lenient: bool,
    /// この起動で、値を組み替えたことがある。前の版が知らない静的変数は、値が古いままなので、
    /// はじめの値に戻す。
    pub changed: bool,
}

/// したこと。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Carried {
    /// 主ループの状態の、いまの場所。
    pub state: Option<u64>,
    /// 番地か形が変わった物があった。
    pub changed: bool,
    /// たどった物と、新しい場所に作った物。
    pub seen: usize,
    pub made: usize,
    pub bytes: u64,
    /// 表せずに、はじめの値に替えた所。
    pub restarted: Vec<String>,
}

/// 組み替えられなかった理由。前からある値には触れていない。
#[derive(Debug, PartialEq, Eq)]
pub struct Failure(pub String);

/// やめた理由。`pair` で、どこのことかを言う。
struct Stop {
    pair: u32,
    why: String,
    /// はじめの値に替えても続けられない。
    hard: bool,
}

type Done<T = ()> = Result<T, Stop>;

#[derive(Clone, Copy)]
enum Items {
    /// 生きた値が、`first` から輪になって `count` 個。場所は `room` 個。
    Row {
        pair: u32,
        room: u64,
        first: u64,
        count: u64,
    },
    /// `BTreeMap` の節。
    Node { pair: u32, height: u64 },
}

/// 番地の先の物。
#[derive(Clone, Copy)]
struct Object {
    was: u64,
    size: u64,
    now: u64,
    items: Items,
}

/// 持ち主ではないポインター。先の物がすべて分かってから直す。
#[derive(Clone, Copy)]
struct Pointer {
    /// 書く場所と、新しい場所かどうか。
    at: u64,
    fresh: bool,
    to: u64,
    /// 先の値の型の組と数。型が分からなければ無い。
    of: Option<(u32, u64)>,
    /// 先を 1 つの値として扱ってよい。
    whole: bool,
    pair: u32,
}

/// 値を作る場所。
#[derive(Clone, Copy)]
struct Here {
    from: u64,
    to: u64,
    /// まだ誰も見ていない場所。
    fresh: bool,
    /// 書いてあるはじめの値の上に作っている。
    initial: bool,
}

impl Here {
    fn at(self, from: u64, to: u64) -> Self {
        Self {
            from: self.from + from,
            to: self.to + to,
            ..self
        }
    }
}

struct Carry<'p, 'a, M> {
    plan: &'p Plan<'a>,
    memory: &'p mut M,
    lenient: bool,
    objects: Vec<Object>,
    /// 前の番地と型から。
    known: BTreeMap<(u64, Id, bool), usize>,
    open: Vec<usize>,
    pointers: Vec<Pointer>,
    /// 前からある場所に書く番地。
    patches: Vec<(u64, u64)>,
    /// 前からある場所に、最後に写すはじめの値（どこから、どこへ、大きさ）。
    begun: Vec<(u64, u64, u64)>,
    /// 新しい形で表せない物。持ち主の欄が、はじめの値になる。
    broken: BTreeMap<(u64, Id, bool), String>,
    /// いま作っている静的変数の、新しい場所と番号。
    root: (u64, usize),
    done: Carried,
}

/// 主ループの状態と、`plan` にある静的変数のすべてを組み替える。
///
/// 前の版の歩みが止まっていて、錠を誰も持たないときに呼ぶ。
pub fn carry<M: Memory>(
    plan: &Plan<'_>,
    memory: &mut M,
    order: &Order,
) -> Result<Carried, Failure> {
    let mut carry = Carry {
        plan,
        memory,
        lenient: order.lenient,
        objects: Vec::new(),
        known: BTreeMap::new(),
        open: Vec::new(),
        pointers: Vec::new(),
        patches: Vec::new(),
        begun: Vec::new(),
        broken: BTreeMap::new(),
        root: (0, 0),
        done: Carried::default(),
    };
    loop {
        let broken = carry.broken.len();
        match carry.all(order) {
            Ok(()) => break,
            // 表せない物が 1 つ分かった。それを抜きに、初めからやり直す。
            Err(_) if carry.broken.len() > broken => carry.forget(),
            Err(stop) => {
                let way = plan.way_to(stop.pair);
                return Err(Failure(format!("{way}: {}", stop.why)));
            }
        }
    }
    carry.done.changed = plan.changes();
    if order.changed || plan.changes() {
        for &root in &plan.news {
            let Root { at, of, .. } = plan.now.roots[root];
            let shape = plan.now.shape(of);
            if !shape.shared {
                carry.root = (at, root);
                carry.lay(at, at, shape.size);
            }
        }
    }
    for index in 0..carry.patches.len() {
        let (at, value) = carry.patches[index];
        carry.memory.write(at, &value.to_le_bytes());
    }
    for index in 0..carry.begun.len() {
        let (from, to, size) = carry.begun[index];
        carry.memory.copy(from, to, size);
    }
    Ok(carry.done)
}

impl<M: Memory> Carry<'_, '_, M> {
    fn all(&mut self, order: &Order) -> Done {
        for Both { was, now, pair } in self.plan.roots.iter().copied() {
            let (from, to) = (self.plan.was.roots[was].at, self.plan.now.roots[now].at);
            self.root = (to, now);
            self.root(pair, from, to, true)?;
        }
        self.done.state = order.state;
        if let (Some(pair), Some(from)) = (self.plan.state, order.state) {
            let to = if self.plan.state_like() {
                from
            } else {
                let (size, align) = (self.new(pair).size, self.new(pair).align);
                self.memory
                    .allocate(size, align.into())
                    .ok_or_else(|| full(pair))?
            };
            self.done.state = Some(to);
            self.root(pair, from, to, false)?;
        }
        let mut next = 0;
        loop {
            while let Some(index) = self.open.pop() {
                let object = self.objects[index];
                if let Err(stop) = self.object(object) {
                    if !stop.hard && self.lenient {
                        self.broken.insert(self.key(&object), stop.why.clone());
                    }
                    return Err(stop);
                }
            }
            if next == self.pointers.len() {
                break;
            }
            self.adopt(next)?;
            next = self.pointers.len();
        }
        self.point()?;
        if !self.lenient {
            self.numbers(order)?;
        }
        self.done.seen = self.objects.len();
        Ok(())
    }

    fn forget(&mut self) {
        self.objects.clear();
        self.known.clear();
        self.open.clear();
        self.pointers.clear();
        self.patches.clear();
        self.begun.clear();
        self.done = Carried::default();
    }

    fn key(&self, object: &Object) -> (u64, Id, bool) {
        match object.items {
            Items::Row { pair, .. } => (object.was, self.plan.at(pair).was, false),
            Items::Node { pair, .. } => (object.was, self.plan.at(pair).was, true),
        }
    }

    /// 静的変数の `of` からの `size` バイトに書いてあるはじめの値を、`to` に置く。
    fn lay(&mut self, of: u64, to: u64, size: u64) {
        let (start, root) = self.root;
        self.memory.clear(to, size);
        for (at, bytes) in &self.plan.now.roots[root].image {
            let at = start + u64::from(*at);
            let (from, end) = (at.max(of), (at + bytes.len() as u64).min(of + size));
            if from < end {
                self.memory.write(
                    to + (from - of),
                    &bytes[(from - at) as usize..(end - at) as usize],
                );
            }
        }
    }

    /// 静的変数か、主ループの状態。`initial` は、書いてあるはじめの値がある。
    fn root(&mut self, pair: u32, from: u64, to: u64, initial: bool) -> Done {
        let one = self.plan.at(pair);
        let changed = !one.like || one.anew;
        if from == to {
            if changed {
                return Err(stop(pair, "置き場を分けずに、形だけが変わっています"));
            }
            return self.value(
                pair,
                Here {
                    from,
                    to,
                    fresh: false,
                    initial,
                },
            );
        }
        self.objects.push(Object {
            was: from,
            size: self.old(pair).size,
            now: to,
            items: Items::Row {
                pair,
                room: 1,
                first: 0,
                count: 0,
            },
        });
        if initial {
            self.lay(to, to, self.new(pair).size);
        }
        let here = Here {
            from,
            to,
            fresh: true,
            initial,
        };
        self.value(pair, here)
    }

    fn old(&self, pair: u32) -> &Shape {
        self.plan.was.shape(self.plan.at(pair).was)
    }

    fn new(&self, pair: u32) -> &Shape {
        self.plan.now.shape(self.plan.at(pair).now)
    }

    fn number(&self, at: u64, width: u8) -> u64 {
        let mut bytes = [0; 8];
        self.memory.read(at, &mut bytes[..usize::from(width)]);
        u64::from_le_bytes(bytes)
    }

    fn put(&mut self, at: u64, width: u8, value: u64) {
        self.memory
            .write(at, &value.to_le_bytes()[..usize::from(width)]);
    }

    /// 番地を書く。前からある場所なら、最後に。
    fn put_pointer(&mut self, here: Here, value: u64) {
        if here.fresh {
            self.put(here.to, 8, value);
        } else if self.number(here.to, 8) != value {
            self.patches.push((here.to, value));
        }
    }

    /// 欄 1 つぶんの値。別の値になったか、表せなければ、はじめの値にする。
    fn value(&mut self, pair: u32, here: Here) -> Done {
        if self.plan.at(pair).anew {
            return self.begin(pair, here);
        }
        let kept = (
            self.objects.len(),
            self.patches.len(),
            self.pointers.len(),
            self.begun.len(),
        );
        match self.turn(pair, here) {
            Err(stop)
                if !stop.hard
                    && self.lenient
                    && !self.new(pair).shared
                    && (here.initial || self.can_start(self.plan.at(pair).now)) =>
            {
                // 作りかけは誰にも見えない。覚えたことだけを取り消す。
                self.objects.truncate(kept.0);
                self.patches.truncate(kept.1);
                self.pointers.truncate(kept.2);
                self.begun.truncate(kept.3);
                self.known.retain(|_, index| *index < kept.0);
                self.open.retain(|index| *index < kept.0);
                let way = self.plan.way_to(stop.pair);
                self.done.restarted.push(format!("{way}: {}", stop.why));
                let (size, align) = (self.new(pair).size, self.new(pair).align);
                let to = if here.fresh {
                    here.to
                } else {
                    let to = self
                        .memory
                        .allocate(size, align.into())
                        .ok_or_else(|| full(pair))?;
                    self.begun.push((to, here.to, size));
                    to
                };
                if here.initial {
                    self.lay(here.to, to, size);
                    return Ok(());
                }
                self.memory.clear(to, size);
                self.start(self.plan.at(pair).now, to, true)
                    .map_err(|why| self::stop(pair, why))
            }
            done => done,
        }
    }

    fn begin(&mut self, pair: u32, here: Here) -> Done {
        if here.initial {
            return Ok(());
        }
        self.start(self.plan.at(pair).now, here.to, self.lenient)
            .map_err(|why| stop(pair, why))
    }

    /// 型として正しい値を、何か 1 つ書けるか。
    fn can_start(&self, id: Id) -> bool {
        let shape = self.plan.now.shape(id);
        shape.start.is_some()
            || shape.natural
                && match &shape.form {
                    Form::Fields(fields) => fields
                        .iter()
                        .all(|field| field.start.is_some() || self.can_start(field.of)),
                    Form::Row { of, .. } => self.can_start(*of),
                    Form::Variants { of, .. } => self.any(of).is_some(),
                    Form::Names(names) => !names.is_empty(),
                    Form::Owner { .. }
                    | Form::Reference { .. }
                    | Form::Function
                    | Form::Object { .. }
                    | Form::Unknown { .. } => false,
                    _ => true,
                }
    }

    /// `None` か、中身の無い選択肢か、書ける選択肢のうち最初の物。
    fn any(&self, of: &[super::Variant]) -> Option<usize> {
        let empty = |one: &super::Variant| {
            one.of.is_none_or(|inside| {
                matches!(&self.plan.now.shape(inside).form, Form::Fields(fields) if fields.is_empty())
            })
        };
        none(self.plan.now, of)
            .or_else(|| of.iter().position(empty))
            .or_else(|| {
                of.iter()
                    .position(|one| one.of.is_none_or(|inside| self.can_start(inside)))
            })
    }

    /// 0 で埋まった `to` に、はじめの値を書く。`any` なら、決まっていない選択肢は最初の物に
    /// する。1 つの値のために、それを持つ物をまるごと失わないため。
    fn start(&mut self, id: Id, to: u64, any: bool) -> Result<(), &'static str> {
        const UNKNOWN: &str = "何から始まるか分かりません";
        let now = self.plan.now;
        let shape = now.shape(id);
        if let Some(start) = &shape.start {
            self.memory.write(to, start);
            return Ok(());
        }
        if !shape.natural {
            return Err(UNKNOWN);
        }
        match &shape.form {
            Form::Plain | Form::Whole { .. } | Form::Address { .. } => {}
            Form::Tree(_) | Form::Shelf { .. } | Form::Once { .. } | Form::Maybe { .. } => {}
            Form::Fields(fields) => {
                for field in fields {
                    let to = to + u64::from(field.at);
                    match &field.start {
                        Some(start) => self.memory.write(to, start),
                        None => self.start(field.of, to, any)?,
                    }
                }
            }
            Form::Variants { tag, of } => {
                let which = none(now, of).or_else(|| any.then(|| self.any(of))?);
                let one = &of[which.ok_or(UNKNOWN)?];
                if let Some(inside) = one.of {
                    self.start(inside, to, any)?;
                }
                if let (Some(tag), Some(value)) = (tag, one.value) {
                    self.put(to + u64::from(tag.at), tag.width, value);
                }
            }
            Form::Names(names) if any => {
                let (value, _) = names.first().ok_or(UNKNOWN)?;
                self.put(to, shape.size as u8, *value);
            }
            Form::Row { of, count } => {
                let step = now.shape(*of).size;
                for index in 0..*count {
                    self.start(*of, to + index * step, any)?;
                }
            }
            Form::Slice { of, at, .. } | Form::List { of, at, .. } | Form::Ring { of, at, .. } => {
                let align = now.shape(*of).align;
                self.put(to + u64::from(*at), 8, align.into());
            }
            Form::Owner { .. }
            | Form::Reference { .. }
            | Form::Names(_)
            | Form::Function
            | Form::Object { .. }
            | Form::Unknown { .. } => return Err(UNKNOWN),
        }
        Ok(())
    }

    /// 1 つの値を新しい形にする。`fresh` でなければ、変わる番地だけを `patches` に足す。
    fn turn(&mut self, pair: u32, here: Here) -> Done {
        if self.plan.quiet(pair) {
            if here.fresh {
                self.memory.copy(here.from, here.to, self.old(pair).size);
            }
            return Ok(());
        }
        let plan = self.plan;
        let one = plan.at(pair);
        let (old, new) = (plan.was.shape(one.was), plan.now.shape(one.now));
        match (&one.way, &old.form, &new.form) {
            (Way::Plain, ..) => {
                if here.fresh {
                    self.memory.copy(here.from, here.to, old.size);
                }
            }
            (Way::Whole, Form::Whole { signed }, Form::Whole { signed: to }) if here.fresh => {
                let (from_width, to_width) = (old.size as u8, new.size as u8);
                let raw = self.number(here.from, from_width);
                let value = if *signed {
                    let spare = 64 - 8 * u32::from(from_width);
                    i128::from((raw as i64) << spare >> spare)
                } else {
                    i128::from(raw)
                };
                let bits = 8 * u32::from(to_width);
                let range = match to {
                    true => -(1i128 << (bits - 1))..1i128 << (bits - 1),
                    false => 0..1i128 << bits,
                };
                if !range.contains(&value) {
                    return Err(stop(pair, format!("値 {value} が新しい幅に入りません")));
                }
                self.put(here.to, to_width, value as u64);
            }
            (Way::Whole, ..) => {}
            (Way::Fields(parts), Form::Fields(was), Form::Fields(now)) => {
                for part in parts {
                    let field = &now[part.now];
                    let there = here.at(0, field.at.into());
                    match part.from {
                        Some((_, sub)) if plan.at(sub).anew => {
                            if !here.initial {
                                self.field(pair, field, there.to)?;
                            }
                        }
                        Some((from, sub)) => {
                            let there = here.at(was[from].at.into(), field.at.into());
                            if here.fresh || !plan.quiet(sub) {
                                self.value(sub, there)?;
                            }
                        }
                        None if here.initial => {}
                        None => self.field(pair, field, there.to)?,
                    }
                }
            }
            (
                Way::Variants(chosen),
                Form::Variants { tag, of: was },
                Form::Variants { tag: to, of: now },
            ) => {
                let which = self.variant(tag, was, here.from);
                let which = which.ok_or_else(|| stop(pair, "選択肢の番号が分かりません"))?;
                let Some(found) = &chosen[which] else {
                    let name = plan.was.word(was[which].name);
                    return Err(stop(pair, format!("新しい版にない選択肢 {name} です")));
                };
                let here = self.leave_initial(pair, here);
                if let Some(inside) = found.inside {
                    self.turn(inside, here)?;
                } else if let (true, Some(inside)) = (here.fresh, now[found.to].of) {
                    self.start(inside, here.to, self.lenient)
                        .map_err(|why| stop(pair, why))?;
                }
                if let (true, Some(to), Some(value)) = (here.fresh, to, now[found.to].value) {
                    self.put(here.to + u64::from(to.at), to.width, value);
                }
            }
            (Way::Names(turns), Form::Names(was), _) => {
                let value = self.number(here.from, old.size as u8);
                let which = was
                    .iter()
                    .position(|(one, _)| cut(*one, old.size) == value)
                    .ok_or_else(|| stop(pair, "選択肢の番号が分かりません"))?;
                let Some(to) = turns[which] else {
                    let name = plan.was.word(was[which].1);
                    return Err(stop(pair, format!("新しい版にない選択肢 {name} です")));
                };
                if here.fresh {
                    self.put(here.to, new.size as u8, to);
                }
            }
            (Way::Row(sub), Form::Row { of: a, count: was }, Form::Row { of: b, count: now }) => {
                let (from, to) = (plan.was.shape(*a).size, plan.now.shape(*b).size);
                for index in 0..*was.min(now) {
                    self.value(*sub, here.at(index * from, index * to))?;
                }
                if here.fresh && !here.initial {
                    for index in *was..*now {
                        self.start(*b, here.to + index * to, self.lenient)
                            .map_err(|why| stop(pair, why))?;
                    }
                }
            }
            (Way::Owner(sub), ..) => {
                let at = self.number(here.from, 8);
                let to = self.row(pair, *sub, at, 1, 0, 1)?;
                self.put_pointer(here, to);
            }
            (Way::Reference(sub), ..) => self.pointer(pair, here, Some((*sub, 1)), true),
            (Way::Address(sub), ..) => self.pointer(pair, here, sub.map(|sub| (sub, 1)), false),
            (
                Way::Slice(sub),
                Form::Slice {
                    owner, at, length, ..
                },
                Form::Slice {
                    at: at_now,
                    length: length_now,
                    ..
                },
            ) => {
                let count = self.number(here.from + u64::from(*length), 8);
                if here.fresh {
                    self.put(here.to + u64::from(*length_now), 8, count);
                }
                let there = here.at((*at).into(), (*at_now).into());
                if *owner {
                    let at = self.number(there.from, 8);
                    let to = self.row(pair, *sub, at, count, 0, count)?;
                    self.put_pointer(there, to);
                } else {
                    self.pointer(pair, there, Some((*sub, count)), true);
                }
            }
            (
                Way::List(sub),
                Form::List {
                    at,
                    capacity,
                    length,
                    ..
                },
                Form::List {
                    at: at_now,
                    capacity: capacity_now,
                    length: length_now,
                    ..
                },
            ) => {
                let count = self.number(here.from + u64::from(*length), 8);
                let room = self.number(here.from + u64::from(*capacity), 8);
                let there = here.at((*at).into(), (*at_now).into());
                let room = self.buffer(pair, *sub, there, room, 0, count)?;
                if here.fresh {
                    self.put(here.to + u64::from(*capacity_now), 8, room);
                    self.put(here.to + u64::from(*length_now), 8, count);
                }
            }
            (
                Way::Ring(sub),
                Form::Ring {
                    at,
                    capacity,
                    first,
                    length,
                    ..
                },
                Form::Ring {
                    at: at_now,
                    capacity: capacity_now,
                    first: first_now,
                    length: length_now,
                    ..
                },
            ) => {
                let count = self.number(here.from + u64::from(*length), 8);
                let room = self.number(here.from + u64::from(*capacity), 8);
                let head = self.number(here.from + u64::from(*first), 8);
                let there = here.at((*at).into(), (*at_now).into());
                let room = self.buffer(pair, *sub, there, room, head, count)?;
                if here.fresh {
                    self.put(here.to + u64::from(*capacity_now), 8, room);
                    self.put(here.to + u64::from(*first_now), 8, head);
                    self.put(here.to + u64::from(*length_now), 8, count);
                }
            }
            (Way::Tree(..), Form::Tree(was), Form::Tree(now)) => {
                let node = self.number(here.from + u64::from(was.node), 8);
                if here.fresh {
                    let length = self.number(here.from + u64::from(was.length), 8);
                    self.put(here.to + u64::from(now.length), 8, length);
                }
                if node == 0 {
                    return Ok(());
                }
                let height = self.number(here.from + u64::from(was.height), 8);
                if height > 24 {
                    return Err(stop(pair, "木の高さが読めません"));
                }
                if here.fresh {
                    self.put(here.to + u64::from(now.height), 8, height);
                }
                let to = self.node(pair, was, now, node, height)?;
                self.put_pointer(here.at(was.node.into(), now.node.into()), to);
            }
            (
                Way::Shelf(sub),
                Form::Shelf {
                    at, count, live, ..
                },
                Form::Shelf {
                    at: at_now,
                    count: count_now,
                    live: live_now,
                    ..
                },
            ) => {
                let here = self.leave_initial(pair, here);
                let (first, used) = self.live(pair, live, here.from, *count)?;
                let (from, to) = (self.old(*sub).size, self.new(*sub).size);
                // 場所の数が同じなら、同じ番号のまま。
                let (same, limit) = (count == count_now, usable(live_now, *count_now));
                if used > limit {
                    return Err(stop(
                        pair,
                        format!("{used} 個あり、新しい版の {limit} 個に入りません"),
                    ));
                }
                for index in 0..used {
                    let place = (first + index) % count;
                    let to_place = if same { place } else { index };
                    self.turn(
                        *sub,
                        here.at(
                            u64::from(*at) + place * from,
                            u64::from(*at_now) + to_place * to,
                        ),
                    )?;
                }
                if here.fresh {
                    let first = if same { first } else { 0 };
                    self.put_live(live_now, here.to, *count_now, first, used);
                }
            }
            (
                Way::Once(sub),
                Form::Once { status, value, .. },
                Form::Once {
                    status: status_now,
                    value: value_now,
                    ..
                },
            ) => {
                let state = self.number(here.from + u64::from(*status), 1) as u8;
                if state != ONCE_DONE {
                    // まだ決まっていない。新しい版が決める。
                    return Ok(());
                }
                let here = self.leave_initial(pair, here);
                self.turn(*sub, here.at((*value).into(), (*value_now).into()))?;
                if here.fresh {
                    self.put(here.to + u64::from(*status_now), 1, state.into());
                }
            }
            (Way::Maybe(_), ..) if here.fresh => {
                self.memory.copy(here.from, here.to, old.size.min(new.size));
            }
            (Way::Maybe(_), ..) => {}
            (Way::Function, ..) => {
                let at = self.number(here.from, 8);
                let to = self.code(pair, at)?;
                self.put_pointer(here, to);
            }
            (
                Way::Object,
                Form::Object {
                    owner,
                    at,
                    table,
                    methods,
                    ..
                },
                Form::Object {
                    at: at_now,
                    table: table_now,
                    methods: methods_now,
                    ..
                },
            ) => {
                let there = here.at((*table).into(), (*table_now).into());
                let entry = self.number(there.from, 8);
                let to = self.code(pair, entry)?;
                if to == entry && methods != methods_now {
                    return Err(stop(pair, "メソッドの並びが変わりました"));
                }
                self.put_pointer(there, to);
                let there = here.at((*at).into(), (*at_now).into());
                let sub = self
                    .names_at(entry)
                    .into_iter()
                    .find_map(|name| plan.index_of(plan.table_was(name)?, plan.table_like(name)?));
                if !*owner {
                    self.pointer(pair, there, sub.map(|sub| (sub, 1)), true);
                    return Ok(());
                }
                let at = self.number(there.from, 8);
                match sub {
                    Some(sub) => {
                        let to = self.row(pair, sub, at, 1, 0, 1)?;
                        self.put_pointer(there, to);
                    }
                    None if !self.plan.changes() => {
                        if here.fresh {
                            self.put(there.to, 8, at);
                        }
                    }
                    None => return Err(stop(pair, "先の物の型が分かりません")),
                }
            }
            (Way::Unknown, ..) if one.like => {
                if here.fresh {
                    self.memory.copy(here.from, here.to, old.size);
                }
            }
            _ => return Err(stop(pair, "別の種類の値になりました")),
        }
        Ok(())
    }

    /// 新しい欄のはじめの値。
    fn field(&mut self, pair: u32, field: &super::Field, to: u64) -> Done {
        match &field.start {
            Some(start) => {
                self.memory.write(to, start);
                Ok(())
            }
            None => self.start(field.of, to, self.lenient).map_err(|why| {
                let name = self.plan.now.word(field.name);
                stop(pair, format!("欄 {name} が{why}"))
            }),
        }
    }

    /// ここから先は、書いてある初めの値と中身がそろわない。
    fn leave_initial(&mut self, pair: u32, here: Here) -> Here {
        if here.initial && here.fresh {
            let size = self.new(pair).size;
            self.memory.clear(here.to, size);
        }
        Here {
            initial: false,
            ..here
        }
    }

    fn variant(&self, tag: &Option<Slot>, of: &[super::Variant], at: u64) -> Option<usize> {
        let Some(tag) = tag else {
            return Some(0);
        };
        let value = self.number(at + u64::from(tag.at), tag.width);
        of.iter()
            .position(|one| {
                one.value
                    .is_some_and(|one| cut(one, tag.width.into()) == value)
            })
            .or_else(|| of.iter().position(|one| one.value.is_none()))
    }

    /// 生きた値の始まりと数。
    fn live(&self, pair: u32, live: &Live, at: u64, room: u64) -> Done<(u64, u64)> {
        let (first, used) = match live {
            Live::Length(length) => (0, self.number(at + u64::from(length.at), length.width)),
            Live::Ends { front, back, full } => {
                let front = self.number(at + u64::from(*front), 8);
                let back = self.number(at + u64::from(*back), 8);
                if front >= room || back >= room {
                    return Err(stop(pair, "輪の端が読めません"));
                }
                let full = full.is_some_and(|full| self.number(at + u64::from(full), 1) != 0);
                let used = if full {
                    room
                } else {
                    (back + room - front) % room
                };
                (front, used)
            }
        };
        if used > room {
            return Err(stop(pair, "数が読めません"));
        }
        Ok((first, used))
    }

    fn put_live(&mut self, live: &Live, to: u64, room: u64, first: u64, used: u64) {
        match live {
            Live::Length(length) => self.put(to + u64::from(length.at), length.width, used),
            Live::Ends { front, back, full } => {
                self.put(to + u64::from(*front), 8, first);
                self.put(to + u64::from(*back), 8, (first + used) % room);
                if let Some(full) = full {
                    self.put(to + u64::from(*full), 1, u64::from(used == room));
                }
            }
        }
    }

    /// `Vec` と `VecDeque` の先。新しい場所の数を返す。
    fn buffer(
        &mut self,
        pair: u32,
        sub: u32,
        there: Here,
        room: u64,
        first: u64,
        count: u64,
    ) -> Done<u64> {
        let (from, to) = (self.old(sub).size, self.new(sub).size);
        // 中身の無い値の `Vec` は場所を持たず、数だけが意味を持つ。
        let room = if from == 0 { count } else { room };
        if count > room || (first != 0 && first >= room) {
            return Err(stop(pair, "数が読めません"));
        }
        let at = self.number(there.from, 8);
        let target = if from == 0 && to == 0 {
            at
        } else if room == 0 {
            if self.plan.at(sub).like {
                at
            } else {
                self.new(sub).align.into()
            }
        } else {
            self.row(pair, sub, at, room, first, count)?
        };
        self.put_pointer(there, target);
        Ok(if to == 0 { 0 } else { room })
    }

    /// `at` から並ぶ値の、新しい番地。中身は後でたどる。
    fn row(
        &mut self,
        pair: u32,
        sub: u32,
        at: u64,
        room: u64,
        first: u64,
        count: u64,
    ) -> Done<u64> {
        let (old, new) = (self.old(sub), self.new(sub));
        let (size, to_size) = (old.size.checked_mul(room), new.size.checked_mul(room));
        let (Some(size), Some(to_size)) = (size, to_size) else {
            return Err(stop(pair, "大きさが読めません"));
        };
        let (align, like) = (new.align, self.plan.at(sub).like);
        if room == 0 || (size == 0 && to_size == 0) || (like && self.plan.quiet(sub)) {
            return Ok(at);
        }
        if self.plan.at(sub).anew {
            return Err(stop(pair, "先の値が別の物になりました"));
        }
        if size == 0 {
            return Err(stop(pair, "中身の無かった値に中身ができました"));
        }
        if at < 0x1000 || !at.is_multiple_of(old.align.into()) {
            return Err(stop(pair, "番地が読めません"));
        }
        if old.shared && !like {
            return Err(stop(pair, "カーネルや装置も使う物は動かせません"));
        }
        let items = Items::Row {
            pair: sub,
            room,
            first,
            count,
        };
        let key = (at, self.plan.at(sub).was, false);
        let stays = like && !self.memory.fixed(at);
        self.place(pair, key, items, size, (!stays).then_some((to_size, align)))
    }

    fn node(&mut self, pair: u32, was: &Tree, now: &Tree, at: u64, height: u64) -> Done<u64> {
        let Way::Tree(key, value) = self.plan.at(pair).way else {
            return Err(stop(pair, "木ではありません"));
        };
        let like = was.same_nodes(now) && [key, value].iter().all(|&sub| self.plan.at(sub).like);
        if at < 0x1000 || !at.is_multiple_of(was.leaf.1.into()) {
            return Err(stop(pair, "節の番地が読めません"));
        }
        let (size, room) = match height {
            0 => (was.leaf.0, now.leaf),
            _ => (was.inner.0, now.inner),
        };
        self.place(
            pair,
            (at, self.plan.at(pair).was, true),
            Items::Node { pair, height },
            size.into(),
            (!like).then_some((room.0.into(), room.1)),
        )
    }

    /// 物を 1 度だけ覚える。`fresh` は、新しい場所の大きさと揃え方。
    fn place(
        &mut self,
        pair: u32,
        key: (u64, Id, bool),
        items: Items,
        size: u64,
        fresh: Option<(u64, u32)>,
    ) -> Done<u64> {
        if let Some(why) = self.broken.get(&key) {
            return Err(stop(pair, why.clone()));
        }
        if let Some(&index) = self.known.get(&key) {
            // 参照から先に見つけた物より、持ち主が知る大きさのほうが正しい。
            if self.objects[index].size >= size {
                return Ok(self.objects[index].now);
            }
        }
        let now = match fresh {
            None => key.0,
            Some((size, align)) => {
                let at = self
                    .memory
                    .allocate(size, align.into())
                    .ok_or_else(|| full(pair))?;
                self.done.made += 1;
                self.done.bytes += size;
                at
            }
        };
        let index = self.objects.len();
        self.objects.push(Object {
            was: key.0,
            size,
            now,
            items,
        });
        self.known.insert(key, index);
        self.open.push(index);
        Ok(now)
    }

    /// 物の中身。
    fn object(&mut self, object: Object) -> Done {
        let fresh = object.was != object.now;
        match object.items {
            Items::Row {
                pair,
                room,
                first,
                count,
            } => {
                let (from, to) = (self.old(pair).size, self.new(pair).size);
                for index in 0..count {
                    let place = (first + index) % room;
                    self.turn(
                        pair,
                        Here {
                            from: object.was + place * from,
                            to: object.now + place * to,
                            fresh,
                            initial: false,
                        },
                    )?;
                }
                Ok(())
            }
            Items::Node { pair, height } => self.node_inside(pair, object, height, fresh),
        }
    }

    fn node_inside(&mut self, pair: u32, object: Object, height: u64, fresh: bool) -> Done {
        let plan = self.plan;
        let one = plan.at(pair);
        let (Way::Tree(key, value), Form::Tree(was), Form::Tree(now)) = (
            &one.way,
            &plan.was.shape(one.was).form,
            &plan.now.shape(one.now).form,
        ) else {
            return Err(stop(pair, "木ではありません"));
        };
        let here = Here {
            from: object.was,
            to: object.now,
            fresh,
            initial: false,
        };
        let count = self.number(here.from + u64::from(was.count), 2);
        if count > TREE_KEYS.into() {
            return Err(stop(pair, "節の数が読めません"));
        }
        for (sub, from, to) in [(*key, was.keys, now.keys), (*value, was.values, now.values)] {
            if plan.quiet(sub) && !fresh {
                continue;
            }
            let (step, to_step) = (self.old(sub).size, self.new(sub).size);
            for index in 0..count {
                self.turn(
                    sub,
                    here.at(
                        u64::from(from) + index * step,
                        u64::from(to) + index * to_step,
                    ),
                )?;
            }
        }
        if height != 0 {
            for index in 0..=count {
                let there = here.at(
                    u64::from(was.edges) + 8 * index,
                    u64::from(now.edges) + 8 * index,
                );
                let child = self.number(there.from, 8);
                let to = self.node(pair, was, now, child, height - 1)?;
                self.put_pointer(there, to);
                if fresh {
                    self.put(to + u64::from(now.parent), 8, object.now);
                    self.put(to + u64::from(now.parent_index), 2, index);
                }
            }
        }
        if fresh {
            self.put(here.to + u64::from(now.count), 2, count);
        }
        Ok(())
    }

    fn pointer(&mut self, pair: u32, here: Here, of: Option<(u32, u64)>, whole: bool) {
        let to = self.number(here.from, 8);
        if here.fresh {
            self.put(here.to, 8, to);
        }
        if to != 0 && of.is_none_or(|(_, count)| count != 0) {
            self.pointers.push(Pointer {
                at: here.to,
                fresh: here.fresh,
                to,
                of,
                whole,
                pair,
            });
        }
    }

    /// 動かした物の範囲を、番地の順に。ほかの中に入る物は除く。
    fn moved(&self) -> Vec<(u64, u64, usize)> {
        let mut all: Vec<(u64, u64, usize)> = self
            .objects
            .iter()
            .enumerate()
            .filter(|(_, one)| one.was != one.now && one.size != 0)
            .map(|(index, one)| (one.was, one.was + one.size, index))
            .collect();
        all.sort_unstable_by_key(|&(start, end, index)| (start, u64::MAX - end, index));
        let mut outer: Vec<(u64, u64, usize)> = Vec::with_capacity(all.len());
        for one in all {
            if outer.last().is_none_or(|last| one.1 > last.1) {
                outer.push(one);
            }
        }
        outer
    }

    /// 持ち主が見つからない参照の先（`Box::leak` した物など）を、物として扱う。
    fn adopt(&mut self, from: usize) -> Done {
        let moved = self.moved();
        let mut lost: Vec<Pointer> = Vec::new();
        for pointer in &self.pointers[from..] {
            if let (true, Some((sub, _))) = (pointer.whole, pointer.of)
                && !self.plan.quiet(sub)
                && find(&moved, pointer.to).is_none()
            {
                lost.push(*pointer);
            }
        }
        // 大きい物から。小さい物は、その中にあるかもしれない。
        let size = |carry: &Self, pointer: &Pointer| {
            pointer
                .of
                .map_or(0, |(sub, count)| carry.old(sub).size.saturating_mul(count))
        };
        lost.sort_by_key(|pointer| u64::MAX - size(self, pointer));
        let mut taken: BTreeMap<u64, u64> = BTreeMap::new();
        for pointer in lost {
            let Some((sub, count)) = pointer.of else {
                continue;
            };
            let end = pointer.to.saturating_add(size(self, &pointer));
            let inside = taken
                .range(..=pointer.to)
                .next_back()
                .is_some_and(|(_, &last)| end <= last);
            if inside && !self.plan.at(sub).like {
                continue;
            }
            self.row(pointer.pair, sub, pointer.to, count, 0, count)?;
            if !self.plan.at(sub).like {
                taken.insert(pointer.to, end);
            }
        }
        Ok(())
    }

    /// 持ち主ではないポインターを、動いた先に向ける。
    fn point(&mut self) -> Done {
        let moved = self.moved();
        for index in 0..self.pointers.len() {
            let pointer = self.pointers[index];
            let Some(object) = find(&moved, pointer.to) else {
                continue;
            };
            let object = self.objects[object];
            let to = self
                .inside(&object, pointer.to, pointer.of.map(|(sub, _)| sub))
                .ok_or_else(|| stop(pointer.pair, "指していた所が、新しい形にありません"))?;
            if pointer.fresh {
                self.put(pointer.at, 8, to);
            } else {
                self.patches.push((pointer.at, to));
            }
        }
        Ok(())
    }

    /// 動かした物の中の番地の、新しい番地。
    fn inside(&self, object: &Object, at: u64, want: Option<u32>) -> Option<u64> {
        let offset = at - object.was;
        match object.items {
            Items::Row { pair, .. } => {
                let (from, to) = (self.old(pair).size, self.new(pair).size);
                let (index, rest) = (offset / from.max(1), offset % from.max(1));
                let start = object.was + index * from;
                Some(object.now + index * to + self.deep(pair, start, rest, want)?.0)
            }
            Items::Node { pair, .. } => {
                let one = self.plan.at(pair);
                let (Way::Tree(key, value), Form::Tree(was), Form::Tree(now)) = (
                    &one.way,
                    &self.plan.was.shape(one.was).form,
                    &self.plan.now.shape(one.now).form,
                ) else {
                    return None;
                };
                [(*key, was.keys, now.keys), (*value, was.values, now.values)]
                    .into_iter()
                    .find_map(|(sub, from, to)| {
                        let step = self.old(sub).size;
                        let into = offset.checked_sub(from.into())?;
                        let index = into.checked_div(step)?;
                        (index < u64::from(TREE_KEYS)).then_some(())?;
                        let start = object.was + u64::from(from) + index * step;
                        let (deep, _) = self.deep(sub, start, into % step, want)?;
                        Some(object.now + u64::from(to) + index * self.new(sub).size + deep)
                    })
            }
        }
    }

    /// 値の先頭から `offset` の所の、新しい位置と、そこが `want` の型そのものかどうか。`from` は
    /// 前の値の番地。型の合う所が無ければ、先頭は先頭とみなす。
    fn deep(&self, pair: u32, from: u64, offset: u64, want: Option<u32>) -> Option<(u64, bool)> {
        let plan = self.plan;
        let one = plan.at(pair);
        if one.anew {
            return None;
        }
        if offset == 0 && want.is_some_and(|want| plan.at(want).was == one.was) {
            return Some((0, true));
        }
        let (old, new) = (plan.was.shape(one.was), plan.now.shape(one.now));
        // 並びの中の 1 つ。
        let one_of = |sub: u32, start: u64, to: u64, count: u64| {
            let into = offset.checked_sub(start)?;
            let step = self.old(sub).size;
            let index = into.checked_div(step)?;
            (index < count).then_some(())?;
            let (deep, exact) = self.deep(sub, from + start + index * step, into % step, want)?;
            Some((to + index * self.new(sub).size + deep, exact))
        };
        let found = match (&one.way, &old.form, &new.form) {
            (Way::Fields(parts), Form::Fields(was), Form::Fields(now)) => {
                parts.iter().find_map(|part| {
                    let (at, sub) = part.from?;
                    one_of(sub, was[at].at.into(), now[part.now].at.into(), 1)
                })
            }
            (Way::Variants(chosen), Form::Variants { tag, of }, _) => {
                let which = self.variant(tag, of, from)?;
                self.deep(chosen[which].as_ref()?.inside?, from, offset, want)
            }
            (Way::Row(sub), Form::Row { count: was, .. }, Form::Row { count: now, .. }) => {
                one_of(*sub, 0, 0, *was.min(now))
            }
            (
                Way::Shelf(sub),
                Form::Shelf { at, count, .. },
                Form::Shelf {
                    at: to,
                    count: count_now,
                    ..
                },
            ) if count == count_now => one_of(*sub, (*at).into(), (*to).into(), *count),
            (Way::Once(sub), Form::Once { value, .. }, Form::Once { value: to, .. }) => {
                one_of(*sub, (*value).into(), (*to).into(), 1)
            }
            _ => one.like.then_some((offset, false)),
        };
        match found {
            Some((_, false)) | None if offset == 0 => Some((0, false)),
            found => found,
        }
    }

    fn names_at(&self, at: u64) -> Vec<u64> {
        let mut names: Vec<u64> = self.plan.names_at(at).collect();
        if names.is_empty() {
            names.extend(self.memory.older_code(at));
        }
        names
    }

    /// 前の版のコードの番地に当たる、新しい版の番地。
    fn code(&self, pair: u32, at: u64) -> Done<u64> {
        let names = self.names_at(at);
        let mut found = names.iter().map(|name| self.plan.code_named(*name));
        let first = found.next().flatten();
        // まとめられていた関数が別々になったら、どれを指していたか分からない。
        let one = found.all(|other| other == first);
        match first {
            Some(to) if one => Ok(to),
            // 何も変わっていなければ、前のコードはそのまま正しく動く。
            _ if !self.plan.changes() => Ok(at),
            _ => Err(stop(pair, "覚えている関数が、新しい版で分かりません")),
        }
    }

    /// 動かした物の番地を、ポインターではなく数として覚えている所が無いか。
    fn numbers(&mut self, order: &Order) -> Done {
        let moved = self.moved();
        if moved.is_empty() {
            return Ok(());
        }
        for both in &self.plan.roots {
            let at = self.plan.was.roots[both.was].at;
            self.number_inside(both.pair, self.plan.was.roots[both.was].of, at, &moved)?;
        }
        if let (Some(pair), Some(from)) = (self.plan.state, order.state) {
            self.number_inside(pair, self.plan.at(pair).was, from, &moved)?;
        }
        Ok(())
    }

    fn number_inside(&self, root: u32, of: Id, at: u64, moved: &[(u64, u64, usize)]) -> Done {
        let was = self.plan.was;
        let shape = was.shape(of);
        match &shape.form {
            Form::Whole { signed: false } if shape.size == 8 => {
                let value = self.number(at, 8);
                if find(moved, value).is_some() {
                    return Err(stop(root, "組み替える物の番地を、数として覚えています"));
                }
                Ok(())
            }
            Form::Fields(fields) => fields.iter().try_for_each(|field| {
                self.number_inside(root, field.of, at + u64::from(field.at), moved)
            }),
            Form::Variants { tag, of } => {
                let inside = self.variant(tag, of, at).and_then(|which| of[which].of);
                inside.map_or(Ok(()), |of| self.number_inside(root, of, at, moved))
            }
            // 長い並びは、中身のデータ。番地を 1 つ覚えておく所ではない。
            Form::Row { of, count } if *count <= 64 => {
                let step = was.shape(*of).size;
                (0..*count)
                    .try_for_each(|index| self.number_inside(root, *of, at + index * step, moved))
            }
            Form::Once { of, status, value } => {
                if self.number(at + u64::from(*status), 1) as u8 != ONCE_DONE {
                    return Ok(());
                }
                self.number_inside(root, *of, at + u64::from(*value), moved)
            }
            _ => Ok(()),
        }
    }
}

fn stop(pair: u32, why: impl ToString) -> Stop {
    Stop {
        pair,
        why: why.to_string(),
        hard: false,
    }
}

fn full(pair: u32) -> Stop {
    Stop {
        hard: true,
        ..stop(pair, "メモリーが足りません")
    }
}

fn cut(value: u64, size: u64) -> u64 {
    match size {
        0 => 0,
        1..8 => value & ((1 << (8 * size)) - 1),
        _ => value,
    }
}

fn usable(live: &Live, room: u64) -> u64 {
    match live {
        Live::Ends { full: None, .. } => room - 1,
        _ => room,
    }
}

fn find(moved: &[(u64, u64, usize)], at: u64) -> Option<usize> {
    let after = moved.partition_point(|&(start, ..)| start <= at);
    let &(_, end, index) = moved.get(after.checked_sub(1)?)?;
    (at < end).then_some(index)
}
