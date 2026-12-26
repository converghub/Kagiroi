//! The pages of a text. Pure text code: what is shown next, for a terminal
//! of a given size.

use alloc::vec::Vec;

pub(crate) struct Pages {
    text: Vec<char>,
    at: usize,
}

impl Pages {
    pub(crate) const fn new(text: Vec<char>) -> Self {
        Self { text, at: 0 }
    }

    pub(crate) fn done(&self) -> bool {
        self.at >= self.text.len()
    }

    /// The lines that fill `rows` rows of `cols` cells from where the last
    /// call ended, with the line feeds at their ends; at least one line,
    /// however many rows it takes. `width` is the cells a character takes.
    pub(crate) fn next(
        &mut self,
        rows: usize,
        cols: usize,
        width: impl Fn(char) -> usize,
    ) -> &[char] {
        let from = self.at;
        let mut used = 0;
        while !self.done() {
            let rest = &self.text[self.at..];
            let len = rest
                .iter()
                .position(|ch| *ch == '\n')
                .map_or(rest.len(), |end| end + 1);
            let cells: usize = rest[..len].iter().map(|ch| width(*ch)).sum();
            let takes = cells.div_ceil(cols.max(1)).max(1);
            if self.at > from && used + takes > rows {
                break;
            }
            used += takes;
            self.at += len;
        }
        &self.text[from..self.at]
    }

    /// Shows the text through line `line` (from 0), whole lines: what is
    /// to be written for it, nothing when it is shown already.
    pub(crate) fn through(&mut self, line: usize) -> &[char] {
        let from = self.at;
        let mut shown = self.lines().0;
        while !self.done() && shown <= line {
            let rest = &self.text[self.at..];
            self.at += rest
                .iter()
                .position(|ch| *ch == '\n')
                .map_or(rest.len(), |end| end + 1);
            shown += 1;
        }
        &self.text[from..self.at]
    }

    /// Shows the rest of the text.
    pub(crate) fn rest(&mut self) -> &[char] {
        let from = self.at;
        self.at = self.text.len();
        &self.text[from..]
    }

    /// The rows each line shown so far takes in `cols` cells.
    pub(crate) fn shown_rows(&self, cols: usize, width: impl Fn(char) -> usize) -> Vec<usize> {
        self.text[..self.at]
            .split_inclusive(|ch| *ch == '\n')
            .map(|line| {
                let cells: usize = line
                    .iter()
                    .filter(|ch| **ch != '\n')
                    .map(|ch| width(*ch))
                    .sum();
                cells.div_ceil(cols.max(1)).max(1)
            })
            .collect()
    }

    /// The line (from 0) of each place `query` stands in the text, in
    /// order, not minding case; a line holds as many as it has, without
    /// overlapping.
    pub(crate) fn matches(&self, query: &[char]) -> Vec<usize> {
        let mut out = Vec::new();
        if query.is_empty() {
            return out;
        }
        let same = |a: char, b: char| {
            a == b || (a.is_alphabetic() && a.to_lowercase().eq(b.to_lowercase()))
        };
        for (number, line) in self.text.split(|ch| *ch == '\n').enumerate() {
            let mut at = 0;
            while at + query.len() <= line.len() {
                if line[at..at + query.len()]
                    .iter()
                    .zip(query)
                    .all(|(a, b)| same(*a, *b))
                {
                    out.push(number);
                    at += query.len();
                } else {
                    at += 1;
                }
            }
        }
        out
    }

    /// The lines shown so far and all of them.
    pub(crate) fn lines(&self) -> (usize, usize) {
        let count = |text: &[char]| {
            text.iter().filter(|ch| **ch == '\n').count()
                + usize::from(text.last().is_some_and(|ch| *ch != '\n'))
        };
        (count(&self.text[..self.at]), count(&self.text))
    }
}

/// The first and last line (from 1) of `rows` (each line's rows, the text
/// starting at row 0) that a view of `view_rows` rows from row `top` shows,
/// `top` counted from the text's first row and maybe before it.
pub(crate) fn view_lines(rows: &[usize], top: isize, view_rows: usize) -> Option<(usize, usize)> {
    let bottom = top + view_rows as isize;
    let mut start = 0isize;
    let (mut first, mut last) = (None, None);
    for (at, n) in rows.iter().enumerate() {
        let end = start + *n as isize;
        if end > top && start < bottom {
            first.get_or_insert(at + 1);
            last = Some(at + 1);
        }
        start = end;
    }
    Some((first?, last?))
}

/// "120–160 / 1,204 行": the lines in view of all of them.
pub(crate) fn position_words(first: usize, last: usize, total: usize) -> alloc::string::String {
    fn grouped(n: usize) -> alloc::string::String {
        let digits = alloc::format!("{n}");
        let mut out = alloc::string::String::new();
        for (i, ch) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i) % 3 == 0 {
                out.push(',');
            }
            out.push(ch);
        }
        out
    }
    alloc::format!(
        "{}–{} / {} 行",
        grouped(first),
        grouped(last),
        grouped(total)
    )
}
