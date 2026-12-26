//! 動いているプログラムが持つデータの形の表と、別の版の形への組み替え。
//!
//! 新しいコードが同じデータを別の形で持つとき（欄が増えた、選択肢が増えたなど）、動いている値を
//! その形に組み替えてから続ける。形は版ごとに、Mac の道具がデバッグ情報から表にして、コードと
//! 一緒に送る（[`Shapes`]）。何がどう変わるかは表どうしで決まり（[`Plan`]）、組み替えそのものは
//! メモリーの上で行う（[`carry`]）。
//!
//! 欄と選択肢は名前で対応させる。新しい欄は、数なら 0、入れ物なら空、`Option` なら `None` から
//! 始まる。それで決まらない欄は [`LiveStart`] で決めてもらい、推測しない。組み替えられない物が
//! あれば、動いている値に触れる前に断る。

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

mod carry;
mod plan;
mod start;
#[cfg(test)]
mod tests;

pub use carry::{Carried, Failure, Memory, Order, carry};
pub use plan::{News, Plan};
pub use start::LiveStart;

/// 型の番号。[`Shapes::shapes`] の並び順。
pub type Id = u32;
/// 名前の番号。[`Shapes::words`] の並び順。
pub type Word = u32;

/// 1 つの版が知っている形のすべて。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shapes {
    pub words: Vec<String>,
    pub shapes: Vec<Shape>,
    pub roots: Vec<Root>,
    /// 静的変数ではなく、主ループが持つ状態の型。
    pub state: Option<Id>,
    /// 番地の順。
    pub code: Vec<Code>,
}

/// 静的変数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    /// どの版でも同じになる名前の指紋。
    pub name: u64,
    pub say: Word,
    pub at: u64,
    pub of: Id,
    /// 書いてあるはじめの値のうち、0 でない所（位置とバイト）。
    pub image: Vec<(u32, Box<[u8]>)>,
}

/// データが指すことのあるコード: 関数か、`dyn` の表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Code {
    pub at: u64,
    pub name: u64,
    /// 表なら、その型と、トレイトの指紋。
    pub table: Option<(Id, u64)>,
}

/// 型。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Shape {
    /// 型の引数を除いた名前の指紋。
    pub name: u64,
    pub say: Word,
    pub size: u64,
    pub align: u32,
    /// 言語やライブラリーの型。中身が別の型に替わったら、全体も別の値になる。
    pub library: bool,
    /// カーネルや装置も読み書きする。動かせない。
    pub shared: bool,
    /// 0 のバイトや空の入れ物が、この型の値として正しい。
    pub natural: bool,
    pub form: Form,
    /// 決めてあるはじめの値。
    pub start: Option<Box<[u8]>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Slot {
    pub at: u32,
    pub width: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Field {
    pub name: Word,
    pub at: u32,
    pub of: Id,
    pub start: Option<Box<[u8]>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Variant {
    pub name: Word,
    /// 無ければ、ほかのどれでもないときがこれ。
    pub value: Option<u64>,
    /// 中身。欄の位置は、選択肢を持つ型の先頭から数える。
    pub of: Option<Id>,
}

/// 固定の長さの入れ物で、どこまでが生きた値か。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Live {
    Length(Slot),
    /// 輪。`full` が無ければ、1 つ空けて使う。
    Ends {
        front: u32,
        back: u32,
        full: Option<u32>,
    },
}

/// `BTreeMap`。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Tree {
    pub key: Id,
    pub value: Id,
    /// 根の節の番地（0 なら空）、高さ、数。
    pub node: u32,
    pub height: u32,
    pub length: u32,
    /// 節の大きさと揃え方。
    pub leaf: (u32, u32),
    pub inner: (u32, u32),
    /// 節の中の位置。
    pub parent: u32,
    pub parent_index: u32,
    pub count: u32,
    pub keys: u32,
    pub values: u32,
    pub edges: u32,
}

