//! `sed`: lines changed on their way through.
use crate::ask;
use crate::pattern::{Found, Kind, Pattern};
use crate::run::{Done, Fault, Run, about};
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, Write};
use std::path::Path;

enum Place {
    Line(usize),
    Last,
    Like(Pattern),
}

enum Deed {
    Change {
        from: Pattern,
        to: String,
        all: bool,
        nth: usize,
        print: bool,
    },
    Letters(Vec<char>, Vec<char>),
    Text(char, String),
    Print,
    Delete,
    Quit,
    Number,
}

struct Step {
    from: Option<Place>,
    to: Option<Place>,
    not: bool,
    deed: Deed,
    /// Between its two places.
    within: bool,
}

struct Reader {
    text: Vec<char>,
    at: usize,
    kind: Kind,
}

fn wrong(what: impl Into<String>) -> Fault {
    Fault::Misused(what.into())
}

impl Reader {
    fn peek(&self) -> Option<char> {
        self.text.get(self.at).copied()
    }

    fn skip(&mut self, signs: &str) {
        while self.peek().is_some_and(|ch| signs.contains(ch)) {
            self.at += 1;
        }
    }

    /// Up to the next `end`, which `\` makes a letter of the text.
    fn until(&mut self, end: char) -> Done<String> {
        let mut text = String::new();
        while let Some(ch) = self.peek() {
            self.at += 1;
            if ch == end {
                return Ok(text);
            }
            if ch == '\\'
                && let Some(after) = self.peek()
            {
                self.at += 1;
                if after != end {
                    text.push(ch);
                }
                text.push(after);
            } else {
                text.push(ch);
            }
        }
        Err(wrong(format!("{end} で閉じていません")))
    }

    fn place(&mut self) -> Done<Option<Place>> {
        Ok(match self.peek() {
            Some('$') => {
                self.at += 1;
                Some(Place::Last)
            }
            Some('/') => {
                self.at += 1;
                let text = self.until('/')?;
                let fold = self.peek() == Some('I');
                self.at += usize::from(fold);
                Some(Place::Like(
                    Pattern::new(&text, self.kind, fold).map_err(wrong)?,
                ))
            }
            Some(ch) if ch.is_ascii_digit() => {
                let from = self.at;
                self.skip("0123456789");
                let text: String = self.text[from..self.at].iter().collect();
                Some(Place::Line(
                    text.parse().map_err(|_| wrong("行の番号が大きすぎます"))?,
                ))
            }
            _ => None,
        })
    }

    fn steps(&mut self) -> Done<Vec<Step>> {
        let mut steps = Vec::new();
        loop {
            self.skip(" \t;\n");
            if self.peek().is_none() {
                return Ok(steps);
            }
            let from = self.place()?;
            let mut to = None;
            if from.is_some() && self.peek() == Some(',') {
                self.at += 1;
                to = Some(
                    self.place()?
                        .ok_or_else(|| wrong("「,」の後に行がありません"))?,
                );
            }
            self.skip(" \t");
            let not = self.peek() == Some('!');
            self.at += usize::from(not);
            let name = self.peek().ok_or_else(|| wrong("命令がありません"))?;
            self.at += 1;
            let deed = match name {
                's' => self.change()?,
                'y' => {
                    let end = self.sign()?;
                    let (from, to) = (self.until(end)?, self.until(end)?);
                    let (from, to): (Vec<char>, Vec<char>) =
                        (from.chars().collect(), to.chars().collect());
                    if from.len() != to.len() {
                        return Err(wrong("y の 2 つの長さが違います"));
                    }
                    Deed::Letters(from, to)
                }
                'a' | 'i' | 'c' => {
                    self.skip(" \t\\\n");
                    let from = self.at;
                    while self.peek().is_some_and(|ch| ch != '\n') {
                        self.at += 1;
                    }
                    Deed::Text(name, self.text[from..self.at].iter().collect())
                }
                'p' => Deed::Print,
                'd' => Deed::Delete,
                'q' => Deed::Quit,
                '=' => Deed::Number,
                other => {
                    return Err(wrong(format!(
                        "{other} は使えません（使えるもの: s y p d q a i c =）"
                    )));
                }
            };
            self.skip(" \t");
            if self.peek().is_some_and(|ch| !";\n".contains(ch)) {
                return Err(wrong("命令の後に余分な文字があります"));
            }
            steps.push(Step {
                from,
                to,
                not,
                deed,
                within: false,
            });
        }
    }

