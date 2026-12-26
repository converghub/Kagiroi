//! Patterns: regular expressions as `grep` and `sed` read them, and the
//! shell's `*.txt` for `find`.
//!
//! An expression is run over a text once, all its ways side by side, so none
//! takes longer than its length times the text's.

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `\(`, `\|`, `\+`: grep and sed without `-E`.
    Basic,
    Extended,
    /// The words as they stand.
    Fixed,
}

enum Node {
    Empty,
    One(Op),
    Row(Vec<Node>),
    Any(Vec<Node>),
    Times(Box<Node>, usize, Option<usize>),
    Group(Box<Node>, usize),
}

#[derive(Clone)]
enum Op {
    Char(char),
    Dot,
    Set(Vec<(char, char)>, bool),
    /// Go on here and there; here first.
    Split(usize, usize),
    Jump(usize),
    Save(usize),
    Start,
    End,
    /// Between a word and what is none, or not.
    Edge(bool),
    WordStart,
    WordEnd,
    Done,
}

pub struct Pattern {
    ops: Vec<Op>,
    fold: bool,
    slots: usize,
}

/// Where the whole and each group in `()` was found: byte positions.
pub type Found = Vec<Option<(usize, usize)>>;

const OPS_MAX: usize = 20_000;

struct Reader<'a> {
    text: Vec<char>,
    at: usize,
    kind: Kind,
    groups: usize,
    whole: &'a str,
}

type Read<T> = Result<T, String>;