impl Tree {
    /// 節の作りが同じ。
    pub(crate) fn same_nodes(&self, other: &Self) -> bool {
        let all = |tree: &Self| {
            let places = [tree.parent, tree.parent_index, tree.count];
            let items = [tree.keys, tree.values, tree.edges];
            (tree.leaf, tree.inner, places, items)
        };
        all(self) == all(other)
    }
}

/// 値の持ち方。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Form {
    /// そのまま写せる。
    Plain,
    /// 整数。幅が変わっても値を移せる。
    Whole {
        signed: bool,
    },
    /// ソースに書いた順。
    Fields(Vec<Field>),
    Variants {
        tag: Option<Slot>,
        of: Vec<Variant>,
    },
    /// 中身の無い選択肢。
    Names(Vec<(u64, Word)>),
    Row {
        of: Id,
        count: u64,
    },
    /// `Box`、`Arc`、`Rc`。
    Owner {
        of: Id,
    },
    /// `&T`、`&mut T`。
    Reference {
        of: Id,
    },
    /// 生のポインター。
    Address {
        of: Option<Id>,
    },
    /// 番地と数。
    Slice {
        of: Id,
        owner: bool,
        at: u32,
        length: u32,
    },
    /// `Vec`。
    List {
        of: Id,
        at: u32,
        capacity: u32,
        length: u32,
    },
    /// `VecDeque`。
    Ring {
        of: Id,
        at: u32,
        capacity: u32,
        first: u32,
        length: u32,
    },
    Tree(Box<Tree>),
    /// 値の中に決まった数の場所を持つ。
    Shelf {
        of: Id,
        at: u32,
        count: u64,
        live: Live,
    },
    /// 一度だけ決まる値（`spin::Once`）。印が [`ONCE_DONE`] のときだけ値がある。
    Once {
        of: Id,
        status: u32,
        value: u32,
    },
    /// 値があるかどうかを、型が知らない（`MaybeUninit`）。
    Maybe {
        of: Id,
    },
    Function,
    /// `dyn` の番地と表。
    Object {
        owner: bool,
        at: u32,
        table: u32,
        /// トレイトの指紋と、メソッドの並びの指紋。
        subject: u64,
        methods: u64,
    },
    /// 分からない。`inside` は、同じ形かどうかを見るための指紋。
    Unknown {
        pointers: bool,
        inside: u64,
    },
}

pub const ONCE_DONE: u8 = 2;
/// `BTreeMap` の節が持つ鍵の数。
pub(crate) const TREE_KEYS: u16 = 11;

const MAGIC: &[u8; 8] = b"KGRDATA1";
/// 読む側が受け入れる大きさ。
pub const MAX_BYTES: usize = 8 << 20;

impl Shapes {
    pub fn word(&self, word: Word) -> &str {
        &self.words[word as usize]
    }

    pub fn shape(&self, id: Id) -> &Shape {
        &self.shapes[id as usize]
    }

    pub fn say(&self, id: Id) -> &str {
        self.word(self.shape(id).say)
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Out(MAGIC.to_vec());
        out.number(self.words.len() as u64);
        for word in &self.words {
            out.bytes(word.as_bytes());
        }
        out.number(self.shapes.len() as u64);
        for shape in &self.shapes {
            out.print(shape.name);
            out.number(shape.say.into());
            out.number(shape.size);
            out.number(shape.align.into());
            out.number(
                u64::from(shape.library)
                    | u64::from(shape.shared) << 1
                    | u64::from(shape.natural) << 2,
            );
            out.start(shape.start.as_deref());
            out.form(&shape.form);
        }
        out.number(self.roots.len() as u64);
        for root in &self.roots {
            out.print(root.name);
            out.number(root.say.into());
            out.number(root.at);
            out.number(root.of.into());
            out.number(root.image.len() as u64);
            for (at, bytes) in &root.image {
                out.number((*at).into());
                out.bytes(bytes);
            }
        }
        out.maybe(self.state);
        out.number(self.code.len() as u64);
        for code in &self.code {
            out.number(code.at);
            out.print(code.name);
            out.maybe(code.table.map(|(of, _)| of));
            if let Some((_, subject)) = code.table {
                out.print(subject);
            }
        }
        out.0
    }

