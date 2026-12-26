//! この形式が使う TOML の部分集合の、読み書き。
//!
//! `no_std` のゲストでも読めるように自前で書いた。受け付けるのは次だけで、どれも
//! TOML 1.0 と同じ意味になる（ホストの試験で `toml` 0.8 の解釈と照合している）。
//!
//! - 空行、`#` からの注釈（行末の注釈も可）、LF と CRLF の改行
//! - `[名前]` と `[[名前]]`。名前は英数字・`_`・`-` だけ（点や引用符の付いた名前は使わない）
//! - `名前 = 値`。値は基本の文字列 `"…"`、リテラルの文字列 `'…'`、0 以上の整数
//!   （`i64` の範囲、符号・`_`・先頭の 0 は使わない）、`true` / `false`、それらの配列
//!   （配列は複数行に分けてよい。配列の中の配列は使わない）
//!
//! 使わない書き方は [`Error::TomlUnsupported`] で断る。書く側（[`Writer`]）は、この
//! 部分集合の決まった書き方だけを出す。
use crate::error::Error;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// TOML 1.0 の整数の上限。入力と、正規形を書き出す前の検査で共用する。
pub const MAX_INTEGER: u64 = i64::MAX as u64;

/// 値。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Str(String),
    Int(u64),
    Bool(bool),
    Array(Vec<Value>),
}

/// 1 つの表。項目は書かれた順に持つ。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Table {
    pub items: Vec<(String, Value)>,
}

impl Table {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.items.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    fn insert(&mut self, table_name: &str, key: String, value: Value) -> Result<(), Error> {
        if self.get(&key).is_some() {
            return Err(Error::DuplicateKey {
                table: table_name.to_string(),
                key,
            });
        }
        self.items.push((key, value));
        Ok(())
    }
}

/// 読んだ文書。最上位の項目、`[名前]` の表、`[[名前]]` の表の並び。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Document {
    pub root: Table,
    pub tables: Vec<(String, Table)>,
    pub array_tables: Vec<(String, Vec<Table>)>,
}

impl Document {
    pub fn table(&self, name: &str) -> Option<&Table> {
        self.tables.iter().find(|(n, _)| n == name).map(|(_, t)| t)
    }

    pub fn array_table(&self, name: &str) -> &[Table] {
        self.array_tables
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, t)| t.as_slice())
            .unwrap_or(&[])
    }

    /// 知っている表の名前だけが使われていることを確かめる。
    pub fn expect_tables(&self, tables: &[&str], array_tables: &[&str]) -> Result<(), Error> {
        for (name, _) in &self.tables {
            if !tables.contains(&name.as_str()) {
                return Err(Error::UnknownTable {
                    table: name.clone(),
                });
            }
        }
        for (name, _) in &self.array_tables {
            if !array_tables.contains(&name.as_str()) {
                return Err(Error::UnknownTable {
                    table: name.clone(),
                });
            }
        }
        Ok(())
    }
}

/// TOML の部分集合を読む。
pub fn parse(text: &str) -> Result<Document, Error> {
    if text.starts_with('\u{feff}') {
        return Err(Error::TomlUnsupported {
            line: 1,
            feature: "先頭の BOM",
        });
    }
    let mut parser = Parser {
        s: text.as_bytes(),
        text,
        i: 0,
        line: 1,
    };
    parser.document()
}

#[derive(Clone, Copy)]
enum Current {
    Root,
    Table(usize),
    ArrayElement(usize),
}

struct Parser<'a> {
    s: &'a [u8],
    text: &'a str,
    i: usize,
    line: u32,
}

impl<'a> Parser<'a> {
    fn syntax(&self, reason: &'static str) -> Error {
        Error::TomlSyntax {
            line: self.line,
            reason,
        }
    }

    fn unsupported(&self, feature: &'static str) -> Error {
        Error::TomlUnsupported {
            line: self.line,
            feature,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.s.get(self.i + offset).copied()
    }

    fn rest_starts_with(&self, prefix: &[u8]) -> bool {
        self.s[self.i..].starts_with(prefix)
    }

    fn skip_spaces(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t')) {
            self.i += 1;
        }
    }

