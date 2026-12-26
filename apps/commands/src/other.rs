//! The small ones: `seq`, `xargs`, `date`, `which` and what takes a path
//! apart.
use crate::ask;
use crate::files::program;
use crate::run::{Done, Fault, Run, about, named, why};
use crate::show;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn seq(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let numbers = args
        .iter()
        .map(|word| {
            let text = word.to_string_lossy();
            text.parse::<i64>()
                .map_err(|_| Fault::Misused(format!("{text} は整数ではありません")))
        })
        .collect::<Done<Vec<_>>>()?;
    let (from, by, to) = match numbers[..] {
        [to] => (1, 1, to),
        [from, to] => (from, 1, to),
        [from, by, to] if by != 0 => (from, by, to),
        _ => {
            return Err(Fault::Misused(
                "終わりの数が要ります。刻みは 0 以外です".into(),
            ));
        }
    };
    let mut at = from;
    while if by > 0 { at <= to } else { at >= to } {
        writeln!(run.out, "{at}")?;
        let Some(next) = at.checked_add(by) else {
            break;
        };
        at = next;
    }
    Ok(())
}

/// The words of `text` as `xargs` reads them: a quote or `\` keeps blanks.
pub fn words(text: &[u8]) -> Vec<OsString> {
    let (mut words, mut word, mut quote, mut begun) = (Vec::new(), Vec::new(), None, false);
    let mut bytes = text.iter().copied();
    while let Some(byte) = bytes.next() {
        match (quote, byte) {
            (Some(end), byte) if byte == end => quote = None,
            (Some(_), byte) => word.push(byte),
            (None, b'\'' | b'"') => (quote, begun) = (Some(byte), true),
            (None, b'\\') => {
                word.extend(bytes.next());
                begun = true;
            }
            (None, byte) if byte.is_ascii_whitespace() => {
                if std::mem::take(&mut begun) {
                    words.push(OsString::from_vec(std::mem::take(&mut word)));
                }
            }
            (None, byte) => {
                word.push(byte);
                begun = true;
            }
        }
    }
    if begun {
        words.push(OsString::from_vec(word));
    }
    words
}

/// The options stop at the command: those behind it are its own.
fn before_command(args: &[OsString], valued: &str) -> usize {
    let mut at = 0;
    while let Some(word) = args
        .get(at)
        .and_then(|word| word.to_str())
        .filter(|word| word.len() > 1 && word.starts_with('-'))
    {
        at += 1 + usize::from(word.len() == 2 && valued.contains(&word[1..]));
    }
    at.min(args.len())
}

/// Calls `words`; the status it ends with.
fn call(run: &mut Run<'_>, words: &[OsString], also: impl FnOnce(&mut Command)) -> Done<i32> {
    run.out.flush()?;
    let Some(path) = program(&words[0]) else {
        run.complain(&format!("{}: その名前の命令はありません", named(&words[0])));
        return Ok(127);
    };
    let mut command = Command::new(path);
    command.args(&words[1..]);
    also(&mut command);
    match command.status() {
        Ok(status) => Ok(status.code().unwrap_or(128 + status.signal().unwrap_or(0))),
        Err(error) => {
            run.complain(&about(Path::new(&words[0]), &error));
            Ok(126)
        }
    }
}

pub fn xargs(run: &mut Run<'_>, args: &[OsString]) -> Done {
    const TOGETHER: usize = 500;
    let (options, command) = args.split_at(before_command(args, "nI"));
    let asked = ask::read(options, "0r", "nI", &[("null", '0'), ("max-args", 'n')])?;
    let mut input = Vec::new();
    run.input
        .read_to_end(&mut input)
        .map_err(|error| Fault::Said(format!("読めません: {}", why(&error))))?;
    let mut given = if asked.has('0') {
        input
            .split(|byte| *byte == 0)
            .filter(|word| !word.is_empty())
            .map(|word| OsStr::from_bytes(word).into())
            .collect()
    } else if asked.value('I').is_some() {
        input
            .split(|byte| *byte == b'\n')
            .filter(|word| !word.is_empty())
            .map(|word| OsStr::from_bytes(word).into())
            .collect()
    } else {
        words(&input)
    };
    let command = if command.is_empty() {
        vec![OsString::from("echo")]
    } else {
        command.to_vec()
    };
    let mut worst = 0;
    if let Some(sign) = asked.value('I') {
        for word in given {
            let filled: Vec<OsString> = command
                .iter()
                .map(|part| {
                    part.to_string_lossy()
                        .replace(sign, &word.to_string_lossy())
                        .into()
                })
                .collect();
            worst = worst.max(called(run, &filled)?);
        }
    } else {
        let count = asked.number('n')?.unwrap_or(TOGETHER).max(1);
        if given.is_empty() {
            return Ok(());
        }
        while !given.is_empty() {
            let rest = given.split_off(count.min(given.len()));
            let filled: Vec<OsString> = command.iter().cloned().chain(given).collect();
            worst = worst.max(called(run, &filled)?);
            given = rest;
        }
    }
    run.status = run.status.max(worst);
    Ok(())
}

