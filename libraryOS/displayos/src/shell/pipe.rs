//! `<command> | less`, `<command> | grep <text>` and the other steps,
//! `<command> > <name>` and `>> <name>`: reading such a line, and what
//! becomes of the text a command printed. Pure text code; the dispatcher
//! runs the command, collects what it prints and writes the file.

use super::completion::{self, Pipe, word_is};
use alloc::string::String;
use alloc::vec::Vec;

/// One step of what becomes of the output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    /// Only the lines with this text, or without it; with the case of ASCII
    /// letters aside if asked.
    Grep {
        text: String,
        without: bool,
        any_case: bool,
    },
    /// The first lines.
    Head(usize),
    /// The last lines.
    Tail(usize),
    /// How many lines, words and bytes; the lines alone if asked.
    Wc { lines: bool },
    /// The lines in the order of their characters.
    Sort,
    /// A line the same as the one before it goes.
    Uniq,
    /// Page by page. Always the last step.
    Less,
}

/// Steps a line can have besides `less`.
pub(crate) const STAGES_MAX: usize = 2;

/// The steps there are, as `| <step>` takes them.
const STAGE_NAMES: [&str; 7] = ["less", "grep", "head", "tail", "wc", "sort", "uniq"];

/// Where the output goes instead of the terminal: a file of `fs`, written
/// anew or added to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) name: String,
    pub(crate) append: bool,
}

/// Most a file written with `>` may hold.
pub(crate) const WRITE_MAX: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    /// Not a pipe: the line runs as it is.
    Plain,
    /// The characters of the line before the first `|` or `>` are the
    /// command; then the steps, and where the output goes.
    Piped(usize, Vec<Stage>, Option<Target>),
    /// Nothing is run, and why.
    Refused(String),
}

/// A word of a line: where it starts, where it ends, and whether it is
/// quoted. Quotes count only around a whole word or several, so an
/// apostrophe inside a word stays one, and a quote that is never closed is a
/// character like any other.
pub(crate) struct Word {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) quoted: bool,
}

pub(crate) fn words(line: &[char]) -> Vec<Word> {
    let blank = |ch: char| matches!(ch, ' ' | '\t');
    let mut out = Vec::new();
    let mut at = 0;
    while at < line.len() {
        if blank(line[at]) {
            at += 1;
            continue;
        }
        let start = at;
        let quote = line[at];
        let closed = matches!(quote, '"' | '\'')
            .then(|| {
                (at + 1..line.len()).find(|end| {
                    line[*end] == quote && line.get(end + 1).is_none_or(|next| blank(*next))
                })
            })
            .flatten();
        let end = match closed {
            Some(end) => end + 1,
            None => start + line[start..].iter().take_while(|ch| !blank(**ch)).count(),
        };
        out.push(Word {
            start,
            end,
            quoted: closed.is_some(),
        });
        at = end;
    }
    out
}

/// The words of a line as their texts, the quotes around them taken off.
pub(crate) fn unquoted(line: &[char]) -> Vec<String> {
    words(line).iter().map(|word| text_of(line, word)).collect()
}

fn text_of(line: &[char], word: &Word) -> String {
    let inner = if word.quoted {
        &line[word.start + 1..word.end - 1]
    } else {
        &line[word.start..word.end]
    };
    inner.iter().collect()
}

/// Where the output of a line goes, when its words end with `> <name>`,
/// `>> <name>` or `>name`: the word the sign is in, and the file or why it
/// cannot be one.
fn redirect(line: &[char], words: &[Word]) -> Option<(usize, Result<Target, String>)> {
    let at = words
        .iter()
        .position(|word| !word.quoted && line[word.start] == '>')?;
    let sign = &line[words[at].start..words[at].end];
    let append = sign.get(1) == Some(&'>');
    let glued = &sign[if append { 2 } else { 1 }..];
    let name = match (glued.is_empty(), words.len() - at) {
        (true, 2) => text_of(line, &words[at + 1]),
        (false, 1) => glued.iter().collect(),
        _ => {
            return Some((
                at,
                Err(String::from(
                    "shell: > の後には書き出すファイルの名前を 1 つ置きます。何も実行していません\n",
                )),
            ));
        }
    };
    if name.starts_with("note:") {
        return Some((
            at,
            Err(String::from(
                "shell: note へはまだ書き出せません。メモリ上のファイル（fs）の名前を使ってください\n",
            )),
        ));
    }
    let fits = !name.is_empty()
        && name.len() <= 48
        && !name
            .chars()
            .any(|ch| ch.is_control() || ch == '/' || ch.is_whitespace());
    if !fits {
        return Some((
            at,
            Err(alloc::format!(
                "shell: {name} は書き出すファイルの名前にできません（48 バイトまで、空白と / なし）\n"
            )),
        ));
    }
    Some((at, Ok(Target { name, append })))
}