    /// `None` は、途中で切れているか、番号や大きさが合わない。
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_BYTES {
            return None;
        }
        let mut from = In(bytes.strip_prefix(MAGIC)?);
        let mut found = Self::default();
        for _ in 0..from.count()? {
            let word = core::str::from_utf8(from.bytes()?).ok()?;
            found.words.push(word.into());
        }
        for _ in 0..from.count()? {
            let (name, say) = (from.print()?, from.small()?);
            let (size, align) = (from.number()?, from.small()?);
            let flags = from.small()?;
            found.shapes.push(Shape {
                name,
                say,
                size,
                align,
                library: flags & 1 != 0,
                shared: flags & 2 != 0,
                natural: flags & 4 != 0,
                start: from.start()?,
                form: from.form()?,
            });
        }
        for _ in 0..from.count()? {
            let (name, say) = (from.print()?, from.small()?);
            let (at, of) = (from.number()?, from.small()?);
            let mut image = Vec::new();
            for _ in 0..from.count()? {
                image.push((from.small()?, from.bytes()?.into()));
            }
            found.roots.push(Root {
                name,
                say,
                at,
                of,
                image,
            });
        }
        found.state = from.maybe()?;
        for _ in 0..from.count()? {
            let (at, name) = (from.number()?, from.print()?);
            let table = match from.maybe()? {
                Some(of) => Some((of, from.print()?)),
                None => None,
            };
            found.code.push(Code { at, name, table });
        }
        (from.0.is_empty() && found.sound()).then_some(found)
    }

    /// 番号はどれも表の中を指し、位置はどれも型の中にある。
    fn sound(&self) -> bool {
        let id = |id: &Id| (*id as usize) < self.shapes.len();
        let word = |word: &Word| (*word as usize) < self.words.len();
        let shape = |shape: &Shape| {
            let inside = |at: u32, width: u64| {
                (at as u64)
                    .checked_add(width)
                    .is_some_and(|end| end <= shape.size)
            };
            let slot = |slot: &Slot| {
                matches!(slot.width, 1 | 2 | 4 | 8) && inside(slot.at, slot.width.into())
            };
            let sized = |of: &Id, at: u32| id(of) && inside(at, self.shape(*of).size);
            let start = |start: &Option<Box<[u8]>>, size: u64| {
                start
                    .as_ref()
                    .is_none_or(|start| start.len() as u64 == size)
            };
            word(&shape.say)
                && shape.size <= 1 << 40
                && shape.align.is_power_of_two()
                && start(&shape.start, shape.size)
                && match &shape.form {
                    Form::Plain | Form::Unknown { .. } => true,
                    Form::Whole { .. } => matches!(shape.size, 1 | 2 | 4 | 8),
                    Form::Fields(fields) => fields.iter().all(|field| {
                        word(&field.name)
                            && sized(&field.of, field.at)
                            && start(&field.start, self.shape(field.of).size)
                    }),
                    Form::Variants { tag, of } => {
                        tag.as_ref().is_none_or(slot)
                            && !of.is_empty()
                            && (tag.is_some() || of.len() == 1)
                            && of
                                .iter()
                                .all(|one| word(&one.name) && one.of.as_ref().is_none_or(id))
                    }
                    Form::Names(names) => {
                        matches!(shape.size, 0 | 1 | 2 | 4 | 8)
                            && names.iter().all(|(_, name)| word(name))
                    }
                    Form::Row { of, count } => {
                        id(of)
                            && self.shape(*of).size.checked_mul(*count) == Some(shape.size)
                            // 中身の無い値の並びを数え続けない。
                            && (shape.size != 0 || *count <= 1 << 20)
                    }
                    Form::Owner { of } | Form::Reference { of } => id(of) && shape.size == 8,
                    Form::Address { of } => of.as_ref().is_none_or(id) && shape.size == 8,
                    Form::Function => shape.size == 8,
                    Form::Slice { of, at, length, .. } => {
                        id(of) && inside(*at, 8) && inside(*length, 8)
                    }
                    Form::List {
                        of,
                        at,
                        capacity,
                        length,
                    } => id(of) && [at, capacity, length].iter().all(|at| inside(**at, 8)),
                    Form::Ring {
                        of,
                        at,
                        capacity,
                        first,
                        length,
                    } => {
                        id(of)
                            && [at, capacity, first, length]
                                .iter()
                                .all(|at| inside(**at, 8))
                    }
                    Form::Tree(tree) => {
                        self.tree_sound(tree) && {
                            [tree.node, tree.height, tree.length]
                                .iter()
                                .all(|at| inside(*at, 8))
                        }
                    }
                    Form::Shelf {
                        of,
                        at,
                        count,
                        live,
                    } => {
                        id(of)
                            && self
                                .shape(*of)
                                .size
                                .checked_mul(*count)
                                .is_some_and(|size| inside(*at, size))
                            && *count != 0
                            && match live {
                                Live::Length(length) => slot(length),
                                Live::Ends { front, back, full } => {
                                    inside(*front, 8)
                                        && inside(*back, 8)
                                        && full.is_none_or(|full| inside(full, 1))
                                }
                            }
                    }
                    Form::Once { of, status, value } => sized(of, *value) && inside(*status, 1),
                    Form::Maybe { of } => id(of) && self.shape(*of).size == shape.size,
                    Form::Object { at, table, .. } => inside(*at, 8) && inside(*table, 8),
                }
        };
        self.shapes.iter().all(shape)
            && self.roots.iter().all(|root| {
                let inside = |(at, bytes): &(u32, Box<[u8]>)| {
                    u64::from(*at) + bytes.len() as u64 <= self.shape(root.of).size
                };
                word(&root.say) && id(&root.of) && root.image.iter().all(inside)
            })
            && self.state.as_ref().is_none_or(id)
            && self.code.is_sorted_by_key(|code| code.at)
            && self
                .code
                .iter()
                .all(|code| code.table.as_ref().is_none_or(|(of, _)| id(of)))
    }

    fn tree_sound(&self, tree: &Tree) -> bool {
        let known = |id: Id| self.shapes.get(id as usize);
        let (Some(key), Some(value)) = (known(tree.key), known(tree.value)) else {
            return false;
        };
        let keys = u64::from(TREE_KEYS);
        let inside = |at: u32, size: u64, of: (u32, u32)| u64::from(at) + size <= of.0.into();
        [tree.leaf, tree.inner]
            .iter()
            .all(|node| node.1.is_power_of_two())
            && inside(tree.parent, 8, tree.leaf)
            && inside(tree.parent_index, 2, tree.leaf)
            && inside(tree.count, 2, tree.leaf)
            && key.size <= 1 << 30
            && value.size <= 1 << 30
            && inside(tree.keys, key.size * keys, tree.leaf)
            && inside(tree.values, value.size * keys, tree.leaf)
            && inside(tree.edges, 8 * (keys + 1), tree.inner)
            && tree.inner.0 >= tree.leaf.0
    }
}