    fn sign(&mut self) -> Done<char> {
        let end = self
            .peek()
            .filter(|end| !"\\\n".contains(*end))
            .ok_or_else(|| wrong("区切りがありません"))?;
        self.at += 1;
        Ok(end)
    }

    fn change(&mut self) -> Done<Deed> {
        let end = self.sign()?;
        let (from, to) = (self.until(end)?, self.until(end)?);
        let (mut all, mut print, mut fold, mut nth) = (false, false, false, 1);
        while let Some(ch) = self.peek().filter(|ch| !" \t;\n".contains(*ch)) {
            self.at += 1;
            match ch {
                'g' => all = true,
                'p' => print = true,
                'i' | 'I' => fold = true,
                '1'..='9' => nth = ch as usize - '0' as usize,
                other => return Err(wrong(format!("s の後の {other} は使えません"))),
            }
        }
        let from = Pattern::new(&from, self.kind, fold).map_err(wrong)?;
        Ok(Deed::Change {
            from,
            to,
            all,
            nth,
            print,
        })
    }
}

/// `to` with `&` and `\1` as they were found in `line`, at the end of `out`.
fn fill(out: &mut String, to: &str, line: &str, found: &Found) {
    let mut letters = to.chars();
    while let Some(ch) = letters.next() {
        let group = match ch {
            '&' => 0,
            '\\' => match letters.next() {
                Some(digit @ '0'..='9') => digit as usize - '0' as usize,
                other => {
                    out.extend(other.map(|ch| match ch {
                        'n' => '\n',
                        't' => '\t',
                        ch => ch,
                    }));
                    continue;
                }
            },
            ch => {
                out.push(ch);
                continue;
            }
        };
        if let Some(Some((from, end))) = found.get(group) {
            out.push_str(&line[*from..*end]);
        }
    }
}

/// `line` with what `from` finds in it changed to `to`: every one, or the
/// `nth` alone. `None` when there is none.
fn changed(line: &str, from: &Pattern, to: &str, all: bool, nth: usize) -> Option<String> {
    let found = from.all(line);
    let (mut out, mut at) = (String::with_capacity(line.len()), 0);
    let wanted = found
        .iter()
        .enumerate()
        .filter(|(n, _)| *n + 1 == nth || all && *n + 1 > nth);
    let mut any = false;
    for (start, end, one) in
        wanted.filter_map(|(_, one)| one[0].map(|(start, end)| (start, end, one)))
    {
        out.push_str(&line[at..start]);
        fill(&mut out, to, line, one);
        (at, any) = (end, true);
    }
    out.push_str(&line[at..]);
    any.then_some(out)
}

struct Script {
    steps: Vec<Step>,
    quiet: bool,
    line: usize,
}

impl Script {
    /// One line through all the steps; whether that was the end of it.
    fn line(&mut self, text: &str, last: bool, out: &mut dyn Write) -> std::io::Result<bool> {
        self.line += 1;
        let number = self.line;
        let mut text = text.to_string();
        let mut after = String::new();
        let (mut kept, mut over) = (!self.quiet, false);
        for step in &mut self.steps {
            let at = |place: &Place| match place {
                Place::Line(line) => *line == number,
                Place::Last => last,
                Place::Like(pattern) => pattern.find(&text, 0).is_some(),
            };
            let here = match (&step.from, &step.to) {
                (None, _) => true,
                (Some(from), None) => at(from),
                (Some(_), Some(to)) if step.within => {
                    // A line that is past already ends it before this one.
                    let past = matches!(to, Place::Line(line) if *line < number);
                    step.within = !past && !at(to);
                    !past
                }
                (Some(from), Some(to)) => {
                    let begins = at(from);
                    step.within = begins && !matches!(to, Place::Line(line) if *line <= number);
                    begins
                }
            };
            if here == step.not {
                continue;
            }
            match &step.deed {
                Deed::Change {
                    from,
                    to,
                    all,
                    nth,
                    print,
                } => {
                    if let Some(new) = changed(&text, from, to, *all, *nth) {
                        text = new;
                        if *print {
                            writeln!(out, "{text}")?;
                        }
                    }
                }
                Deed::Letters(from, to) => {
                    text = text
                        .chars()
                        .map(|ch| {
                            from.iter()
                                .position(|one| *one == ch)
                                .map_or(ch, |at| to[at])
                        })
                        .collect();
                }
                Deed::Text('i', words) => writeln!(out, "{words}")?,
                Deed::Text('a', words) => after = format!("{after}{words}\n"),
                Deed::Text(_, words) => {
                    writeln!(out, "{words}")?;
                    kept = false;
                    break;
                }
                Deed::Print => writeln!(out, "{text}")?,
                Deed::Number => writeln!(out, "{number}")?,
                Deed::Delete => {
                    kept = false;
                    break;
                }
                Deed::Quit => {
                    over = true;
                    break;
                }
            }
        }
        if kept {
            writeln!(out, "{text}")?;
        }
        out.write_all(after.as_bytes())?;
        Ok(over)
    }