/// `run`'s line, read for where its output goes: the line without the
/// sign and the name, and the file.
pub(crate) fn redirect_of(rest: &str) -> Result<(String, Option<Target>), String> {
    let line: Vec<char> = rest.chars().collect();
    let words = words(&line);
    match redirect(&line, &words) {
        None => Ok((String::from(rest), None)),
        Some((_, Err(why))) => Err(why),
        Some((at, Ok(target))) => {
            if at == 0 {
                return Err(String::from("shell: > の前にコマンドがありません\n"));
            }
            Ok((line[..words[at].start].iter().collect(), Some(target)))
        }
    }
}

/// Reads a command line for pipes and where its output goes. `official`
/// lines, whose exact words are checked elsewhere, are never read for them.
pub(crate) fn plan(line: &[char], official: bool) -> Plan {
    if official {
        return Plan::Plain;
    }
    let words = words(line);
    let bar = |word: &Word| !word.quoted && line[word.start..word.end] == ['|'];
    let first_bar = words.iter().position(bar);
    let to = redirect(line, &words);
    // A bar behind the sign is part of the name's mistake.
    let first_bar = first_bar.filter(|bar| to.as_ref().is_none_or(|(at, _)| bar < at));
    let Some(end) = first_bar.or(to.as_ref().map(|(at, _)| *at)) else {
        return Plan::Plain;
    };
    let Some(head) = words.first().filter(|_| end > 0) else {
        let sign = if first_bar.is_some() { "|" } else { ">" };
        return Plan::Refused(alloc::format!("shell: {sign} の前にコマンドがありません\n"));
    };
    let Some(command) = completion::named(&line[head.start..head.end]) else {
        return Plan::Plain;
    };
    let sub = &words[1..end];
    let sub = sub
        .first()
        .map_or(&[][..], |word| &line[word.start..word.end]);
    let pipe = command.pipe(sub);
    if pipe == Pipe::Text {
        return Plan::Plain;
    }
    if pipe == Pipe::Refused {
        let known = first_bar.is_some_and(|bar| {
            words.get(bar + 1).is_some_and(|word| {
                let word = &line[word.start..word.end];
                STAGE_NAMES.iter().any(|name| word_is(word, name))
            })
        });
        if !known && first_bar.is_some() {
            // A program's own argument.
            return Plan::Plain;
        }
        if to.is_some() && first_bar.is_none() {
            return Plan::Refused(alloc::format!(
                "shell: {} の結果はファイルに書き出せません。何も実行していません\n",
                command.name
            ));
        }
        return Plan::Refused(alloc::format!(
            "shell: {} の結果はほかのコマンドに渡せません。何も実行していません\n",
            command.name
        ));
    }
    let (target, steps_end) = match to {
        Some((_, Err(why))) => return Plan::Refused(why),
        Some((at, Ok(target))) => (Some(target), at),
        None => (None, words.len()),
    };
    let mut stages = Vec::new();
    if let Some(first_bar) = first_bar {
        for part in words[first_bar + 1..steps_end].split(bar) {
            let Some((name, rest)) = part.split_first() else {
                return Plan::Refused(String::from("shell: | の後にコマンドがありません\n"));
            };
            let stage = stage(line, &line[name.start..name.end], rest);
            match stage {
                Some(_) if stages.last() == Some(&Stage::Less) => {
                    return Plan::Refused(String::from("shell: less は最後に置きます\n"));
                }
                Some(Stage::Less) if target.is_some() => {
                    return Plan::Refused(String::from(
                        "shell: less で見る出力はファイルに書き出せません\n",
                    ));
                }
                Some(stage) => stages.push(stage),
                None => {
                    return Plan::Refused(String::from(
                        "shell: | の後に置けるのは less、grep [-i] [-v] <text>、head [-n N]、tail [-n N]、wc [-l]、sort、uniq です。何も実行していません\n",
                    ));
                }
            }
        }
    }
    if stages.iter().filter(|stage| **stage != Stage::Less).count() > STAGES_MAX {
        return Plan::Refused(String::from(
            "shell: | でつなげるのは 2 段までです（最後の less は数えません）\n",
        ));
    }
    Plan::Piped(words[end].start, stages, target)
}

/// A step named `name` with the words `rest` behind it.
fn stage(line: &[char], name: &[char], rest: &[Word]) -> Option<Stage> {
    let plain: Vec<&[char]> = rest
        .iter()
        .map(|word| &line[word.start..word.end])
        .collect();
    let count = |plain: &[&[char]]| -> Option<usize> {
        let digits = |word: &[char]| -> Option<usize> {
            let text: String = word.iter().collect();
            text.parse::<usize>().ok()
        };
        match plain {
            [] => Some(10),
            [['-', 'n'], number] => digits(number),
            [word] if word.first() == Some(&'-') => digits(&word[1..]),
            _ => None,
        }
    };
    if word_is(name, "less") {
        rest.is_empty().then_some(Stage::Less)
    } else if word_is(name, "grep") {
        grep(line, rest)
    } else if word_is(name, "head") {
        count(&plain).map(Stage::Head)
    } else if word_is(name, "tail") {
        count(&plain).map(Stage::Tail)
    } else if word_is(name, "wc") {
        match plain.as_slice() {
            [] => Some(Stage::Wc { lines: false }),
            [['-', 'l']] => Some(Stage::Wc { lines: true }),
            _ => None,
        }
    } else if word_is(name, "sort") {
        rest.is_empty().then_some(Stage::Sort)
    } else if word_is(name, "uniq") {
        rest.is_empty().then_some(Stage::Uniq)
    } else {
        None
    }
}

