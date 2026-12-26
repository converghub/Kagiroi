//! 2 つの版の形を、動いているデータがたどれるところまで並べて見て、どう組み替えるかを決める。

use super::{Field, Form, Id, Live, Shape, Shapes, Word};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

/// 同じ場所にある値の、2 つの版での型。
pub(super) struct Pair {
    pub(super) was: Id,
    pub(super) now: Id,
    pub(super) way: Way,
    /// 値そのもののバイトは、組み替えなくても新しい形になっている。
    pub(super) like: bool,
    /// 別の値になった。前の値は使えない。
    pub(super) anew: bool,
    /// たどって確かめるところがある。
    pub(super) stirs: bool,
    /// 名前が違う。形まで同じなら、名前が変わっただけとみなす。
    renamed: bool,
    /// はじめに見つけた道。
    from: Option<(u32, Word)>,
}

/// 値の組み替え方。数字は組の番号。
pub(super) enum Way {
    /// 種類が違う。
    Other,
    Plain,
    Whole,
    /// 新しい欄ごと。
    Fields(Vec<Part>),
    /// 前の選択肢ごと。
    Variants(Vec<Option<Chosen>>),
    /// 前の選択肢ごとの、新しい番号。
    Names(Vec<Option<u64>>),
    Row(u32),
    Owner(u32),
    Reference(u32),
    Address(Option<u32>),
    Slice(u32),
    List(u32),
    Ring(u32),
    Tree(u32, u32),
    Shelf(u32),
    Once(u32),
    Maybe(u32),
    Function,
    Object,
    Unknown,
}

pub(super) struct Part {
    pub(super) now: usize,
    /// 前の欄。
    pub(super) from: Option<(usize, u32)>,
}

pub(super) struct Chosen {
    pub(super) to: usize,
    pub(super) inside: Option<u32>,
}

/// 両方の版にある静的変数。
#[derive(Clone, Copy)]
pub(super) struct Both {
    pub(super) was: usize,
    pub(super) now: usize,
    pub(super) pair: u32,
}

/// 作る人に伝えること。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum News {
    /// 増えた欄と、はじめの値。
    Added {
        whole: String,
        field: String,
        start: String,
    },
    /// 別の型になった欄。前の値は残らない。
    Replaced {
        whole: String,
        field: String,
        start: String,
    },
    /// なくなった欄。
    Dropped { whole: String, field: String },
    /// 初めの値に戻る静的変数。
    Restarted { root: String },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Edge {
    /// 値の中にある。
    Inside,
    /// 番地の先にある。
    Behind,
}

/// 組の値を、どこで作るか。
#[derive(Clone, Copy, Default)]
struct Used {
    /// 静的変数の、書いてあるはじめの値の上。
    written: bool,
    /// ほかの所。
    made: bool,
}

impl Used {
    fn any(self) -> bool {
        self.written || self.made
    }
}

/// 前の版から新しい版への組み替え方。
pub struct Plan<'a> {
    pub(super) was: &'a Shapes,
    pub(super) now: &'a Shapes,
    pub(super) pairs: Vec<Pair>,
    index: BTreeMap<(Id, Id), u32>,
    pub(super) roots: Vec<Both>,
    /// 新しい版にしかない静的変数。
    pub(super) news: Vec<usize>,
    pub(super) state: Option<u32>,
    /// 番地か形が変わる物がある。
    moves: bool,
    /// 新しい版での型の、はじめの値が決まるか。
    starts: Vec<Option<bool>>,
    /// 名前の指紋の順。
    pub(super) code: Vec<(u64, usize)>,
}

impl<'a> Plan<'a> {
    pub fn new(was: &'a Shapes, now: &'a Shapes) -> Self {
        let mut plan = Self {
            was,
            now,
            pairs: Vec::new(),
            index: BTreeMap::new(),
            roots: Vec::new(),
            news: Vec::new(),
            state: None,
            moves: false,
            starts: vec![None; now.shapes.len()],
            code: now
                .code
                .iter()
                .enumerate()
                .map(|(at, code)| (code.name, at))
                .collect(),
        };
        plan.code.sort_unstable();
        let mut names: Vec<(u64, usize)> = was
            .roots
            .iter()
            .enumerate()
            .map(|(at, root)| (root.name, at))
            .collect();
        names.sort_unstable();
        for (at, root) in now.roots.iter().enumerate() {
            let found = names.binary_search_by_key(&root.name, |(name, _)| *name);
            let Ok(found) = found else {
                plan.news.push(at);
                continue;
            };
            let other = names[found].1;
            let pair = plan.pair(was.roots[other].of, root.of, None);
            plan.roots.push(Both {
                was: other,
                now: at,
                pair,
            });
        }
        if let (Some(a), Some(b)) = (was.state, now.state) {
            plan.state = Some(plan.pair(a, b, None));
        }
        let mut edges: Vec<(u32, u32, Edge)> = Vec::new();
        let mut at = 0;
        while at < plan.pairs.len() {
            plan.explore(at as u32, &mut edges);
            at += 1;
        }
        plan.settle(&edges);
        plan
    }

