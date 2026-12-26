//! What reads lines: `cat`, `head`, `grep`, `sort`, `diff` and the others.
use crate::ask;
use crate::pattern::{Kind, Pattern, class};
use crate::run::{Done, Fault, Run, about, named, why};
use crate::show::{self, FAINT, FOUND, PLACE, color};
use std::cmp::Ordering;
use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

fn unread(error: std::io::Error) -> Fault {
    Fault::Said(format!("読めません: {}", why(&error)))
}

fn opened(path: &Path) -> Done<BufReader<File>> {
    File::open(path)
        .and_then(|file| match file.metadata()?.is_dir() {
            true => Err(std::io::ErrorKind::IsADirectory.into()),
            false => Ok(BufReader::with_capacity(64 << 10, file)),
        })
        .map_err(|error| Fault::Said(about(path, &error)))
}

/// Gives each of `names` to `each`, or what comes in when there is none (`-`
/// is that by name). One that cannot be read is said; the others go on.
fn over(
    run: &mut Run<'_>,
    names: &[OsString],
    mut each: impl FnMut(&mut Run<'_>, &OsStr, &mut dyn BufRead) -> Done,
) -> Done {
    let given = [OsString::from("-")];
    for name in if names.is_empty() { &given[..] } else { names } {
        let done = if name == "-" {
            let mut input = std::mem::replace(&mut run.input, Box::new(std::io::empty()));
            let done = each(run, name, &mut *input);
            run.input = input;
            done
        } else {
            opened(Path::new(name)).and_then(|mut file| each(run, name, &mut file))
        };
        run.each(done)?;
    }
    Ok(())
}

/// The next line with its end, or `None` after the last.
fn line(input: &mut dyn BufRead) -> Done<Option<Vec<u8>>> {
    let mut line = Vec::new();
    input.read_until(b'\n', &mut line).map_err(unread)?;
    Ok((!line.is_empty()).then_some(line))
}

/// Without its end.
fn bare(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\n").unwrap_or(line)
}

/// Every line of `names` without its end.
fn lines(run: &mut Run<'_>, names: &[OsString]) -> Done<Vec<Vec<u8>>> {
    let mut all = Vec::new();
    over(run, names, |_, _, input| {
        while let Some(one) = line(input)? {
            all.push(bare(&one).to_vec());
        }
        Ok(())
    })?;
    Ok(all)
}

pub fn cat(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(args, "nu", "", &[("number", 'n')])?;
    let mut number = 0;
    over(run, &asked.rest, |run, _, input| {
        if asked.has('n') {
            while let Some(one) = line(input)? {
                number += 1;
                write!(
                    run.out,
                    "{}  ",
                    color(run.shown, FAINT, &format!("{number:>6}"))
                )?;
                run.out.write_all(&one)?;
            }
            return Ok(());
        }
        loop {
            let part = match input.fill_buf() {
                Ok(part) => part,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(unread(error)),
            };
            if part.is_empty() {
                return Ok(());
            }
            let taken = part.len();
            run.out.write_all(part)?;
            input.consume(taken);
            // What comes slowly is seen as it comes.
            run.out.flush()?;
        }
    })
}

/// `-20` as `-n 20`.
fn counted(args: &[OsString]) -> Vec<OsString> {
    let short = |word: &OsString| {
        let digits = word.to_str()?.strip_prefix('-')?;
        (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
            .then(|| format!("-n{digits}").into())
    };
    // After `-n` or `-c` it is that one's own value.
    let mut value = false;
    args.iter()
        .map(|word| {
            let of = std::mem::replace(&mut value, word == "-n" || word == "-c");
            short(word).filter(|_| !of).unwrap_or_else(|| word.clone())
        })
        .collect()
}

/// The count of `flag` and the sign before it.
fn count(asked: &ask::Asked, flag: char) -> Done<Option<(char, usize)>> {
    let Some(text) = asked.value(flag) else {
        return Ok(None);
    };
    let (sign, digits) = match text.chars().next() {
        Some(sign @ ('+' | '-')) => (sign, &text[1..]),
        _ => (' ', text),
    };
    let number = digits
        .parse()
        .map_err(|_| Fault::Misused(format!("-{flag} の後は数です: {text}")))?;
    Ok(Some((sign, number)))
}

/// The name above the part of each of several.
fn title(run: &mut Run<'_>, several: bool, first: &mut bool, name: &OsStr) -> Done {
    if several {
        let gap = if std::mem::take(first) { "" } else { "\n" };
        writeln!(
            run.out,
            "{gap}{}",
            color(run.shown, PLACE, &format!("==> {} <==", named(name)))
        )?;
    }
    Ok(())
}

pub fn head(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(
        &counted(args),
        "qv",
        "nc",
        &[("lines", 'n'), ("bytes", 'c')],
    )?;
    let (rows, bytes) = (
        count(&asked, 'n')?.unwrap_or((' ', 10)),
        count(&asked, 'c')?,
    );
    let (several, mut first) = (asked.rest.len() > 1 && !asked.has('q'), true);
    over(run, &asked.rest, |run, name, input| {
        title(run, several, &mut first, name)?;
        if let Some((_, most)) = bytes {
            let mut part = Vec::new();
            input
                .take(most as u64)
                .read_to_end(&mut part)
                .map_err(unread)?;
            return Ok(run.out.write_all(&part)?);
        }
        // `-n -5`: all but the last five.
        let (held, most) = if rows.0 == '-' {
            (rows.1, usize::MAX)
        } else {
            (0, rows.1)
        };
        let mut last = VecDeque::new();
        for _ in 0..most {
            let Some(one) = line(input)? else {
                break;
            };
            last.push_back(one);
            if last.len() > held
                && let Some(one) = last.pop_front()
            {
                run.out.write_all(&one)?;
            }
        }
        Ok(())
    })
}

pub fn tail(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(
        &counted(args),
        "qv",
        "nc",
        &[("lines", 'n'), ("bytes", 'c')],
    )?;
    let (rows, bytes) = (
        count(&asked, 'n')?.unwrap_or((' ', 10)),
        count(&asked, 'c')?,
    );
    let (several, mut first) = (asked.rest.len() > 1 && !asked.has('q'), true);
    over(run, &asked.rest, |run, name, input| {
        title(run, several, &mut first, name)?;
        if let Some((sign, wanted)) = bytes {
            let mut all = Vec::new();
            input.read_to_end(&mut all).map_err(unread)?;
            let from = if sign == '+' {
                wanted.saturating_sub(1).min(all.len())
            } else {
                all.len().saturating_sub(wanted)
            };
            return Ok(run.out.write_all(&all[from..])?);
        }
        if rows.0 == '+' {
            let mut at = 0;
            while let Some(one) = line(input)? {
                at += 1;
                if at >= rows.1 {
                    run.out.write_all(&one)?;
                }
            }
            return Ok(());
        }
        let mut last = VecDeque::new();
        while let Some(one) = line(input)? {
            last.push_back(one);
            if last.len() > rows.1 {
                last.pop_front();
            }
        }
        for one in last {
            run.out.write_all(&one)?;
        }
        Ok(())
    })
}

pub fn wc(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(
        args,
        "lwcm",
        "",
        &[
            ("lines", 'l'),
            ("words", 'w'),
            ("bytes", 'c'),
            ("chars", 'm'),
        ],
    )?;
    let every = !"lwcm".chars().any(|flag| asked.has(flag));
    let kinds: Vec<usize> = [('l', 0), ('w', 1), ('m', 3), ('c', 2)]
        .into_iter()
        .filter(|(flag, _)| asked.has(*flag) || every && *flag != 'm')
        .map(|(_, at)| at)
        .collect();
    let (mut sum, mut found) = ([0u64; 4], Vec::new());
    over(run, &asked.rest, |_, name, input| {
        let mut own = [0u64; 4];
        while let Some(one) = line(input)? {
            own[0] += u64::from(one.ends_with(b"\n"));
            own[1] += one
                .split(u8::is_ascii_whitespace)
                .filter(|word| !word.is_empty())
                .count() as u64;
            own[2] += one.len() as u64;
            own[3] += one.iter().filter(|byte| **byte & 0xc0 != 0x80).count() as u64;
        }
        (0..4).for_each(|at| sum[at] += own[at]);
        found.push((own, name.to_os_string()));
        Ok(())
    })?;
    if found.len() > 1 {
        found.push((sum, "合計".into()));
    }
    let wide = if found.len() > 1 || kinds.len() > 1 {
        sum[2].max(sum[0]).to_string().len()
    } else {
        1
    };
    for (own, name) in found {
        let numbers: Vec<String> = kinds
            .iter()
            .map(|at| format!("{:>wide$}", own[*at]))
            .collect();
        write!(run.out, "{}", numbers.join(" "))?;
        if !asked.rest.is_empty() {
            write!(run.out, " {}", named(&name))?;
        }
        writeln!(run.out)?;
    }
    Ok(())
}

/// The number a text begins with, for `sort -n`.
fn number(text: &str) -> f64 {
    let text = text.trim_start();
    let mut end = 0;
    for (at, ch) in text.char_indices() {
        if !(ch.is_ascii_digit() || ch == '.' || ch == '-' && at == 0) {
            break;
        }
        end = at + 1;
    }
    text[..end].parse().unwrap_or(0.0)
}

pub fn sort(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let long = [
        ("reverse", 'r'),
        ("numeric-sort", 'n'),
        ("unique", 'u'),
        ("ignore-case", 'f'),
        ("key", 'k'),
        ("field-separator", 't'),
    ];
    let asked = ask::read(args, "rnufsb", "kt", &long)?;
    let cut = asked.value('t').map(str::to_string);
    // `-k 2`, `-k 2,3`, `-k 2n`: from a column to one, or to the end.
    let mut keys = Vec::new();
    for key in asked.all('k') {
        let (first, last) = key.split_once(',').unwrap_or((key, ""));
        let digits = |text: &str| {
            text.trim_end_matches(|ch: char| ch.is_ascii_alphabetic())
                .parse::<usize>()
                .ok()
        };
        let from = digits(first)
            .filter(|from| *from > 0)
            .ok_or_else(|| Fault::Misused(format!("-k の後は列の番号です: {key}")))?;
        let to = if last.is_empty() {
            usize::MAX
        } else {
            digits(last).unwrap_or(usize::MAX)
        };
        let signs: String = key.chars().filter(char::is_ascii_alphabetic).collect();
        keys.push((from, to, signs));
    }
    let part = |line: &str, from: usize, to: usize| -> String {
        let columns: Vec<&str> = match &cut {
            Some(cut) => line.split(cut.as_str()).collect(),
            None => line.split_whitespace().collect(),
        };
        let from = (from - 1).min(columns.len());
        columns[from..to.clamp(from, columns.len())].join(cut.as_deref().unwrap_or(" "))
    };
    let plain = |a: &str, b: &str, signs: &str| -> Ordering {
        let has = |sign| signs.contains(sign) || signs.is_empty() && asked.has(sign);
        let order = if has('n') {
            number(a).total_cmp(&number(b))
        } else if has('f') {
            a.to_lowercase().cmp(&b.to_lowercase())
        } else {
            a.cmp(b)
        };
        if has('r') { order.reverse() } else { order }
    };
    let compared = |a: &[u8], b: &[u8]| -> Ordering {
        let (a, b) = (String::from_utf8_lossy(a), String::from_utf8_lossy(b));
        if keys.is_empty() {
            return plain(&a, &b, "");
        }
        keys.iter()
            .map(|(from, to, signs)| plain(&part(&a, *from, *to), &part(&b, *from, *to), signs))
            .find(|order| order.is_ne())
            .unwrap_or(Ordering::Equal)
    };
    let whole = |a: &[u8], b: &[u8]| if asked.has('r') { b.cmp(a) } else { a.cmp(b) };
    let mut all = lines(run, &asked.rest)?;
    if asked.has('u') {
        all.sort_by(|a, b| compared(a, b));
        all.dedup_by(|a, b| compared(a, b).is_eq());
    } else {
        all.sort_by(|a, b| {
            compared(a, b).then_with(|| {
                if asked.has('s') {
                    Ordering::Equal
                } else {
                    whole(a, b)
                }
            })
        });
    }
    for one in all {
        run.out.write_all(&one)?;
        writeln!(run.out)?;
    }
    Ok(())
}

pub fn uniq(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(
        args,
        "cdui",
        "",
        &[
            ("count", 'c'),
            ("repeated", 'd'),
            ("unique", 'u'),
            ("ignore-case", 'i'),
        ],
    )?;
    let all = lines(run, asked.rest.get(..1).unwrap_or(&[]))?;
    let key = |line: &Vec<u8>| {
        if asked.has('i') {
            String::from_utf8_lossy(line).to_lowercase().into_bytes()
        } else {
            line.clone()
        }
    };
    for same in all.chunk_by(|a, b| key(a) == key(b)) {
        if asked.has('d') && same.len() == 1 || asked.has('u') && same.len() > 1 {
            continue;
        }
        if asked.has('c') {
            write!(run.out, "{:>7} ", same.len())?;
        }
        run.out.write_all(&same[0])?;
        writeln!(run.out)?;
    }
    Ok(())
}

pub fn cut(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(
        args,
        "s",
        "fdcb",
        &[
            ("fields", 'f'),
            ("delimiter", 'd'),
            ("characters", 'c'),
            ("bytes", 'b'),
        ],
    )?;
    let by_column = asked.value('f');
    let Some(list) = by_column.or(asked.value('c')).or(asked.value('b')) else {
        return Err(Fault::Misused("-f か -c で、どこを出すかを書きます".into()));
    };
    let mut ranges = Vec::new();
    for part in list.split(',') {
        let (from, to) = part.split_once('-').unwrap_or((part, part));
        let edge = |text: &str, open: usize| {
            if text.is_empty() {
                Some(open)
            } else {
                text.parse().ok()
            }
        };
        match edge(from, 1)
            .zip(edge(to, usize::MAX))
            .filter(|(from, to)| part != "-" && *from > 0 && from <= to)
        {
            Some(range) => ranges.push(range),
            None => {
                return Err(Fault::Misused(format!(
                    "{part} は範囲の書き方ではありません（2、1-3、4- など）"
                )));
            }
        }
    }
    let wanted = |at: usize| {
        ranges
            .iter()
            .any(|(from, to)| (*from..=*to).contains(&(at + 1)))
    };
    let between = asked.value('d').unwrap_or("\t").to_string();
    over(run, &asked.rest, |run, _, input| {
        while let Some(one) = line(input)? {
            let text = String::from_utf8_lossy(bare(&one)).into_owned();
            let kept: String = if by_column.is_none() {
                text.chars()
                    .enumerate()
                    .filter(|(at, _)| wanted(*at))
                    .map(|(_, ch)| ch)
                    .collect()
            } else if text.contains(&between) {
                text.split(&between)
                    .enumerate()
                    .filter(|(at, _)| wanted(*at))
                    .map(|(_, part)| part)
                    .collect::<Vec<_>>()
                    .join(&between)
            } else if asked.has('s') {
                continue;
            } else {
                text
            };
            writeln!(run.out, "{kept}")?;
        }
        Ok(())
    })
}

/// The letters `a-z\n[:digit:]` names, in order.
pub fn letters(text: &str) -> Done<Vec<char>> {
    let (mut out, mut left) = (Vec::new(), text);
    while let Some(ch) = left.chars().next() {
        if let Some((name, rest)) = left
            .strip_prefix("[:")
            .and_then(|rest| rest.split_once(":]"))
        {
            let ranges = class(name)
                .filter(|_| name != "print")
                .ok_or_else(|| Fault::Misused(format!("[:{name}:] は使えません")))?;
            out.extend(ranges.iter().flat_map(|(from, to)| *from..=*to));
            left = rest;
            continue;
        }
        let one = |text: &str| -> Option<(char, usize)> {
            let mut signs = text.chars();
            let ch = signs.next()?;
            if ch != '\\' {
                return Some((ch, ch.len_utf8()));
            }
            let after = signs.next()?;
            let ch = match after {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                '0' => '\0',
                ch => ch,
            };
            Some((ch, 1 + after.len_utf8()))
        };
        let (from, taken) = one(left).unwrap_or((ch, ch.len_utf8()));
        left = &left[taken..];
        let end = left.strip_prefix('-').and_then(one);
        if let Some((to, taken)) = end {
            if to < from {
                return Err(Fault::Misused(format!("{from}-{to} は逆です")));
            }
            out.extend(from..=to);
            left = &left[1 + taken..];
        } else {
            out.push(from);
        }
    }
    Ok(out)
}

pub fn tr(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(
        args,
        "dscC",
        "",
        &[
            ("delete", 'd'),
            ("squeeze-repeats", 's'),
            ("complement", 'c'),
        ],
    )?;
    let sets = asked
        .rest
        .iter()
        .map(|text| letters(&text.to_string_lossy()))
        .collect::<Done<Vec<_>>>()?;
    let (from, to) = match (sets.as_slice(), asked.has('d'), asked.has('s')) {
        ([from], true, _) | ([from], false, true) => (from, None),
        ([from, to], ..) if !to.is_empty() => (from, Some(to)),
        _ => return Err(Fault::Misused("どの文字を何にするかがありません".into())),
    };
    let not = asked.has('c') || asked.has('C');
    let found =
        |ch: char| (from.contains(&ch) != not).then(|| from.iter().position(|one| *one == ch));
    let squeezed = to.unwrap_or(from);
    let mut last = None;
    over(run, &[], |run, _, input| {
        while let Some(one) = line(input)? {
            let mut out = String::with_capacity(one.len());
            for ch in String::from_utf8_lossy(&one).chars() {
                let ch = match (found(ch), to) {
                    (Some(_), _) if asked.has('d') => continue,
                    (Some(at), Some(to)) => to[at.unwrap_or(usize::MAX).min(to.len() - 1)],
                    _ => ch,
                };
                if asked.has('s')
                    && last == Some(ch)
                    && (squeezed.contains(&ch) != (not && to.is_none()))
                {
                    continue;
                }
                last = Some(ch);
                out.push(ch);
            }
            run.out.write_all(out.as_bytes())?;
        }
        Ok(())
    })
}

pub fn tee(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(args, "ai", "", &[("append", 'a')])?;
    let mut files = Vec::new();
    for name in &asked.rest {
        let mut how = fs::OpenOptions::new();
        how.create(true)
            .write(true)
            .append(asked.has('a'))
            .truncate(!asked.has('a'));
        match how.open(name) {
            Ok(file) => files.push((name, file)),
            Err(error) => run.complain(&about(Path::new(name), &error)),
        }
    }
    over(run, &[], |run, _, input| {
        while let Some(one) = line(input)? {
            run.out.write_all(&one)?;
            run.out.flush()?;
            for (name, file) in &mut files {
                file.write_all(&one)
                    .map_err(|error| Fault::Said(about(Path::new(name), &error)))?;
            }
        }
        Ok(())
    })
}

pub fn grep(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let long = [
        ("ignore-case", 'i'),
        ("invert-match", 'v'),
        ("line-number", 'n'),
        ("recursive", 'r'),
        ("files-with-matches", 'l'),
        ("count", 'c'),
        ("only-matching", 'o'),
        ("word-regexp", 'w'),
        ("extended-regexp", 'E'),
        ("fixed-strings", 'F'),
        ("quiet", 'q'),
        ("regexp", 'e'),
        ("after-context", 'A'),
        ("before-context", 'B'),
        ("context", 'C'),
        ("include", 'I'),
        ("no-messages", 's'),
    ];
    let args: Vec<OsString> = args
        .iter()
        .filter(|word| !word.as_encoded_bytes().starts_with(b"--color"))
        .cloned()
        .collect();
    let mut asked = ask::read(&args, "ivnrRlcowxEFGHhqs", "eABCI", &long)?;
    run.trouble = 2;
    let mut words: Vec<String> = asked.all('e').map(str::to_string).collect();
    if words.is_empty() {
        if asked.rest.is_empty() {
            return Err(Fault::Misused("探す言葉がありません".into()));
        }
        words.push(asked.rest.remove(0).to_string_lossy().into_owned());
    }
    let kind = match (asked.has('F'), asked.has('E')) {
        (true, _) => Kind::Fixed,
        (_, true) => Kind::Extended,
        _ => Kind::Basic,
    };
    let patterns = words
        .iter()
        .flat_map(|words| words.split('\n'))
        .map(|word| Pattern::new(word, kind, asked.has('i')).map_err(Fault::Misused))
        .collect::<Done<Vec<_>>>()?;
    let deep = asked.has('r') || asked.has('R');
    let mut names = asked.rest.clone();
    if deep {
        let given = if names.is_empty() {
            vec![OsString::from(".")]
        } else {
            std::mem::take(&mut names)
        };
        let forms: Vec<&str> = asked.all('I').collect();
        for name in given {
            under(run, Path::new(&name), &forms, true, &mut names)?;
        }
        if names.is_empty() {
            run.status = run.status.max(1);
            return Ok(());
        }
    }
    let near = asked.number('C')?.unwrap_or(0);
    let look = Search {
        after: asked.number('A')?.unwrap_or(near),
        before: asked.number('B')?.unwrap_or(near),
        named: asked.has('H') || !asked.has('h') && (names.len() > 1 || deep),
        patterns,
        asked,
    };
    let mut any = false;
    over(run, &names, |run, name, input| {
        any |= look.one(run, name, input)?;
        Ok(())
    })?;
    if !any {
        run.status = run.status.max(1);
    } else if look.asked.has('q') {
        run.status = 0;
    }
    Ok(())
}

/// The files under `path`, by name; what is hidden there is left out unless
/// it was given.
fn under(
    run: &mut Run<'_>,
    path: &Path,
    forms: &[&str],
    given: bool,
    files: &mut Vec<OsString>,
) -> Done {
    let meta = match if given {
        fs::metadata(path)
    } else {
        fs::symlink_metadata(path)
    } {
        Ok(meta) => meta,
        Err(error) => {
            run.complain(&about(path, &error));
            return Ok(());
        }
    };
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    if meta.is_dir() {
        let mut inside: Vec<PathBuf> = match fs::read_dir(path) {
            Ok(entries) => entries
                .filter_map(|entry| Some(entry.ok()?.path()))
                .collect(),
            Err(error) => {
                run.complain(&about(path, &error));
                return Ok(());
            }
        };
        inside.sort();
        for one in inside {
            under(run, &one, forms, false, files)?;
        }
    } else if meta.is_file()
        && (given
            || forms.is_empty()
            || forms
                .iter()
                .any(|form| crate::pattern::glob(form, &name, false)))
    {
        files.push(path.into());
    }
    Ok(())
}

struct Search {
    asked: ask::Asked,
    patterns: Vec<Pattern>,
    after: usize,
    before: usize,
    named: bool,
}

impl Search {
    /// Where the words lie in `text`: each from and to, in order.
    fn places(&self, text: &str) -> Vec<(usize, usize)> {
        let wordy = |ch: Option<char>| ch.is_some_and(|ch| ch.is_alphanumeric() || ch == '_');
        let mut places: Vec<(usize, usize)> = self
            .patterns
            .iter()
            .flat_map(|pattern| pattern.all(text))
            .filter_map(|found| found[0])
            .filter(|(from, to)| {
                let edge =
                    !wordy(text[..*from].chars().next_back()) && !wordy(text[*to..].chars().next());
                (edge || !self.asked.has('w'))
                    && (!self.asked.has('x') || (*from, *to) == (0, text.len()))
            })
            .collect();
        places.sort_unstable();
        places
    }

    fn one(&self, run: &mut Run<'_>, name: &OsStr, input: &mut dyn BufRead) -> Done<bool> {
        let (asked, screen) = (&self.asked, run.shown);
        let has = |flag| asked.has(flag);
        let quiet = has('q') || has('l') || has('c');
        // The lines before the one found, and how many after it are due.
        let mut held: VecDeque<(usize, String)> = VecDeque::new();
        let mut due = 0;
        let (mut number, mut last, mut found) = (0, 0, 0);
        let mut binary = false;
        while let Some(one) = line(input)? {
            number += 1;
            binary |= one.contains(&0);
            let text = String::from_utf8_lossy(bare(&one)).into_owned();
            let places = self.places(&text);
            let hit = places.is_empty() == has('v');
            found += usize::from(hit);
            if hit && (has('q') || has('l')) {
                break;
            }
            if quiet {
                continue;
            }
            if hit && binary {
                writeln!(
                    run.out,
                    "{}: 文字ではないファイルに見つかりました",
                    named(name)
                )?;
                break;
            }
            let mut put = |run: &mut Run<'_>,
                           number: usize,
                           text: &str,
                           places: &[(usize, usize)],
                           hit: bool|
             -> Done {
                if last > 0 && number > last + 1 && self.after + self.before > 0 {
                    writeln!(run.out, "{}", color(screen, FAINT, "--"))?;
                }
                last = number;
                let sign = if hit { ":" } else { "-" };
                let mut before = String::new();
                if self.named {
                    before += &color(screen, PLACE, &named(name));
                    before += &color(screen, FAINT, sign);
                }
                if has('n') {
                    before += &color(screen, FAINT, &format!("{number}{sign}"));
                }
                if has('o') {
                    for (from, to) in places.iter().filter(|(from, to)| to > from) {
                        writeln!(
                            run.out,
                            "{before}{}",
                            color(screen, FOUND, &text[*from..*to])
                        )?;
                    }
                    return Ok(());
                }
                write!(run.out, "{before}")?;
                let mut at = 0;
                for (from, to) in places.iter().filter(|_| screen.is_some() && !has('v')) {
                    if *from >= at {
                        write!(
                            run.out,
                            "{}{}",
                            &text[at..*from],
                            color(screen, FOUND, &text[*from..*to])
                        )?;
                        at = *to;
                    }
                }
                Ok(writeln!(run.out, "{}", &text[at..])?)
            };
            if hit {
                for (number, text) in held.drain(..) {
                    put(run, number, &text, &[], false)?;
                }
                put(run, number, &text, &places, true)?;
                due = self.after;
            } else if due > 0 {
                due -= 1;
                put(run, number, &text, &[], false)?;
            } else if self.before > 0 {
                held.push_back((number, text));
                if held.len() > self.before {
                    held.pop_front();
                }
            }
        }
        if has('c') && !has('q') && !has('l') {
            let before = if self.named {
                format!("{}:", named(name))
            } else {
                String::new()
            };
            writeln!(run.out, "{before}{found}")?;
        }
        if has('l') && !has('q') && found > 0 {
            show::write_name(run.out, screen, name)?;
            writeln!(run.out)?;
        }
        Ok(found > 0)
    }
}

/// Two things to be compared, whole.
fn both(run: &mut Run<'_>, rest: &[OsString]) -> Done<[Vec<u8>; 2]> {
    let [a, b] = rest else {
        return Err(Fault::Misused("比べる物を 2 つ書きます".into()));
    };
    let mut read = |name: &OsString, other: &OsString| -> Done<Vec<u8>> {
        let mut all = Vec::new();
        if name == "-" {
            run.input.read_to_end(&mut all).map_err(unread)?;
            return Ok(all);
        }
        let mut path = PathBuf::from(name);
        // `diff file folder`: the one of that name there.
        if path.is_dir()
            && let Some(name) = Path::new(other).file_name()
        {
            path.push(name);
        }
        opened(&path)?
            .read_to_end(&mut all)
            .map_err(|error| Fault::Said(about(&path, &error)))?;
        Ok(all)
    };
    Ok([read(a, b)?, read(b, a)?])
}

pub fn cmp(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(args, "s", "", &[("silent", 's'), ("quiet", 's')])?;
    run.trouble = 2;
    let [a, b] = both(run, &asked.rest)?;
    if a == b {
        return Ok(());
    }
    run.status = run.status.max(1);
    if asked.has('s') {
        return Ok(());
    }
    let at = a.iter().zip(&b).position(|(a, b)| a != b);
    match at {
        Some(at) => {
            let line = 1 + a[..at].iter().filter(|byte| **byte == b'\n').count();
            writeln!(run.out, "違います: {} バイト目、{line} 行目", at + 1)?;
        }
        None => {
            let short = if a.len() < b.len() {
                &asked.rest[0]
            } else {
                &asked.rest[1]
            };
            writeln!(
                run.out,
                "{} が途中で終わっています（{} バイト）",
                named(short),
                a.len().min(b.len())
            )?;
        }
    }
    Ok(())
}

/// Which lines of `a` stay, which go and which of `b` come: `(' ', a, b)`.
/// The way with the fewest changes, unless that would take too long to find.
pub fn steps<T: PartialEq>(a: &[T], b: &[T]) -> Vec<(char, usize, usize)> {
    const CELLS_MAX: usize = 16 << 20;
    let head = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (n, m) = (a.len() - head - tail, b.len() - head - tail);
    let mut steps: Vec<_> = (0..head).map(|at| (' ', at, at)).collect();
    let (mut i, mut j) = (0, 0);
    if n > 0 && m > 0 && (n + 1) * (m + 1) <= CELLS_MAX {
        // How many lines the rest of both have in common.
        let mut common = vec![0u32; (n + 1) * (m + 1)];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                common[i * (m + 1) + j] = if a[head + i] == b[head + j] {
                    common[(i + 1) * (m + 1) + j + 1] + 1
                } else {
                    common[(i + 1) * (m + 1) + j].max(common[i * (m + 1) + j + 1])
                };
            }
        }
        while i < n && j < m {
            if a[head + i] == b[head + j] {
                steps.push((' ', head + i, head + j));
                (i, j) = (i + 1, j + 1);
            } else if common[(i + 1) * (m + 1) + j] >= common[i * (m + 1) + j + 1] {
                steps.push(('-', head + i, head + j));
                i += 1;
            } else {
                steps.push(('+', head + i, head + j));
                j += 1;
            }
        }
    }
    steps.extend((i..n).map(|i| ('-', head + i, head + j)));
    steps.extend((j..m).map(|j| ('+', head + n, head + j)));
    steps.extend((0..tail).map(|at| (' ', head + n + at, head + m + at)));
    steps
}