struct Out(Vec<u8>);

impl Out {
    fn number(&mut self, mut value: u64) {
        loop {
            let low = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                return self.0.push(low);
            }
            self.0.push(low | 0x80);
        }
    }

    /// 指紋。
    fn print(&mut self, value: u64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.number(bytes.len() as u64);
        self.0.extend_from_slice(bytes);
    }

    fn maybe(&mut self, id: Option<Id>) {
        self.number(id.map_or(0, |id| u64::from(id) + 1));
    }

    fn start(&mut self, start: Option<&[u8]>) {
        self.number(start.map_or(0, |start| start.len() as u64 + 1));
        self.0.extend_from_slice(start.unwrap_or_default());
    }

    fn slot(&mut self, slot: Slot) {
        self.number(slot.at.into());
        self.number(slot.width.into());
    }

    fn all(&mut self, kind: u64, numbers: &[u32]) {
        self.number(kind);
        for &number in numbers {
            self.number(number.into());
        }
    }

    fn form(&mut self, form: &Form) {
        match form {
            Form::Plain => self.number(0),
            Form::Whole { signed } => self.all(1, &[u32::from(*signed)]),
            Form::Fields(fields) => {
                self.all(2, &[fields.len() as u32]);
                for field in fields {
                    self.number(field.name.into());
                    self.number(field.at.into());
                    self.number(field.of.into());
                    self.start(field.start.as_deref());
                }
            }
            Form::Variants { tag, of } => {
                self.number(3);
                self.slot(tag.unwrap_or(Slot { at: 0, width: 0 }));
                self.number(of.len() as u64);
                for one in of {
                    self.number(one.name.into());
                    self.number(one.value.is_some().into());
                    self.number(one.value.unwrap_or(0));
                    self.maybe(one.of);
                }
            }
            Form::Names(names) => {
                self.all(4, &[names.len() as u32]);
                for (value, name) in names {
                    self.number(*value);
                    self.number((*name).into());
                }
            }
            Form::Row { of, count } => {
                self.all(5, &[*of]);
                self.number(*count);
            }
            Form::Owner { of } => self.all(6, &[*of]),
            Form::Reference { of } => self.all(7, &[*of]),
            Form::Address { of } => {
                self.number(8);
                self.maybe(*of);
            }
            Form::Slice {
                of,
                owner,
                at,
                length,
            } => self.all(9, &[*of, (*owner).into(), *at, *length]),
            Form::List {
                of,
                at,
                capacity,
                length,
            } => self.all(10, &[*of, *at, *capacity, *length]),
            Form::Ring {
                of,
                at,
                capacity,
                first,
                length,
            } => self.all(11, &[*of, *at, *capacity, *first, *length]),
            Form::Tree(tree) => self.all(
                12,
                &[
                    tree.key,
                    tree.value,
                    tree.node,
                    tree.height,
                    tree.length,
                    tree.leaf.0,
                    tree.leaf.1,
                    tree.inner.0,
                    tree.inner.1,
                    tree.parent,
                    tree.parent_index,
                    tree.count,
                    tree.keys,
                    tree.values,
                    tree.edges,
                ],
            ),
            Form::Shelf {
                of,
                at,
                count,
                live,
            } => {
                self.all(13, &[*of, *at]);
                self.number(*count);
                match live {
                    Live::Length(slot) => {
                        self.number(0);
                        self.slot(*slot);
                    }
                    Live::Ends { front, back, full } => {
                        self.all(1, &[*front, *back]);
                        self.maybe(*full);
                    }
                }
            }
            Form::Once { of, status, value } => self.all(14, &[*of, *status, *value]),
            Form::Maybe { of } => self.all(15, &[*of]),
            Form::Function => self.number(16),
            Form::Object {
                owner,
                at,
                table,
                subject,
                methods,
            } => {
                self.all(17, &[(*owner).into(), *at, *table]);
                self.print(*subject);
                self.print(*methods);
            }
            Form::Unknown { pointers, inside } => {
                self.all(18, &[(*pointers).into()]);
                self.print(*inside);
            }
        }
    }
}