    /// 改行を 1 つ読む。LF か CRLF。
    fn newline(&mut self) -> Result<bool, Error> {
        match self.peek() {
            Some(b'\n') => {
                self.i += 1;
                self.line += 1;
                Ok(true)
            }
            Some(b'\r') => {
                if self.peek_at(1) == Some(b'\n') {
                    self.i += 2;
                    self.line += 1;
                    Ok(true)
                } else {
                    Err(self.syntax("改行でない CR がある"))
                }
            }
            _ => Ok(false),
        }
    }

    /// `#` から行末まで。制御文字（タブを除く）は TOML でも使えない。
    fn comment(&mut self) -> Result<(), Error> {
        debug_assert_eq!(self.peek(), Some(b'#'));
        self.i += 1;
        while let Some(c) = self.peek() {
            if c == b'\n' || c == b'\r' {
                break;
            }
            if (c < 0x20 && c != b'\t') || c == 0x7f {
                return Err(self.syntax("注釈に制御文字がある"));
            }
            self.i += 1;
        }
        Ok(())
    }

    /// 値や見出しのあと: 空白、注釈、改行か終わり。
    fn end_of_line(&mut self) -> Result<(), Error> {
        self.skip_spaces();
        if self.peek() == Some(b'#') {
            self.comment()?;
        }
        if self.peek().is_none() || self.newline()? {
            Ok(())
        } else {
            Err(self.syntax("値のあとに余計な文字がある"))
        }
    }

    /// 配列の中: 空白、改行、注釈を読み飛ばす。
    fn skip_array_space(&mut self) -> Result<(), Error> {
        loop {
            self.skip_spaces();
            match self.peek() {
                Some(b'#') => self.comment()?,
                Some(b'\n' | b'\r') => {
                    self.newline()?;
                }
                _ => return Ok(()),
            }
        }
    }