    fn pair(&mut self, was: Id, now: Id, from: Option<(u32, Word)>) -> u32 {
        let next = self.pairs.len() as u32;
        let pair = *self.index.entry((was, now)).or_insert(next);
        if pair == next {
            self.pairs.push(Pair {
                was,
                now,
                way: Way::Other,
                like: true,
                anew: false,
                stirs: false,
                renamed: false,
                from,
            });
        }
        pair
    }

    /// 2 つの型を並べ、先の型の組を足す。
    fn explore(&mut self, at: u32, edges: &mut Vec<(u32, u32, Edge)>) {
        let (was, now) = (self.was, self.now);
        let (a, b) = (self.pairs[at as usize].was, self.pairs[at as usize].now);
        let (old, new) = (was.shape(a), now.shape(b));
        let mut like = old.size == new.size;
        let mut other = false;
        let mut renamed = false;
        let mut go = |plan: &mut Self, a: Id, b: Id, label: Word, edge: Edge| {
            let to = plan.pair(a, b, Some((at, label)));
            edges.push((at, to, edge));
            to
        };
        // 名前の無い段。
        let bare = Word::MAX;
        let named = |name| if old.library { bare } else { name };
        let way = match (&old.form, &new.form) {
            (Form::Plain, Form::Plain) => {
                other = old.name != new.name || !like;
                Way::Plain
            }
            (Form::Whole { signed: a }, Form::Whole { signed: b }) => {
                like &= a == b;
                Way::Whole
            }
            (Form::Fields(a), Form::Fields(b)) => {
                renamed = old.name != new.name;
                like &= a.len() == b.len();
                let mut parts = Vec::new();
                for (now_at, field) in b.iter().enumerate() {
                    let name = now.word(field.name);
                    let from = a.iter().position(|one| was.word(one.name) == name);
                    like &= from.is_some_and(|from| a[from].at == field.at);
                    let from = from.map(|from| {
                        let label = named(a[from].name);
                        let pair = go(self, a[from].of, field.of, label, Edge::Inside);
                        (from, pair)
                    });
                    parts.push(Part { now: now_at, from });
                }
                Way::Fields(parts)
            }
            (Form::Variants { tag: ta, of: a }, Form::Variants { tag: tb, of: b }) => {
                renamed = old.name != new.name;
                like &= ta == tb;
                let mut chosen = Vec::new();
                for one in a {
                    let name = was.word(one.name);
                    let to = b.iter().position(|other| now.word(other.name) == name);
                    like &= to.is_some_and(|to| b[to].value == one.value);
                    chosen.push(to.map(|to| Chosen {
                        to,
                        inside: match (one.of, b[to].of) {
                            (Some(a), Some(b)) => {
                                Some(go(self, a, b, named(one.name), Edge::Inside))
                            }
                            _ => None,
                        },
                    }));
                }
                Way::Variants(chosen)
            }
            (Form::Names(a), Form::Names(b)) => {
                renamed = old.name != new.name;
                let mut turns = Vec::new();
                for (value, name) in a {
                    let name = was.word(*name);
                    let to = b.iter().find(|(_, other)| now.word(*other) == name);
                    like &= to.is_some_and(|(to, _)| to == value);
                    turns.push(to.map(|(to, _)| *to));
                }
                Way::Names(turns)
            }
            (Form::Row { of: a, count: ca }, Form::Row { of: b, count: cb }) => {
                like &= ca == cb;
                Way::Row(go(self, *a, *b, bare, Edge::Inside))
            }
            (Form::Owner { of: a }, Form::Owner { of: b }) => {
                Way::Owner(go(self, *a, *b, bare, Edge::Behind))
            }
            (Form::Reference { of: a }, Form::Reference { of: b }) => {
                Way::Reference(go(self, *a, *b, bare, Edge::Behind))
            }
            (Form::Address { of: a }, Form::Address { of: b }) => Way::Address(match (a, b) {
                (Some(a), Some(b)) => Some(go(self, *a, *b, bare, Edge::Behind)),
                _ => None,
            }),
            (
                Form::Slice {
                    of: a,
                    owner: oa,
                    at: aa,
                    length: la,
                },
                Form::Slice {
                    of: b,
                    owner: ob,
                    at: ab,
                    length: lb,
                },
            ) if oa == ob => {
                like &= (aa, la) == (ab, lb);
                Way::Slice(go(self, *a, *b, bare, Edge::Behind))
            }
            (
                Form::List {
                    of: a,
                    at: aa,
                    capacity: ca,
                    length: la,
                },
                Form::List {
                    of: b,
                    at: ab,
                    capacity: cb,
                    length: lb,
                },
            ) => {
                like &= (aa, ca, la) == (ab, cb, lb);
                Way::List(go(self, *a, *b, bare, Edge::Behind))
            }
            (
                Form::Ring {
                    of: a,
                    at: aa,
                    capacity: ca,
                    first: fa,
                    length: la,
                },
                Form::Ring {
                    of: b,
                    at: ab,
                    capacity: cb,
                    first: fb,
                    length: lb,
                },
            ) => {
                like &= (aa, ca, fa, la) == (ab, cb, fb, lb);
                Way::Ring(go(self, *a, *b, bare, Edge::Behind))
            }
            (Form::Tree(a), Form::Tree(b)) => {
                like &= (a.node, a.height, a.length) == (b.node, b.height, b.length);
                // 節の作りが違うのに、鍵と値からは分からない。
                let sizes = |of: &Shapes, tree: &super::Tree| {
                    [tree.key, tree.value].map(|id| (of.shape(id).size, of.shape(id).align))
                };
                other = sizes(was, a) == sizes(now, b) && !a.same_nodes(b);
                Way::Tree(
                    go(self, a.key, b.key, bare, Edge::Behind),
                    go(self, a.value, b.value, bare, Edge::Behind),
                )
            }
            (
                Form::Shelf {
                    of: a,
                    at: aa,
                    count: ca,
                    live: la,
                },
                Form::Shelf {
                    of: b,
                    at: ab,
                    count: cb,
                    live: lb,
                },
            ) if matches!(
                (la, lb),
                (Live::Length(_), Live::Length(_)) | (Live::Ends { .. }, Live::Ends { .. })
            ) =>
            {
                like &= (aa, ca, la) == (ab, cb, lb);
                Way::Shelf(go(self, *a, *b, bare, Edge::Inside))
            }
            (
                Form::Once {
                    of: a,
                    status: sa,
                    value: va,
                },
                Form::Once {
                    of: b,
                    status: sb,
                    value: vb,
                },
            ) => {
                like &= (sa, va) == (sb, vb);
                Way::Once(go(self, *a, *b, bare, Edge::Inside))
            }
            (Form::Maybe { of: a }, Form::Maybe { of: b }) => {
                Way::Maybe(go(self, *a, *b, bare, Edge::Inside))
            }
            (Form::Function, Form::Function) => Way::Function,
            (
                Form::Object {
                    owner: oa,
                    at: aa,
                    table: ta,
                    subject,
                    ..
                },
                Form::Object {
                    owner: ob,
                    at: ab,
                    table: tb,
                    subject: other,
                    ..
                },
            ) if oa == ob && subject == other => {
                like &= (aa, ta) == (ab, tb);
                for code in &was.code {
                    if let Some((a, of)) = code.table
                        && of == *subject
                        && let Some(b) = self.table_like(code.name)
                    {
                        go(self, a, b, bare, Edge::Behind);
                    }
                }
                Way::Object
            }
            (
                Form::Unknown {
                    pointers: pa,
                    inside: ia,
                },
                Form::Unknown {
                    pointers: pb,
                    inside: ib,
                },
            ) => {
                like &= (pa, ia) == (pb, ib);
                other = !like || old.name != new.name;
                Way::Unknown
            }
            _ => {
                other = true;
                Way::Other
            }
        };
        let pair = &mut self.pairs[at as usize];
        pair.way = way;
        pair.like = like && !other;
        pair.anew = other;
        pair.renamed = renamed;
    }