impl Reader<'_> {
    fn wrong(&self, what: &str) -> String {
        format!("{}: {what}", self.whole)
    }

    fn peek(&self) -> Option<char> {
        self.text.get(self.at).copied()
    }

    /// Whether `ch` stands here with the meaning it has in this kind; it is
    /// passed over then.
    fn sign(&mut self, ch: char) -> bool {
        let here = match self.kind {
            Kind::Extended => self.peek() == Some(ch),
            _ => self.peek() == Some('\\') && self.text.get(self.at + 1) == Some(&ch),
        };
        if here {
            self.at += if self.kind == Kind::Extended { 1 } else { 2 };
        }
        here
    }

    fn any(&mut self, depth: usize) -> Read<Node> {
        if depth > 200 {
            return Err(self.wrong("かっこが深すぎます"));
        }
        let mut ways = vec![self.row(depth)?];
        while self.sign('|') {
            ways.push(self.row(depth)?);
        }
        Ok(if ways.len() == 1 {
            ways.remove(0)
        } else {
            Node::Any(ways)
        })
    }

    fn row(&mut self, depth: usize) -> Read<Node> {
        let mut row = Vec::new();
        while self.at < self.text.len() {
            let from = self.at;
            if self.sign('|') || self.sign(')') {
                self.at = from;
                break;
            }
            let one = self.one(depth, row.is_empty())?;
            row.push(self.times(one)?);
        }
        Ok(match row.len() {
            0 => Node::Empty,
            1 => row.remove(0),
            _ => Node::Row(row),
        })
    }

    fn times(&mut self, mut one: Node) -> Read<Node> {
        loop {
            let (least, most) = if self.peek() == Some('*') {
                self.at += 1;
                (0, None)
            } else if self.sign('+') {
                (1, None)
            } else if self.sign('?') {
                (0, Some(1))
            } else if self.sign('{') {
                self.counts()?
            } else {
                return Ok(one);
            };
            one = Node::Times(Box::new(one), least, most);
        }
    }

    fn counts(&mut self) -> Read<(usize, Option<usize>)> {
        let from = self.at;
        while self
            .peek()
            .is_some_and(|ch| ch.is_ascii_digit() || ch == ',')
        {
            self.at += 1;
        }
        let text: String = self.text[from..self.at].iter().collect();
        let number = |text: &str| text.parse::<usize>().ok().filter(|n| *n <= 1000);
        let read = match text.split_once(',') {
            None => number(&text).map(|n| (n, Some(n))),
            Some((least, "")) => number(least).map(|n| (n, None)),
            Some((least, most)) => number(if least.is_empty() { "0" } else { least })
                .zip(number(most))
                .map(|(least, most)| (least, Some(most))),
        };
        match read {
            Some((least, most)) if self.sign('}') && most.is_none_or(|most| least <= most) => {
                Ok((least, most))
            }
            _ => Err(self.wrong("{ } の中は、1000 までの回数です")),
        }
    }

    fn one(&mut self, depth: usize, first: bool) -> Read<Node> {
        if self.sign('(') {
            self.groups += 1;
            let number = self.groups;
            let inside = self.any(depth + 1)?;
            if !self.sign(')') {
                return Err(self.wrong("かっこが閉じていません"));
            }
            return Ok(Node::Group(Box::new(inside), number));
        }
        let ch = self.text[self.at];
        self.at += 1;
        let basic = self.kind == Kind::Basic;
        Ok(Node::One(match ch {
            '.' => Op::Dot,
            '[' => self.set()?,
            '^' if !basic || first => Op::Start,
            '$' if !basic
                || self.at == self.text.len()
                || self.text[self.at..].starts_with(&['\\', ')'])
                || self.text[self.at..].starts_with(&['\\', '|']) =>
            {
                Op::End
            }
            '*' if first => Op::Char('*'),
            '*' | '+' | '?' | '{' if !basic => return Err(self.wrong("くり返す物がありません")),
            '\\' => {
                let Some(ch) = self.peek() else {
                    return Err(self.wrong("\\ で終わっています"));
                };
                self.at += 1;
                match ch {
                    'n' => Op::Char('\n'),
                    't' => Op::Char('\t'),
                    'b' => Op::Edge(true),
                    'B' => Op::Edge(false),
                    '<' => Op::WordStart,
                    '>' => Op::WordEnd,
                    'w' | 'W' => Op::Set(
                        vec![('a', 'z'), ('A', 'Z'), ('0', '9'), ('_', '_')],
                        ch == 'W',
                    ),
                    'd' | 'D' => Op::Set(vec![('0', '9')], ch == 'D'),
                    's' | 'S' => Op::Set(vec![(' ', ' '), ('\t', '\r')], ch == 'S'),
                    '1'..='9' => return Err(self.wrong("パターンの中の \\1 は使えません")),
                    ch => Op::Char(ch),
                }
            }
            ch => Op::Char(ch),
        }))
    }

    fn set(&mut self) -> Read<Op> {
        let not = self.peek() == Some('^');
        self.at += usize::from(not);
        let mut ranges = Vec::new();
        let from = self.at;
        loop {
            let Some(ch) = self.peek() else {
                return Err(self.wrong("[ が閉じていません"));
            };
            self.at += 1;
            if ch == ']' && self.at > from + 1 {
                return Ok(Op::Set(ranges, not));
            }
            if ch == '[' && self.peek() == Some(':') {
                let rest: String = self.text[self.at + 1..].iter().collect();
                let Some((name, _)) = rest.split_once(":]") else {
                    return Err(self.wrong("[: が閉じていません"));
                };
                self.at += name.chars().count() + 3;
                ranges.extend_from_slice(
                    class(name).ok_or_else(|| self.wrong("[: :] の名前が違います"))?,
                );
                continue;
            }
            let ends = (self.peek(), self.text.get(self.at + 1).copied());
            if let (Some('-'), Some(last)) = ends
                && last != ']'
            {
                self.at += 2;
                if last < ch {
                    return Err(self.wrong("[ ] の中の範囲が逆です"));
                }
                ranges.push((ch, last));
            } else {
                ranges.push((ch, ch));
            }
        }
    }
}

/// `[:alpha:]` and the others.
pub fn class(name: &str) -> Option<&'static [(char, char)]> {
    Some(match name {
        "alpha" => &[('a', 'z'), ('A', 'Z')],
        "digit" => &[('0', '9')],
        "alnum" => &[('a', 'z'), ('A', 'Z'), ('0', '9')],
        "lower" => &[('a', 'z')],
        "upper" => &[('A', 'Z')],
        "space" => &[(' ', ' '), ('\t', '\r')],
        "blank" => &[(' ', ' '), ('\t', '\t')],
        "punct" => &[('!', '/'), (':', '@'), ('[', '`'), ('{', '~')],
        "xdigit" => &[('0', '9'), ('a', 'f'), ('A', 'F')],
        "print" => &[(' ', '~'), ('\u{a0}', char::MAX)],
        "cntrl" => &[('\0', '\u{1f}'), ('\u{7f}', '\u{7f}')],
        _ => return None,
    })
}