struct In<'a>(&'a [u8]);

impl<'a> In<'a> {
    fn number(&mut self) -> Option<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let (&byte, rest) = self.0.split_first()?;
            self.0 = rest;
            value |= u64::from(byte & 0x7f).checked_shl(shift)?;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }

    fn small(&mut self) -> Option<u32> {
        u32::try_from(self.number()?).ok()
    }

    /// 続く物の数。どれも 1 バイトは使う。
    fn count(&mut self) -> Option<usize> {
        usize::try_from(self.number()?)
            .ok()
            .filter(|count| *count <= self.0.len())
    }

    fn print(&mut self) -> Option<u64> {
        let (value, rest) = self.0.split_first_chunk::<8>()?;
        self.0 = rest;
        Some(u64::from_le_bytes(*value))
    }

    fn take(&mut self, length: usize) -> Option<&'a [u8]> {
        let (bytes, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        Some(bytes)
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let length = self.count()?;
        self.take(length)
    }

    fn maybe(&mut self) -> Option<Option<Id>> {
        Some(self.small()?.checked_sub(1))
    }

    fn start(&mut self) -> Option<Option<Box<[u8]>>> {
        Some(match self.number()? {
            0 => None,
            length => Some(self.take(usize::try_from(length - 1).ok()?)?.into()),
        })
    }

    fn slot(&mut self) -> Option<Slot> {
        Some(Slot {
            at: self.small()?,
            width: u8::try_from(self.number()?).ok()?,
        })
    }

    fn all<const N: usize>(&mut self) -> Option<[u32; N]> {
        let mut found = [0; N];
        for one in &mut found {
            *one = self.small()?;
        }
        Some(found)
    }

    fn form(&mut self) -> Option<Form> {
        Some(match self.number()? {
            0 => Form::Plain,
            1 => Form::Whole {
                signed: self.small()? != 0,
            },
            2 => {
                let mut fields = Vec::new();
                for _ in 0..self.count()? {
                    let [name, at, of] = self.all()?;
                    let start = self.start()?;
                    fields.push(Field {
                        name,
                        at,
                        of,
                        start,
                    });
                }
                Form::Fields(fields)
            }
            3 => {
                let tag = Some(self.slot()?).filter(|slot| slot.width != 0);
                let mut of = Vec::new();
                for _ in 0..self.count()? {
                    let name = self.small()?;
                    let told = self.small()? != 0;
                    let value = Some(self.number()?).filter(|_| told);
                    of.push(Variant {
                        name,
                        value,
                        of: self.maybe()?,
                    });
                }
                Form::Variants { tag, of }
            }
            4 => {
                let mut names = Vec::new();
                for _ in 0..self.count()? {
                    names.push((self.number()?, self.small()?));
                }
                Form::Names(names)
            }
            5 => Form::Row {
                of: self.small()?,
                count: self.number()?,
            },
            6 => Form::Owner { of: self.small()? },
            7 => Form::Reference { of: self.small()? },
            8 => Form::Address { of: self.maybe()? },
            9 => {
                let [of, owner, at, length] = self.all()?;
                Form::Slice {
                    of,
                    owner: owner != 0,
                    at,
                    length,
                }
            }
            10 => {
                let [of, at, capacity, length] = self.all()?;
                Form::List {
                    of,
                    at,
                    capacity,
                    length,
                }
            }
            11 => {
                let [of, at, capacity, first, length] = self.all()?;
                Form::Ring {
                    of,
                    at,
                    capacity,
                    first,
                    length,
                }
            }
            12 => {
                let [key, value, node, height, length] = self.all()?;
                let [leaf, leaf_align, inner, inner_align] = self.all()?;
                let [parent, parent_index, count, keys, values, edges] = self.all()?;
                Form::Tree(Box::new(Tree {
                    key,
                    value,
                    node,
                    height,
                    length,
                    leaf: (leaf, leaf_align),
                    inner: (inner, inner_align),
                    parent,
                    parent_index,
                    count,
                    keys,
                    values,
                    edges,
                }))
            }
            13 => {
                let [of, at] = self.all()?;
                let count = self.number()?;
                let live = match self.number()? {
                    0 => Live::Length(self.slot()?),
                    1 => {
                        let [front, back] = self.all()?;
                        Live::Ends {
                            front,
                            back,
                            full: self.maybe()?,
                        }
                    }
                    _ => return None,
                };
                Form::Shelf {
                    of,
                    at,
                    count,
                    live,
                }
            }
            14 => {
                let [of, status, value] = self.all()?;
                Form::Once { of, status, value }
            }
            15 => Form::Maybe { of: self.small()? },
            16 => Form::Function,
            17 => {
                let [owner, at, table] = self.all()?;
                Form::Object {
                    owner: owner != 0,
                    at,
                    table,
                    subject: self.print()?,
                    methods: self.print()?,
                }
            }
            18 => Form::Unknown {
                pointers: self.small()? != 0,
                inside: self.print()?,
            },
            _ => return None,
        })
    }
}