/// `echo` needs no program of its own here.
fn called(run: &mut Run<'_>, words: &[OsString]) -> Done<i32> {
    if words[0] == "echo" {
        let text: Vec<String> = words[1..]
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        writeln!(run.out, "{}", text.join(" "))?;
        return Ok(0);
    }
    let status = call(run, words, |command| {
        command.stdin(std::process::Stdio::null());
    })?;
    // What `xargs` ends with when one it called did not go well.
    Ok(if (1..=125).contains(&status) {
        123
    } else {
        status
    })
}

/// The moment `at` in the `form` of `date`.
pub fn dated(form: &str, at: i64) -> Done<String> {
    const DAYS: [&str; 7] = ["日", "月", "火", "水", "木", "金", "土"];
    let moment = show::moment(at);
    let (mut out, mut letters) = (String::new(), form.chars());
    let zone = |colon: &str| {
        let minutes = moment.ahead.abs() / 60;
        format!(
            "{}{:02}{colon}{:02}",
            if moment.ahead < 0 { '-' } else { '+' },
            minutes / 60,
            minutes % 60
        )
    };
    while let Some(ch) = letters.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        let part = match letters.next() {
            Some('Y') => moment.year.to_string(),
            Some('m') => format!("{:02}", moment.month),
            Some('d') => format!("{:02}", moment.day),
            Some('e') => format!("{:>2}", moment.day),
            Some('H') => format!("{:02}", moment.hour),
            Some('M') => format!("{:02}", moment.minute),
            Some('S') => format!("{:02}", moment.second),
            Some('F') => format!("{}-{:02}-{:02}", moment.year, moment.month, moment.day),
            Some('T') => format!(
                "{:02}:{:02}:{:02}",
                moment.hour, moment.minute, moment.second
            ),
            Some('R') => format!("{:02}:{:02}", moment.hour, moment.minute),
            Some('s') => at.to_string(),
            Some('a' | 'A') => DAYS[moment.weekday].into(),
            Some('u') => (if moment.weekday == 0 {
                7
            } else {
                moment.weekday
            })
            .to_string(),
            Some('z') => zone(""),
            Some('n') => "\n".into(),
            Some('%') => "%".into(),
            other => {
                return Err(Fault::Misused(format!(
                    "%{} は使えません",
                    other.map(String::from).unwrap_or_default()
                )));
            }
        };
        out.push_str(&part);
    }
    Ok(out)
}

pub fn date(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let form = match args {
        [] => "%F (%a) %T %z".to_string(),
        [form] if form.as_encoded_bytes().starts_with(b"+") => {
            form.to_string_lossy()[1..].to_string()
        }
        _ => {
            return Err(Fault::Misused(
                "使えるのは +%Y-%m-%d のような形だけです".into(),
            ));
        }
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64);
    Ok(writeln!(run.out, "{}", dated(&form, now)?)?)
}

pub fn sleep(_: &mut Run<'_>, args: &[OsString]) -> Done {
    let long = |text: &str| {
        let (digits, unit) = match text.chars().last()? {
            's' => (&text[..text.len() - 1], 1.0),
            'm' => (&text[..text.len() - 1], 60.0),
            'h' => (&text[..text.len() - 1], 3600.0),
            _ => (text, 1.0),
        };
        Duration::try_from_secs_f64(digits.parse::<f64>().ok()? * unit).ok()
    };
    match args {
        [text] => std::thread::sleep(long(&text.to_string_lossy()).ok_or_else(|| {
            Fault::Misused(format!(
                "{} は時間ではありません（5、0.5、2m など）",
                named(text)
            ))
        })?),
        _ => return Err(Fault::Misused("何秒待つかがありません".into())),
    }
    Ok(())
}