fn write(node: &Node, ops: &mut Vec<Op>) -> bool {
    if ops.len() > OPS_MAX {
        return false;
    }
    match node {
        Node::Empty => true,
        Node::One(op) => {
            ops.push(op.clone());
            true
        }
        Node::Row(row) => row.iter().all(|node| write(node, ops)),
        Node::Group(node, number) => {
            ops.push(Op::Save(number * 2));
            let whole = write(node, ops);
            ops.push(Op::Save(number * 2 + 1));
            whole
        }
        Node::Any(ways) => {
            let mut ends = Vec::new();
            for (at, way) in ways.iter().enumerate() {
                let split = ops.len();
                let more = at + 1 < ways.len();
                if more {
                    ops.push(Op::Split(split + 1, 0));
                }
                if !write(way, ops) {
                    return false;
                }
                if more {
                    ends.push(ops.len());
                    ops.push(Op::Jump(0));
                    ops[split] = Op::Split(split + 1, ops.len());
                }
            }
            let end = ops.len();
            ends.into_iter().for_each(|at| ops[at] = Op::Jump(end));
            true
        }
        Node::Times(node, least, most) => {
            if !(0..*least).all(|_| write(node, ops)) {
                return false;
            }
            match most {
                None => {
                    let split = ops.len();
                    ops.push(Op::Split(split + 1, 0));
                    let whole = write(node, ops);
                    ops.push(Op::Jump(split));
                    ops[split] = Op::Split(split + 1, ops.len());
                    whole
                }
                Some(most) => {
                    let mut splits = Vec::new();
                    for _ in *least..*most {
                        splits.push(ops.len());
                        ops.push(Op::Split(ops.len() + 1, 0));
                        if !write(node, ops) {
                            return false;
                        }
                    }
                    let end = ops.len();
                    splits
                        .into_iter()
                        .for_each(|at| ops[at] = Op::Split(at + 1, end));
                    true
                }
            }
        }
    }
}

fn folded(ch: char) -> char {
    let mut lower = ch.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(one), None) => one,
        _ => ch,
    }
}

fn wordy(ch: Option<char>) -> bool {
    ch.is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
}

/// The ways an expression goes at one place of a text, the best first, each
/// with where its groups began and ended.
struct Ways {
    list: Vec<(usize, Vec<usize>)>,
    /// The place each step was last taken at.
    seen: Vec<usize>,
}

impl Pattern {
    pub fn new(text: &str, kind: Kind, fold: bool) -> Result<Self, String> {
        let mut ops = vec![Op::Save(0)];
        let mut groups = 0;
        if kind == Kind::Fixed {
            ops.extend(text.chars().map(Op::Char));
        } else {
            let mut reader = Reader {
                text: text.chars().collect(),
                at: 0,
                kind,
                groups: 0,
                whole: text,
            };
            let node = reader.any(0)?;
            if reader.at < reader.text.len() {
                return Err(reader.wrong("かっこが開いていません"));
            }
            groups = reader.groups;
            if !write(&node, &mut ops) || ops.len() > OPS_MAX {
                return Err(reader.wrong("大きすぎます"));
            }
        }
        ops.extend([Op::Save(1), Op::Done]);
        if fold {
            for op in &mut ops {
                if let Op::Char(ch) = op {
                    *ch = folded(*ch);
                }
            }
        }
        Ok(Self {
            ops,
            fold,
            slots: (groups + 1) * 2,
        })
    }

    fn add(&self, ways: &mut Ways, op: usize, mut saved: Vec<usize>, text: &str, at: usize) {
        let mut left = vec![];
        let mut next = Some(op);
        while let Some(op) = next.take().or_else(|| {
            let (op, before) = left.pop()?;
            saved = before;
            Some(op)
        }) {
            if ways.seen[op] == at + 1 {
                continue;
            }
            ways.seen[op] = at + 1;
            let before = || text[..at].chars().next_back();
            let after = || text[at..].chars().next();
            let holds = match self.ops[op] {
                Op::Jump(to) => {
                    next = Some(to);
                    continue;
                }
                Op::Split(first, second) => {
                    left.push((second, saved.clone()));
                    next = Some(first);
                    continue;
                }
                Op::Save(slot) => {
                    saved[slot] = at;
                    true
                }
                Op::Start => at == 0,
                Op::End => at == text.len(),
                Op::Edge(edge) => (wordy(before()) != wordy(after())) == edge,
                Op::WordStart => !wordy(before()) && wordy(after()),
                Op::WordEnd => wordy(before()) && !wordy(after()),
                _ => {
                    ways.list.push((op, saved.clone()));
                    continue;
                }
            };
            if holds {
                next = Some(op + 1);
            }
        }
    }