pub fn diff(run: &mut Run<'_>, args: &[OsString]) -> Done {
    const NEAR: usize = 3;
    let asked = ask::read(args, "uq", "U", &[("brief", 'q'), ("unified", 'u')])?;
    run.trouble = 2;
    let near = asked.number('U')?.unwrap_or(NEAR);
    let [a, b] = both(run, &asked.rest)?;
    if a == b {
        return Ok(());
    }
    run.status = run.status.max(1);
    let names = [named(&asked.rest[0]), named(&asked.rest[1])];
    if asked.has('q') || a.contains(&0) || b.contains(&0) {
        writeln!(run.out, "{} と {} は違います", names[0], names[1])?;
        return Ok(());
    }
    let lines = |text: &[u8]| -> Vec<Vec<u8>> {
        text.split_inclusive(|byte| *byte == b'\n')
            .map(<[u8]>::to_vec)
            .collect()
    };
    let (a, b) = (lines(&a), lines(&b));
    let steps = steps(&a, &b);
    let screen = run.shown;
    writeln!(
        run.out,
        "{}\n{}",
        color(screen, "1", &format!("--- {}", names[0])),
        color(screen, "1", &format!("+++ {}", names[1]))
    )?;
    let changes: Vec<usize> = (0..steps.len()).filter(|at| steps[*at].0 != ' ').collect();
    for near_ones in changes.chunk_by(|a, b| b - a <= near * 2 + 1) {
        let from = near_ones[0].saturating_sub(near);
        let to = (near_ones[near_ones.len() - 1] + near + 1).min(steps.len());
        let part = &steps[from..to];
        let taken = |sign| part.iter().filter(|step| step.0 != sign).count();
        let place =
            |at: usize, count: usize| format!("{},{count}", if count == 0 { at } else { at + 1 });
        let head = format!(
            "@@ -{} +{} @@",
            place(part[0].1, taken('+')),
            place(part[0].2, taken('-'))
        );
        writeln!(run.out, "{}", color(screen, PLACE, &head))?;
        for (sign, i, j) in part {
            let line = if *sign == '+' { &b[*j] } else { &a[*i] };
            let code = match sign {
                '-' => "31",
                '+' => "32",
                _ => "",
            };
            if screen.is_some() && !code.is_empty() {
                writeln!(
                    run.out,
                    "{}",
                    color(
                        screen,
                        code,
                        &format!("{sign}{}", String::from_utf8_lossy(bare(line)))
                    )
                )?;
            } else {
                write!(run.out, "{sign}")?;
                run.out.write_all(bare(line))?;
                writeln!(run.out)?;
            }
            if !line.ends_with(b"\n") {
                writeln!(run.out, "\\ No newline at end of file")?;
            }
        }
    }
    Ok(())
}