    /// 新しい版で、同じ名前の表が受け持つ型。
    pub(super) fn table_like(&self, name: u64) -> Option<Id> {
        let found = self.code.binary_search_by_key(&name, |(name, _)| *name);
        let (of, _) = self.now.code[self.code[found.ok()?].1].table?;
        Some(of)
    }

    /// 組ごとの答えを、互いの関わりをたどって決める。
    fn settle(&mut self, edges: &[(u32, u32, Edge)]) {
        let mut uses: Vec<Vec<(u32, Edge)>> = Vec::new();
        uses.resize_with(self.pairs.len(), Vec::new);
        for &(from, to, edge) in edges {
            uses[to as usize].push((from, edge));
        }
        let mut open: Vec<u32> = (0..self.pairs.len() as u32)
            .filter(|&at| !self.pairs[at as usize].like)
            .collect();
        while let Some(at) = open.pop() {
            // ここに来る組は、形が違う（`like` でない）か、別の値になった（`anew`）。
            let pair = &mut self.pairs[at as usize];
            if pair.renamed && !pair.like {
                pair.anew = true;
            }
            let anew = pair.anew;
            for &(from, edge) in &uses[at as usize] {
                let library = self.was.shape(self.pairs[from as usize].was).library;
                let user = &mut self.pairs[from as usize];
                // 欄は 1 つずつ始められる。入れ物は、中身が別の物になれば全体が別の物になる。
                let whole = anew && (library || !matches!(user.way, Way::Fields(_)));
                let changed = (edge == Edge::Inside && user.like) || (whole && !user.anew);
                user.like &= edge == Edge::Behind;
                user.anew |= whole;
                if changed {
                    open.push(from);
                }
            }
        }
        self.moves = self
            .roots
            .iter()
            .any(|both| self.was.roots[both.was].at != self.now.roots[both.now].at)
            || self.pairs.iter().any(|pair| !pair.like || pair.anew);
        for at in 0..self.pairs.len() {
            let pair = &self.pairs[at];
            let stirs = !pair.like
                || pair.anew
                || match &pair.way {
                    Way::Function | Way::Object => true,
                    Way::Reference(_) | Way::Address(_) => self.moves,
                    Way::Slice(_) => {
                        let owner = matches!(
                            self.was.shape(pair.was).form,
                            Form::Slice { owner: true, .. }
                        );
                        self.moves && !owner
                    }
                    _ => false,
                };
            if stirs && !self.pairs[at].stirs {
                self.pairs[at].stirs = true;
                open.push(at as u32);
            }
        }
        while let Some(at) = open.pop() {
            for &(from, _) in &uses[at as usize] {
                let user = &mut self.pairs[from as usize];
                if !user.stirs {
                    user.stirs = true;
                    open.push(from);
                }
            }
        }
    }