fn grep(line: &[char], words: &[Word]) -> Option<Stage> {
    let (mut without, mut any_case) = (false, false);
    let mut at = 0;
    while let Some(word) = words.get(at).filter(|word| !word.quoted) {
        match &line[word.start..word.end] {
            ['-', 'i'] => any_case = true,
            ['-', 'v'] => without = true,
            ['-', 'i', 'v'] | ['-', 'v', 'i'] => (without, any_case) = (true, true),
            _ => break,
        }
        at += 1;
    }
    let [text] = &words[at..] else {
        return None;
    };
    Some(Stage::Grep {
        text: text_of(line, text),
        without,
        any_case,
    })
}

fn joined<'a>(lines: impl Iterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for line in lines {
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// The output after the steps, and whether it is to be paged.
pub(crate) fn passed(output: &str, stages: &[Stage]) -> (String, bool) {
    let mut text = String::from(output);
    for stage in stages {
        text = match stage {
            Stage::Less => return (text, true),
            Stage::Grep {
                text: want,
                without,
                any_case,
            } => {
                let lower = |s: &str| -> String {
                    if *any_case {
                        s.to_ascii_lowercase()
                    } else {
                        String::from(s)
                    }
                };
                let want = lower(want);
                joined(
                    text.lines()
                        .filter(|line| lower(line).contains(want.as_str()) != *without),
                )
            }
            Stage::Head(count) => joined(text.lines().take(*count)),
            Stage::Tail(count) => {
                let all = text.lines().count();
                joined(text.lines().skip(all.saturating_sub(*count)))
            }
            Stage::Wc { lines } => {
                let count = text.lines().count();
                if *lines {
                    alloc::format!("{count}\n")
                } else {
                    let words = text.split_whitespace().count();
                    alloc::format!("{count} {words} {}\n", text.len())
                }
            }
            Stage::Sort => {
                let mut all: Vec<&str> = text.lines().collect();
                all.sort_unstable();
                joined(all.into_iter())
            }
            Stage::Uniq => {
                let mut kept: Vec<&str> = Vec::new();
                for line in text.lines() {
                    if kept.last() != Some(&line) {
                        kept.push(line);
                    }
                }
                joined(kept.into_iter())
            }
        };
    }
    (text, false)
}

/// The output as it is written to a file: the terminal's control
/// sequences (colors and the like) taken out.
pub(crate) fn without_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            // CSI: parameters, then one final character.
            Some('[') => {
                for ch in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&ch) {
                        break;
                    }
                }
            }
            // OSC: up to BEL or ESC \.
            Some(']') => {
                while let Some(ch) = chars.next() {
                    if ch == '\u{7}' {
                        break;
                    }
                    if ch == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// What the block says when the output went to a file: how many lines.
pub(crate) fn written_words(target: &Target, lines: usize) -> String {
    let mut count = String::new();
    let digits = alloc::format!("{lines}");
    for (at, ch) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at) % 3 == 0 {
            count.push(',');
        }
        count.push(ch);
    }
    let did = if target.append {
        "足しました"
    } else {
        "書きました"
    };
    alloc::format!("{} に {count} 行を{did}\n", target.name)
}

/// Most that is kept of a command's output.
const CAPTURE_MAX: usize = 256 * 1024;

/// The output of the command that runs now, while it goes into a pipe.
struct Capture {
    bytes: Vec<u8>,
    cut: bool,
}

static CAPTURE: crate::util::sync::Mutex<Option<Capture>> = crate::util::sync::Mutex::new(None);

/// Keeps what a command prints; false while nothing is being kept, and the
/// terminal takes it.
pub(crate) fn keep(bytes: &[u8]) -> bool {
    let mut capture = CAPTURE.lock();
    let Some(capture) = capture.as_mut() else {
        return false;
    };
    let room = CAPTURE_MAX.saturating_sub(capture.bytes.len());
    let fits = bytes.len().min(room);
    if fits < bytes.len() || capture.bytes.try_reserve(fits).is_err() {
        capture.cut = true;
    } else {
        capture.bytes.extend_from_slice(&bytes[..fits]);
    }
    true
}

/// Whether what is printed now goes into a pipe rather than the terminal:
/// output then leaves out the colors the terminal would draw.
pub(crate) fn capturing() -> bool {
    CAPTURE.lock().is_some()
}

/// Runs `print` and gives back what it printed. A command that prints more
/// than is kept has that said at the end of it.
pub(crate) fn captured(print: impl FnOnce()) -> String {
    *CAPTURE.lock() = Some(Capture {
        bytes: Vec::new(),
        cut: false,
    });
    print();
    let Some(capture) = CAPTURE.lock().take() else {
        return String::new();
    };
    let mut text = String::from_utf8_lossy(&capture.bytes).into_owned();
    if capture.cut {
        text.push_str("\n[the rest of the output was not kept]\n");
    }
    text
}