    fn all(&mut self, input: &mut dyn BufRead, ends: bool, out: &mut dyn Write) -> Done<bool> {
        let read = |input: &mut dyn BufRead| -> Done<Option<String>> {
            let mut line = Vec::new();
            input
                .read_until(b'\n', &mut line)
                .map_err(|error| Fault::Said(format!("読めません: {}", crate::run::why(&error))))?;
            if line.is_empty() {
                return Ok(None);
            }
            if line.last() == Some(&b'\n') {
                line.pop();
            }
            // Changed as text and written back: what is none stays as it is
            // only when nobody writes it anew.
            String::from_utf8(line)
                .map(Some)
                .map_err(|_| Fault::Said("文字として読めない行があります".into()))
        };
        let mut now = read(input)?;
        while let Some(line) = now {
            now = read(input)?;
            if self.line(&line, now.is_none() && ends, out)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

pub fn sed(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let long = [
        ("quiet", 'n'),
        ("silent", 'n'),
        ("regexp-extended", 'E'),
        ("in-place", 'i'),
        ("expression", 'e'),
    ];
    let mut asked = ask::read(args, "nErsi", "e", &long)?;
    let mut text = asked.all('e').collect::<Vec<_>>().join("\n");
    if text.is_empty() {
        if asked.rest.is_empty() {
            return Err(Fault::Misused("書き方がありません".into()));
        }
        text = asked.rest.remove(0).to_string_lossy().into_owned();
    }
    let kind = if asked.has('E') || asked.has('r') {
        Kind::Extended
    } else {
        Kind::Basic
    };
    let script = || -> Done<Script> {
        let steps = Reader {
            text: text.chars().collect(),
            at: 0,
            kind,
        }
        .steps()?;
        Ok(Script {
            steps,
            quiet: asked.has('n'),
            line: 0,
        })
    };
    let mut whole = script()?;
    if asked.rest.is_empty() {
        return whole.all(&mut *run.input, true, run.out).map(|_| ());
    }
    if !asked.has('i') {
        for (at, name) in asked.rest.iter().enumerate() {
            let path = Path::new(name);
            let done = fs::File::open(path)
                .map_err(|error| Fault::Said(about(path, &error)))
                .and_then(|file| {
                    let mut input = std::io::BufReader::new(file);
                    whole.all(&mut input, at + 1 == asked.rest.len(), run.out)
                });
            match done {
                Ok(true) => break,
                other => run.each(other.map(|_| ()))?,
            }
        }
        return Ok(());
    }
    for name in &asked.rest {
        let path = Path::new(name);
        let failed = |error| Fault::Said(about(path, &error));
        let done = (|| {
            let (meta, before) = (
                fs::metadata(path).map_err(failed)?,
                fs::read(path).map_err(failed)?,
            );
            let mut out = Vec::with_capacity(before.len());
            let quit = script()?.all(&mut before.as_slice(), true, &mut out)?;
            // A last line that had no end has none after it either.
            if !quit && !before.ends_with(b"\n") && out.ends_with(b"\n") {
                out.pop();
            }
            // Beside it first, then in its place: it is never half written.
            let whole = path.canonicalize().map_err(failed)?;
            let mut beside = whole.file_name().unwrap_or_default().to_os_string();
            beside.push(format!(".sed-{}", std::process::id()));
            let beside = whole.with_file_name(beside);
            let put = fs::write(&beside, &out)
                .and_then(|()| fs::set_permissions(&beside, meta.permissions()))
                .and_then(|()| fs::rename(&beside, &whole));
            put.map_err(|error| {
                let _ = fs::remove_file(&beside);
                failed(error)
            })
        })();
        run.each(done)?;
    }
    Ok(())
}