    /// 番地か形が変わる物がある。無ければ、前の版のコードもそのまま使える。
    pub fn changes(&self) -> bool {
        self.moves
    }

    /// `name` のコードの、新しい版での番地。
    pub(super) fn code_named(&self, name: u64) -> Option<u64> {
        let found = self.code.binary_search_by_key(&name, |(name, _)| *name);
        Some(self.now.code[self.code[found.ok()?].1].at)
    }

    /// 前の版の番地にあるコードの名前。同じ中身の関数は、1 つにまとめられていることがある。
    pub(super) fn names_at(&self, at: u64) -> impl Iterator<Item = u64> + '_ {
        let first = self.was.code.partition_point(|code| code.at < at);
        self.was.code[first..]
            .iter()
            .take_while(move |code| code.at == at)
            .map(|code| code.name)
    }

    /// 前の版で、`name` の表が受け持つ型。
    pub(super) fn table_was(&self, name: u64) -> Option<Id> {
        let found = self.was.code.iter().find(|code| code.name == name)?;
        Some(found.table?.0)
    }

    pub(super) fn at(&self, pair: u32) -> &Pair {
        &self.pairs[pair as usize]
    }

    /// 組み替えが要らないほど同じ。
    pub(super) fn quiet(&self, pair: u32) -> bool {
        !self.at(pair).stirs
    }

    pub(super) fn index_of(&self, was: Id, now: Id) -> Option<u32> {
        self.index.get(&(was, now)).copied()
    }

    /// 主ループの状態が、置き場も形も変えずに使える。
    pub fn state_like(&self) -> bool {
        self.state
            .is_none_or(|pair| self.at(pair).like && !self.at(pair).anew)
    }

    /// 前の場所のままでは持てない静的変数（新しい版の番号）。
    pub fn outgrown(&self) -> impl Iterator<Item = usize> + '_ {
        self.roots
            .iter()
            .filter(|both| !self.at(both.pair).like || self.at(both.pair).anew)
            .map(|both| both.now)
    }

    /// 型がどこから来たか。人に見せる道。
    pub(super) fn way_to(&self, pair: u32) -> String {
        let mut names: Vec<&str> = Vec::new();
        let mut at = pair;
        while let Some((from, label)) = self.at(at).from {
            if label != Word::MAX && !self.was.word(label).starts_with("__") {
                names.push(self.was.word(label));
            }
            at = from;
        }
        let root = self.roots.iter().find(|both| both.pair == at);
        names.push(match root {
            Some(both) => self.was.word(self.was.roots[both.was].say),
            None => "主ループ",
        });
        names.reverse();
        // 長い道は、始まりと終わりで分かる。
        if names.len() > 6 {
            names.splice(2..names.len() - 3, ["…"]);
        }
        names.join(" > ")
    }

    /// はじめの値が決まる型か。
    fn startable(&mut self, id: Id) -> bool {
        if let Some(known) = self.starts[id as usize] {
            return known;
        }
        let now = self.now;
        let shape = now.shape(id);
        let found = shape.start.is_some()
            || shape.natural
                && match &shape.form {
                    Form::Fields(fields) => fields
                        .iter()
                        .all(|field| field.start.is_some() || self.startable(field.of)),
                    Form::Row { of, .. } => self.startable(*of),
                    form => natural(now, form),
                };
        self.starts[id as usize] = Some(found);
        found
    }

    fn start_said(&self, shape: &Shape, given: Option<&[u8]>) -> String {
        if given.is_some() || shape.start.is_some() {
            return "決めた値".to_string();
        }
        match &shape.form {
            Form::Whole { .. } => "0",
            Form::Plain if shape.size == 1 => "false",
            Form::Plain => "0",
            Form::Variants { .. } => "None",
            Form::Address { .. } => "指す先なし",
            Form::Fields(_) | Form::Row { .. } => "どれも 0 か空",
            _ => "空",
        }
        .to_string()
    }

    /// 使われる組。別の値になった物の中は、もう誰も読まない。
    fn used(&self) -> Vec<Used> {
        let mut used = vec![Used::default(); self.pairs.len()];
        let mut written: Vec<u32> = self.roots.iter().map(|both| both.pair).collect();
        let mut open: Vec<u32> = self.state.into_iter().collect();
        loop {
            let (at, first) = match (written.pop(), open.pop()) {
                (Some(at), rest) => {
                    open.extend(rest);
                    (at, core::mem::replace(&mut used[at as usize].written, true))
                }
                (None, Some(at)) => (at, core::mem::replace(&mut used[at as usize].made, true)),
                (None, None) => return used,
            };
            if first || self.at(at).anew {
                continue;
            }
            // 静的変数の欄と並びは、書いてあるはじめの値の上に作る。
            let from_written = used[at as usize].written && !used[at as usize].made;
            match &self.at(at).way {
                Way::Fields(parts) => {
                    let next = if from_written {
                        &mut written
                    } else {
                        &mut open
                    };
                    next.extend(parts.iter().filter_map(|part| Some(part.from?.1)));
                }
                Way::Row(of) => {
                    let next = if from_written {
                        &mut written
                    } else {
                        &mut open
                    };
                    next.push(*of);
                }
                Way::Variants(chosen) => {
                    open.extend(chosen.iter().flatten().filter_map(|one| one.inside));
                }
                Way::Tree(key, value) => open.extend([*key, *value]),
                Way::Owner(of)
                | Way::Reference(of)
                | Way::Address(Some(of))
                | Way::Slice(of)
                | Way::List(of)
                | Way::Ring(of)
                | Way::Shelf(of)
                | Way::Once(of)
                | Way::Maybe(of) => open.push(*of),
                Way::Object => {
                    if let Form::Object { subject, .. } = self.was.shape(self.at(at).was).form {
                        for code in &self.was.code {
                            if let Some((a, of)) = code.table
                                && of == subject
                                && let Some(b) = self.table_like(code.name)
                            {
                                open.extend(self.index_of(a, b));
                            }
                        }
                    }
                }
                Way::Address(None) | Way::Plain | Way::Whole | Way::Names(_) => {}
                Way::Function | Way::Unknown | Way::Other => {}
            }
        }
    }

    /// 組み替えると決まった順が崩れる鍵。`BTreeMap` は順で探す。
    fn ordered(&self, pair: u32) -> bool {
        let pair = self.at(pair);
        match &pair.way {
            Way::Plain | Way::Whole => true,
            // 同じ順に並び、なくなった欄が無い。
            Way::Fields(parts) => {
                let from: Vec<_> = parts.iter().filter_map(|part| part.from).collect();
                let Form::Fields(old) = &self.was.shape(pair.was).form else {
                    return false;
                };
                from.len() == old.len()
                    && from.is_sorted_by_key(|(at, _)| *at)
                    && from.iter().all(|(_, sub)| self.ordered(*sub))
            }
            Way::Variants(chosen) => {
                chosen.iter().all(Option::is_some)
                    && chosen
                        .iter()
                        .flatten()
                        .map(|one| one.to)
                        .is_sorted_by(|a, b| a < b)
                    && chosen
                        .iter()
                        .flatten()
                        .filter_map(|one| one.inside)
                        .all(|sub| self.ordered(sub))
            }
            Way::Names(turns) => {
                let Form::Names(old) = &self.was.shape(pair.was).form else {
                    return false;
                };
                let mut turns: Vec<_> = old.iter().map(|(value, _)| *value).zip(turns).collect();
                turns.sort_unstable();
                turns.iter().all(|(_, to)| to.is_some())
                    && turns.is_sorted_by(|(_, a), (_, b)| a < b)
            }
            Way::Row(of) | Way::Owner(of) | Way::Reference(of) | Way::Slice(of) => {
                self.ordered(*of)
            }
            Way::List(of) | Way::Ring(of) | Way::Shelf(of) => self.ordered(*of),
            _ => pair.like,
        }
    }

    /// 組み替えられない理由。空なら組み替えられる。
    pub fn troubles(&mut self) -> Vec<String> {
        let used = self.used();
        let mut found = Vec::new();
        let (was, now) = (self.was, self.now);
        for at in 0..self.pairs.len() as u32 {
            let pair = self.at(at);
            if !used[at as usize].any() || pair.anew {
                continue;
            }
            let (a, b) = (pair.was, pair.now);
            let (old, new) = (was.shape(a), now.shape(b));
            let name = was.say(a);
            if old.shared && !pair.like {
                found.push(format!(
                    "{name}: カーネルや装置も使う形なので、動かしたままでは替えられません（{}）",
                    self.way_to(at)
                ));
                continue;
            }
            match &pair.way {
                Way::Fields(parts) if used[at as usize].made => {
                    let Form::Fields(fields) = &new.form else {
                        continue;
                    };
                    let open: Vec<&Field> = parts
                        .iter()
                        .filter(|part| part.from.is_none_or(|(_, sub)| self.at(sub).anew))
                        .map(|part| &fields[part.now])
                        .collect();
                    for field in open {
                        if field.start.is_some() || self.startable(field.of) {
                            continue;
                        }
                        let (whole, field, of) =
                            (now.say(b), now.word(field.name), now.say(field.of));
                        found.push(format!(
                            "{whole} の欄 {field}（{of}）が何から始まるか分かりません。\
                             live_start!({whole}.{field}: {of} = はじめの値); と書いてください"
                        ));
                    }
                }
                Way::Address(Some(of)) if self.at(*of).stirs && self.leads(*of) => {
                    found.push(format!(
                        "{name}: 番地だけを覚えている先の形が変わりました（{}）",
                        self.way_to(at)
                    ));
                }
                Way::Maybe(of) if self.at(*of).stirs => found.push(format!(
                    "{name}: 値があるかどうか分からない所の形が変わりました（{}）",
                    self.way_to(at)
                )),
                Way::Unknown
                    if self.moves && matches!(old.form, Form::Unknown { pointers: true, .. }) =>
                {
                    found.push(format!(
                        "{name}: 中の番地を付け替えられません（{}）",
                        self.way_to(at)
                    ));
                }
                Way::Tree(key, _) if !self.ordered(*key) => found.push(format!(
                    "{name}: 鍵の並び順が変わりました（{}）",
                    self.way_to(at)
                )),
                _ => {}
            }
        }
        found.sort();
        found.dedup();
        found
    }

    /// 番地だけを頼りにした先に、組み替える物がある。
    fn leads(&self, pair: u32) -> bool {
        let mut seen = vec![false; self.pairs.len()];
        let mut open = vec![pair];
        while let Some(at) = open.pop() {
            if core::mem::replace(&mut seen[at as usize], true) {
                continue;
            }
            let pair = self.at(at);
            if !pair.like || pair.anew {
                return true;
            }
            match &pair.way {
                Way::Fields(parts) => {
                    open.extend(parts.iter().filter_map(|part| Some(part.from?.1)));
                }
                Way::Variants(chosen) => {
                    open.extend(chosen.iter().flatten().filter_map(|one| one.inside));
                }
                Way::Tree(key, value) => open.extend([*key, *value]),
                Way::Row(of)
                | Way::Owner(of)
                | Way::Reference(of)
                | Way::Slice(of)
                | Way::List(of)
                | Way::Ring(of)
                | Way::Shelf(of)
                | Way::Once(of)
                | Way::Maybe(of) => open.push(*of),
                // 番地の先の番地は、それ自身の組で見る。
                _ => {}
            }
        }
        false
    }

    /// 値を組み替える、このプログラムの型。
    pub fn reshaped(&self) -> Vec<String> {
        let used = self.used();
        let mut found: Vec<String> = (0..self.pairs.len())
            .filter(|&at| {
                let pair = &self.pairs[at];
                let old = self.was.shape(pair.was);
                used[at].any()
                    && !pair.like
                    && !old.library
                    && matches!(pair.way, Way::Fields(_) | Way::Variants(_) | Way::Names(_))
            })
            .map(|at| self.now.say(self.pairs[at].now).to_string())
            .collect();
        found.sort();
        found.dedup();
        found
    }

    /// 値が変わる所。
    pub fn news(&self) -> Vec<News> {
        let used = self.used();
        let mut found = Vec::new();
        let (was, now) = (self.was, self.now);
        for both in &self.roots {
            if self.at(both.pair).anew {
                found.push(News::Restarted {
                    root: was.word(was.roots[both.was].say).into(),
                });
            }
        }
        for at in 0..self.pairs.len() as u32 {
            let pair = self.at(at);
            let Way::Fields(parts) = &pair.way else {
                continue;
            };
            let (Form::Fields(old), Form::Fields(new)) =
                (&was.shape(pair.was).form, &now.shape(pair.now).form)
            else {
                continue;
            };
            let used = used[at as usize];
            if !used.any() || pair.anew || was.shape(pair.was).library {
                continue;
            }
            let whole = now.say(pair.now);
            for part in parts {
                let field = &new[part.now];
                let start = || match used.made {
                    true => self.start_said(now.shape(field.of), field.start.as_deref()),
                    false => "ソースに書いた値".to_string(),
                };
                let (whole, name) = (whole.to_string(), now.word(field.name).to_string());
                match part.from {
                    None => found.push(News::Added {
                        whole,
                        field: name,
                        start: start(),
                    }),
                    Some((_, sub)) if self.at(sub).anew => found.push(News::Replaced {
                        whole,
                        field: name,
                        start: start(),
                    }),
                    Some(_) => {}
                }
            }
            for (at, field) in old.iter().enumerate() {
                if !parts
                    .iter()
                    .any(|part| part.from.is_some_and(|(from, _)| from == at))
                {
                    found.push(News::Dropped {
                        whole: whole.to_string(),
                        field: was.word(field.name).to_string(),
                    });
                }
            }
        }
        found.sort();
        found.dedup();
        found
    }
}

/// 0 のバイトか空の入れ物が、値として正しい形。
fn natural(now: &Shapes, form: &Form) -> bool {
    match form {
        Form::Plain | Form::Whole { .. } | Form::Address { .. } => true,
        Form::Slice { .. } | Form::List { .. } | Form::Ring { .. } | Form::Tree(_) => true,
        Form::Shelf { .. } | Form::Once { .. } | Form::Maybe { .. } => true,
        Form::Variants { of, .. } => none(now, of).is_some(),
        _ => false,
    }
}

/// 中身の無い `None`。
pub(super) fn none(now: &Shapes, of: &[super::Variant]) -> Option<usize> {
    of.iter().position(|one| {
        now.word(one.name) == "None"
            && one.of.is_none_or(|inside| {
                matches!(&now.shape(inside).form, Form::Fields(fields) if fields.is_empty())
            })
    })
}