    fn bare_key(&mut self) -> Result<String, Error> {
        if let Some(b'"' | b'\'') = self.peek() {
            return Err(self.unsupported("引用符の付いた名前"));
        }
        let start = self.i;
        while matches!(
            self.peek(),
            Some(b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-')
        ) {
            self.i += 1;
        }
        if self.i == start {
            return Err(self.syntax("名前が無い"));
        }
        let key = self.text[start..self.i].to_string();
        self.skip_spaces();
        if self.peek() == Some(b'.') {
            return Err(self.unsupported("点で区切った名前"));
        }
        Ok(key)
    }

    fn document(&mut self) -> Result<Document, Error> {
        let mut doc = Document::default();
        let mut current = Current::Root;
        loop {
            self.skip_spaces();
            match self.peek() {
                None => break,
                Some(b'\n' | b'\r') => {
                    self.newline()?;
                }
                Some(b'#') => self.comment()?,
                Some(b'[') => current = self.header(&mut doc)?,
                Some(_) => {
                    let key = self.bare_key()?;
                    self.skip_spaces();
                    if self.peek() != Some(b'=') {
                        return Err(self.syntax("名前のあとに `=` が無い"));
                    }
                    self.i += 1;
                    self.skip_spaces();
                    let value = self.value(false)?;
                    self.end_of_line()?;
                    match current {
                        Current::Root => doc.root.insert("", key, value)?,
                        Current::Table(index) => {
                            let (name, table) = &mut doc.tables[index];
                            table.insert(name, key, value)?;
                        }
                        Current::ArrayElement(index) => {
                            let (name, tables) = &mut doc.array_tables[index];
                            let last = tables.last_mut().expect("array table element");
                            last.insert(name, key, value)?;
                        }
                    }
                }
            }
        }
        Ok(doc)
    }

    fn header(&mut self, doc: &mut Document) -> Result<Current, Error> {
        let array = self.peek_at(1) == Some(b'[');
        self.i += if array { 2 } else { 1 };
        self.skip_spaces();
        let name = self.bare_key()?;
        self.skip_spaces();
        let closing: &[u8] = if array { b"]]" } else { b"]" };
        if !self.rest_starts_with(closing) {
            return Err(self.syntax("表の見出しが閉じていない"));
        }
        self.i += closing.len();
        self.end_of_line()?;
        if doc.root.get(&name).is_some() {
            return Err(Error::DuplicateKey {
                table: String::new(),
                key: name,
            });
        }
        let in_tables = doc.tables.iter().position(|(n, _)| *n == name);
        let in_arrays = doc.array_tables.iter().position(|(n, _)| *n == name);
        if array {
            if in_tables.is_some() {
                return Err(Error::DuplicateTable { table: name });
            }
            let index = match in_arrays {
                Some(index) => index,
                None => {
                    doc.array_tables.push((name, Vec::new()));
                    doc.array_tables.len() - 1
                }
            };
            doc.array_tables[index].1.push(Table::default());
            Ok(Current::ArrayElement(index))
        } else {
            if in_tables.is_some() || in_arrays.is_some() {
                return Err(Error::DuplicateTable { table: name });
            }
            doc.tables.push((name, Table::default()));
            Ok(Current::Table(doc.tables.len() - 1))
        }
    }

    fn value(&mut self, in_array: bool) -> Result<Value, Error> {
        match self.peek() {
            Some(b'"') => {
                if self.rest_starts_with(b"\"\"\"") {
                    return Err(self.unsupported("複数行の文字列"));
                }
                self.basic_string().map(Value::Str)
            }
            Some(b'\'') => {
                if self.rest_starts_with(b"'''") {
                    return Err(self.unsupported("複数行の文字列"));
                }
                self.literal_string().map(Value::Str)
            }
            Some(b't') if self.word(b"true") => Ok(Value::Bool(true)),
            Some(b'f') if self.word(b"false") => Ok(Value::Bool(false)),
            Some(b'0'..=b'9') => self.integer().map(Value::Int),
            Some(b'+' | b'-') => Err(self.unsupported("符号の付いた数、日付、inf、nan")),
            Some(b'[') => {
                if in_array {
                    return Err(self.unsupported("配列の中の配列"));
                }
                self.array()
            }
            Some(b'{') => Err(self.unsupported("インラインの表")),
            Some(b'i' | b'n') => Err(self.unsupported("inf と nan")),
            _ => Err(self.syntax("値が読めない")),
        }
    }

    fn word(&mut self, word: &[u8]) -> bool {
        if self.rest_starts_with(word) {
            let after = self.s.get(self.i + word.len()).copied();
            if !matches!(
                after,
                Some(b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-')
            ) {
                self.i += word.len();
                return true;
            }
        }
        false
    }

    fn integer(&mut self) -> Result<u64, Error> {
        let start = self.i;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.i += 1;
        }
        let digits = &self.text[start..self.i];
        if matches!(
            self.peek(),
            Some(b'_' | b'.' | b'e' | b'E' | b'x' | b'o' | b'b' | b':' | b'-')
        ) {
            return Err(self.unsupported("整数以外の数、`_` の入った数、日付と時刻"));
        }
        if digits.len() > 1 && digits.starts_with('0') {
            return Err(self.syntax("整数の先頭に 0 がある"));
        }
        let value: u64 = digits
            .parse()
            .map_err(|_| self.syntax("整数が大きすぎる"))?;
        if value > MAX_INTEGER {
            return Err(self.syntax("整数が大きすぎる"));
        }
        Ok(value)
    }

    fn array(&mut self) -> Result<Value, Error> {
        debug_assert_eq!(self.peek(), Some(b'['));
        self.i += 1;
        let mut items = Vec::new();
        loop {
            self.skip_array_space()?;
            if self.peek() == Some(b']') {
                self.i += 1;
                return Ok(Value::Array(items));
            }
            items.push(self.value(true)?);
            self.skip_array_space()?;
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    return Ok(Value::Array(items));
                }
                _ => return Err(self.syntax("配列の要素のあとに `,` か `]` が無い")),
            }
        }
    }

    fn literal_string(&mut self) -> Result<String, Error> {
        self.i += 1;
        let start = self.i;
        loop {
            match self.peek() {
                None | Some(b'\n' | b'\r') => return Err(self.syntax("文字列が閉じていない")),
                Some(b'\'') => {
                    let out = self.text[start..self.i].to_string();
                    self.i += 1;
                    return Ok(out);
                }
                Some(c) if (c < 0x20 && c != b'\t') || c == 0x7f => {
                    return Err(self.syntax("文字列に制御文字がある"));
                }
                Some(_) => self.i += 1,
            }
        }
    }

    fn basic_string(&mut self) -> Result<String, Error> {
        self.i += 1;
        let mut out = String::new();
        let mut run = self.i;
        loop {
            match self.peek() {
                None | Some(b'\n' | b'\r') => return Err(self.syntax("文字列が閉じていない")),
                Some(b'"') => {
                    out.push_str(&self.text[run..self.i]);
                    self.i += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    out.push_str(&self.text[run..self.i]);
                    self.i += 1;
                    let simple = match self.peek() {
                        Some(b'b') => Some('\u{8}'),
                        Some(b't') => Some('\t'),
                        Some(b'n') => Some('\n'),
                        Some(b'f') => Some('\u{c}'),
                        Some(b'r') => Some('\r'),
                        Some(b'"') => Some('"'),
                        Some(b'\\') => Some('\\'),
                        _ => None,
                    };
                    let escaped = match (simple, self.peek()) {
                        (Some(c), _) => {
                            self.i += 1;
                            c
                        }
                        (None, Some(b'u')) => self.unicode_escape(4)?,
                        (None, Some(b'U')) => self.unicode_escape(8)?,
                        _ => return Err(self.syntax("知らない `\\` の書き方")),
                    };
                    out.push(escaped);
                    run = self.i;
                }
                Some(c) if (c < 0x20 && c != b'\t') || c == 0x7f => {
                    return Err(self.syntax("文字列に制御文字がある"));
                }
                Some(_) => self.i += 1,
            }
        }
    }

    /// `\u` または `\U` のあとの 16 進。読み終えた位置まで進める。
    fn unicode_escape(&mut self, digits: usize) -> Result<char, Error> {
        // self.i は `u` / `U` を指している。
        let start = self.i + 1;
        let end = start + digits;
        let hex = self
            .text
            .get(start..end)
            .ok_or_else(|| self.syntax("`\\u` の 16 進が足りない"))?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(self.syntax("`\\u` の 16 進が読めない"));
        }
        let code = u32::from_str_radix(hex, 16).map_err(|_| self.syntax("`\\u` が読めない"))?;
        let c = char::from_u32(code).ok_or_else(|| self.syntax("`\\u` が文字でない"))?;
        self.i = end;
        Ok(c)
    }
}