pub fn which(run: &mut Run<'_>, args: &[OsString]) -> Done {
    for name in args {
        match program(name) {
            Some(path) => {
                show::write_name(run.out, run.shown, path.as_os_str())?;
                writeln!(run.out)?;
            }
            None => run.complain(&format!("{}: その名前の命令はありません", named(name))),
        }
    }
    Ok(())
}

pub fn env(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let anew = args.first().is_some_and(|word| word == "-i");
    let args = &args[usize::from(anew)..];
    let named = |word: &OsString| word.as_encoded_bytes().contains(&b'=');
    let count = args.iter().take_while(|word| named(word)).count();
    let given: Vec<(OsString, OsString)> = args[..count]
        .iter()
        .filter_map(|word| {
            let at = word.as_bytes().iter().position(|byte| *byte == b'=')?;
            Some((
                OsStr::from_bytes(&word.as_bytes()[..at]).into(),
                OsStr::from_bytes(&word.as_bytes()[at + 1..]).into(),
            ))
        })
        .collect();
    if count == args.len() {
        let mut all: Vec<(OsString, OsString)> = if anew {
            Vec::new()
        } else {
            std::env::vars_os().collect()
        };
        all.retain(|(name, _)| given.iter().all(|(other, _)| other != name));
        all.extend(given);
        for (name, value) in all {
            writeln!(
                run.out,
                "{}={}",
                name.to_string_lossy(),
                value.to_string_lossy()
            )?;
        }
        return Ok(());
    }
    let status = call(run, &args[count..], |command| {
        if anew {
            command.env_clear();
        }
        command.envs(given);
    })?;
    run.status = run.status.max(status);
    Ok(())
}

pub fn basename(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let (path, end) = match args {
        [path] => (path, None),
        [path, end] => (path, Some(end.to_string_lossy())),
        _ => return Err(Fault::Misused("場所がありません".into())),
    };
    let name = Path::new(path)
        .file_name()
        .unwrap_or(path)
        .to_string_lossy();
    let short = end
        .and_then(|end| name.strip_suffix(&*end))
        .filter(|short| !short.is_empty());
    Ok(writeln!(run.out, "{}", short.unwrap_or(&name))?)
}

pub fn dirname(run: &mut Run<'_>, args: &[OsString]) -> Done {
    if args.is_empty() {
        return Err(Fault::Misused("場所がありません".into()));
    }
    for path in args {
        let above = match Path::new(path).parent() {
            Some(above) if above.as_os_str().is_empty() => Path::new("."),
            Some(above) => above,
            None => Path::new("/"),
        };
        writeln!(run.out, "{}", above.to_string_lossy())?;
    }
    Ok(())
}

pub fn realpath(run: &mut Run<'_>, args: &[OsString]) -> Done {
    if args.is_empty() {
        return Err(Fault::Misused("場所がありません".into()));
    }
    for path in args.iter().map(PathBuf::from) {
        match path.canonicalize() {
            Ok(whole) => {
                show::write_name(run.out, None, whole.as_os_str())?;
                writeln!(run.out)?;
            }
            Err(error) => run.complain(&about(&path, &error)),
        }
    }
    Ok(())
}

pub fn readlink(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(args, "f", "", &[])?;
    if asked.has('f') {
        return realpath(run, &asked.rest);
    }
    let [name] = &asked.rest[..] else {
        return Err(Fault::Misused("名前を 1 つ書きます".into()));
    };
    let target =
        std::fs::read_link(name).map_err(|error| Fault::Said(about(Path::new(name), &error)))?;
    show::write_name(run.out, None, target.as_os_str())?;
    Ok(writeln!(run.out)?)
}

pub fn uname(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(args, "asrmno", "", &[("all", 'a')])?;
    // The version of the system this comes with.
    let release = env!("CARGO_PKG_VERSION");
    let parts = [
        ('s', "Kagiroi"),
        ('r', release),
        ('m', std::env::consts::ARCH),
    ];
    let plain = !"asrm".chars().any(|flag| asked.has(flag));
    let said: Vec<&str> = parts
        .iter()
        .filter(|(flag, _)| asked.has('a') || asked.has(*flag) || plain && *flag == 's')
        .map(|(_, text)| *text)
        .collect();
    Ok(writeln!(run.out, "{}", said.join(" "))?)
}