    /// The first place in `text` from `from` on, and of those there the
    /// longest a person would take.
    pub fn find(&self, text: &str, from: usize) -> Option<Found> {
        const NONE: usize = usize::MAX;
        let empty = || Ways {
            list: Vec::new(),
            seen: vec![0; self.ops.len()],
        };
        let (mut now, mut next, mut best) = (empty(), empty(), None);
        let mut at = from;
        loop {
            if best.is_none() {
                self.add(&mut now, 0, vec![NONE; self.slots], text, at);
            }
            let ch = text[at..].chars().next();
            let after = at + ch.map_or(1, char::len_utf8);
            for (op, saved) in now.list.drain(..) {
                let goes = match (&self.ops[op], ch) {
                    (Op::Done, _) => {
                        best = Some(saved);
                        // The ways behind it are worse ones.
                        break;
                    }
                    (_, None) => false,
                    (Op::Char(wanted), Some(ch)) => {
                        *wanted == if self.fold { folded(ch) } else { ch }
                    }
                    (Op::Dot, Some(ch)) => ch != '\n',
                    (Op::Set(ranges, not), Some(ch)) => {
                        let lies =
                            |ch: char| ranges.iter().any(|(from, to)| (*from..=*to).contains(&ch));
                        (lies(ch) || self.fold && (lies(folded(ch)) || ch.to_uppercase().any(lies)))
                            != *not
                    }
                    _ => false,
                };
                if goes {
                    self.add(&mut next, op + 1, saved, text, after);
                }
            }
            now.list.clear();
            std::mem::swap(&mut now, &mut next);
            if ch.is_none() || best.is_some() && now.list.is_empty() {
                break;
            }
            at = after;
        }
        let place =
            |pair: &[usize]| (pair[0] != NONE && pair[1] != NONE).then(|| (pair[0], pair[1]));
        best.map(|saved| saved.chunks(2).map(place).collect())
    }

    /// Every place in `text`, none over another.
    pub fn all(&self, text: &str) -> Vec<Found> {
        let (mut found, mut from, mut last) = (Vec::new(), 0, None);
        while from <= text.len() {
            let Some(one) = self.find(text, from) else {
                break;
            };
            let (start, end) = one[0].unwrap_or((from, from));
            // Nothing found right behind something found is not another.
            if start != end || last != Some(start) {
                found.push(one);
            }
            last = Some(end);
            from = if end > start {
                end
            } else {
                end + text[end..].chars().next().map_or(1, char::len_utf8)
            };
        }
        found
    }
}

/// Whether `name` is as `form` says: `*`, `?`, `[a-z]`.
pub fn glob(form: &str, name: &str, fold: bool) -> bool {
    let fold = |text: &str| -> Vec<char> {
        text.chars()
            .map(|ch| if fold { folded(ch) } else { ch })
            .collect()
    };
    let (form, name) = (fold(form), fold(name));
    let (mut f, mut n, mut star) = (0, 0, None);
    while n < name.len() {
        // The signs it takes, and whether this letter is what they say.
        let here = match form.get(f) {
            Some('*') => {
                star = Some((f, n));
                f += 1;
                continue;
            }
            Some('?') => Some(1),
            Some('[') => set(&form[f..], name[n]),
            Some('\\') if f + 1 < form.len() => (form[f + 1] == name[n]).then_some(2),
            Some(ch) => (*ch == name[n]).then_some(1),
            None => None,
        };
        if let Some(taken) = here {
            (f, n) = (f + taken, n + 1);
        } else if let Some((at, from)) = star {
            star = Some((at, from + 1));
            (f, n) = (at + 1, from + 1);
        } else {
            return false;
        }
    }
    form[f..].iter().all(|ch| *ch == '*')
}

/// How long the `[…]` at the head of `form` is, when it has `ch` in it. One
/// that is not closed is the sign itself.
fn set(form: &[char], ch: char) -> Option<usize> {
    let not = matches!(form.get(1), Some('!' | '^'));
    let from = 1 + usize::from(not);
    let Some(end) = (from + 1..form.len()).find(|at| form[*at] == ']') else {
        return (ch == '[').then_some(1);
    };
    let (mut at, mut lies) = (from, false);
    while at < end {
        if form[at + 1] == '-' && at + 2 < end {
            lies |= (form[at]..=form[at + 2]).contains(&ch);
            at += 3;
        } else {
            lies |= form[at] == ch;
            at += 1;
        }
    }
    (lies != not).then_some(end + 1)
}