/// 表の項目を 1 つずつ取り出し、最後に知らない項目が残っていないかを確かめる。
pub struct TableReader<'a> {
    name: &'a str,
    table: &'a Table,
    used: Vec<bool>,
}

impl<'a> TableReader<'a> {
    pub fn new(name: &'a str, table: &'a Table) -> Self {
        Self {
            name,
            table,
            used: alloc::vec![false; table.items.len()],
        }
    }

    pub fn table_name(&self) -> &'a str {
        self.name
    }

    fn take(&mut self, key: &str) -> Option<&'a Value> {
        let index = self.table.items.iter().position(|(k, _)| k == key)?;
        self.used[index] = true;
        Some(&self.table.items[index].1)
    }

    fn wrong(&self, key: &str, expected: &'static str) -> Error {
        Error::WrongType {
            table: self.name.to_string(),
            key: key.to_string(),
            expected,
        }
    }

    pub fn missing(&self, key: &str) -> Error {
        Error::MissingKey {
            table: self.name.to_string(),
            key: key.to_string(),
        }
    }

    pub fn invalid(&self, key: &str, reason: &'static str) -> Error {
        Error::InvalidValue {
            table: self.name.to_string(),
            key: key.to_string(),
            reason,
        }
    }

    pub fn opt_str(&mut self, key: &str) -> Result<Option<&'a str>, Error> {
        match self.take(key) {
            None => Ok(None),
            Some(Value::Str(s)) => Ok(Some(s.as_str())),
            Some(_) => Err(self.wrong(key, "文字列")),
        }
    }

    pub fn str(&mut self, key: &str) -> Result<&'a str, Error> {
        self.opt_str(key)?.ok_or_else(|| self.missing(key))
    }

    pub fn opt_u64(&mut self, key: &str) -> Result<Option<u64>, Error> {
        match self.take(key) {
            None => Ok(None),
            Some(Value::Int(v)) => Ok(Some(*v)),
            Some(_) => Err(self.wrong(key, "整数")),
        }
    }

    pub fn u64(&mut self, key: &str) -> Result<u64, Error> {
        self.opt_u64(key)?.ok_or_else(|| self.missing(key))
    }

    pub fn opt_bool(&mut self, key: &str) -> Result<Option<bool>, Error> {
        match self.take(key) {
            None => Ok(None),
            Some(Value::Bool(v)) => Ok(Some(*v)),
            Some(_) => Err(self.wrong(key, "真偽値")),
        }
    }

    pub fn opt_str_array(&mut self, key: &str) -> Result<Option<Vec<&'a str>>, Error> {
        match self.take(key) {
            None => Ok(None),
            Some(Value::Array(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        Value::Str(s) => out.push(s.as_str()),
                        _ => return Err(self.wrong(key, "文字列の配列")),
                    }
                }
                Ok(Some(out))
            }
            Some(_) => Err(self.wrong(key, "文字列の配列")),
        }
    }

    /// 取り出さなかった項目があれば、知らない項目として断る。
    pub fn finish(self) -> Result<(), Error> {
        for (index, used) in self.used.iter().enumerate() {
            if !used {
                return Err(Error::UnknownKey {
                    table: self.name.to_string(),
                    key: self.table.items[index].0.clone(),
                });
            }
        }
        Ok(())
    }
}

/// 決まった書き方で書く。値に制御文字が入らないことは、呼ぶ側が検証で保証する。
#[derive(Default)]
pub struct Writer {
    out: String,
}

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn finish(self) -> String {
        self.out
    }

    pub fn str(&mut self, key: &str, value: &str) {
        self.out.push_str(key);
        self.out.push_str(" = ");
        push_quoted(&mut self.out, value);
        self.out.push('\n');
    }

    pub fn u64(&mut self, key: &str, value: u64) {
        self.out.push_str(key);
        self.out.push_str(" = ");
        push_u64(&mut self.out, value);
        self.out.push('\n');
    }

    pub fn bool(&mut self, key: &str, value: bool) {
        self.out.push_str(key);
        self.out
            .push_str(if value { " = true\n" } else { " = false\n" });
    }

    pub fn str_array(&mut self, key: &str, values: &[&str]) {
        self.out.push_str(key);
        self.out.push_str(" = [");
        for (index, value) in values.iter().enumerate() {
            if index > 0 {
                self.out.push_str(", ");
            }
            push_quoted(&mut self.out, value);
        }
        self.out.push_str("]\n");
    }

    pub fn table(&mut self, name: &str) {
        self.out.push('\n');
        self.out.push('[');
        self.out.push_str(name);
        self.out.push_str("]\n");
    }

    pub fn array_table(&mut self, name: &str) {
        self.out.push('\n');
        self.out.push_str("[[");
        self.out.push_str(name);
        self.out.push_str("]]\n");
    }
}

fn push_quoted(out: &mut String, value: &str) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                // 検証で制御文字は断っているが、書く側でも TOML として正しく保つ。
                out.push_str("\\u00");
                out.push_str(&crate::digest::hex_lower(&[c as u8]));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn push_u64(out: &mut String, mut value: u64) {
    let mut digits = [0u8; 20];
    let mut len = 0;
    loop {
        digits[len] = b'0' + (value % 10) as u8;
        len += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    for &d in digits[..len].iter().rev() {
        out.push(d as char);
    }
}
