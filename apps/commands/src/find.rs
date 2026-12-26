//! `find`: what lies under a folder and is as asked for.
use crate::pattern::glob;
use crate::run::{Done, Fault, Run, about};
use crate::show;
use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

enum Test {
    Name(String, bool),
    Path(String, bool),
    Kind(char),
    /// More than, less than or just so many of these bytes.
    Size(char, u64, u64),
    /// So many days ago.
    Days(char, i64),
    Newer(i64, i64),
    Empty,
}

enum Deed {
    Print(u8),
    Delete,
    /// With each, or with as many as there are at the end.
    Call(Vec<OsString>, bool),
}

/// A step and whether it is turned round (`!`).
enum Step {
    Test(Test, bool),
    Deed(Deed),
}

/// `+5`, `-5`, `5` with one of `units` behind it.
fn amount(text: &str) -> Option<(char, u64, u64)> {
    let (sign, rest) = match text.chars().next()? {
        sign @ ('+' | '-') => (sign, &text[1..]),
        _ => ('=', text),
    };
    let digits = rest.trim_end_matches(|ch: char| ch.is_ascii_alphabetic());
    let unit = match &rest[digits.len()..] {
        "" => 512,
        "c" => 1,
        "k" => 1 << 10,
        "M" => 1 << 20,
        "G" => 1 << 30,
        _ => return None,
    };
    Some((sign, digits.parse().ok()?, unit))
}

fn compared(sign: char, value: i128, asked: i128) -> bool {
    match sign {
        '+' => value > asked,
        '-' => value < asked,
        _ => value == asked,
    }
}

impl Test {
    fn holds(&self, path: &Path, meta: &Metadata, now: i64) -> bool {
        let last = || {
            path.file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
        };
        match self {
            Self::Name(form, fold) => glob(form, &last(), *fold),
            Self::Path(form, fold) => glob(form, &path.to_string_lossy(), *fold),
            Self::Kind(kind) => match kind {
                'f' => meta.is_file(),
                'd' => meta.is_dir(),
                _ => meta.is_symlink(),
            },
            Self::Size(sign, count, unit) => {
                compared(*sign, meta.len().div_ceil(*unit).into(), (*count).into())
            }
            Self::Days(sign, days) => compared(
                *sign,
                ((now - meta.mtime()).div_euclid(86_400)).into(),
                (*days).into(),
            ),
            Self::Newer(at, part) => (meta.mtime(), meta.mtime_nsec()) > (*at, *part),
            Self::Empty if meta.is_dir() => {
                fs::read_dir(path).is_ok_and(|mut inside| inside.next().is_none())
            }
            Self::Empty => meta.is_file() && meta.len() == 0,
        }
    }
}

struct Look {
    steps: Vec<Step>,
    least: usize,
    most: usize,
    now: i64,
    /// What each `-exec … +` is to be called with.
    gathered: Vec<Vec<OsString>>,
    /// A folder after what is in it.
    after: bool,
}

fn read(args: &[OsString]) -> Done<(Vec<PathBuf>, Look)> {
    let text = |word: &OsString| word.to_string_lossy().into_owned();
    let begins =
        |word: &OsString| word.as_encoded_bytes().starts_with(b"-") || word == "!" || word == "(";
    let split = args.iter().position(begins).unwrap_or(args.len());
    let mut places: Vec<PathBuf> = args[..split].iter().map(PathBuf::from).collect();
    if places.is_empty() {
        places.push(".".into());
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64);
    let mut look = Look {
        steps: Vec::new(),
        least: 0,
        most: usize::MAX,
        now,
        gathered: Vec::new(),
        after: false,
    };
    let (mut words, mut not) = (args[split..].iter(), false);
    while let Some(word) = words.next() {
        let name = text(word);
        let mut value = || {
            words
                .next()
                .ok_or_else(|| Fault::Misused(format!("{name} の後に値がありません")))
        };
        let wrong = |value: &str| Fault::Misused(format!("{name} の後の {value} は使えません"));
        let test = match name.as_str() {
            "!" | "-not" => {
                not = !not;
                continue;
            }
            "-a" | "-and" => continue,
            "-name" | "-iname" => Test::Name(text(value()?), name == "-iname"),
            "-path" | "-ipath" => Test::Path(text(value()?), name == "-ipath"),
            "-type" => match text(value()?).as_str() {
                "f" => Test::Kind('f'),
                "d" => Test::Kind('d'),
                "l" => Test::Kind('l'),
                other => return Err(wrong(other)),
            },
            "-size" => {
                let value = text(value()?);
                let (sign, count, unit) = amount(&value).ok_or_else(|| wrong(&value))?;
                Test::Size(sign, count, unit)
            }
            "-mtime" => {
                let value = text(value()?);
                let (sign, days, _) = amount(&value).ok_or_else(|| wrong(&value))?;
                Test::Days(sign, days as i64)
            }
            "-newer" => {
                let path = PathBuf::from(value()?);
                let meta =
                    fs::metadata(&path).map_err(|error| Fault::Said(about(&path, &error)))?;
                Test::Newer(meta.mtime(), meta.mtime_nsec())
            }
            "-empty" => Test::Empty,
            "-maxdepth" | "-mindepth" => {
                let value = text(value()?);
                let depth = value.parse().map_err(|_| wrong(&value))?;
                *(if name == "-maxdepth" {
                    &mut look.most
                } else {
                    &mut look.least
                }) = depth;
                continue;
            }
            "-depth" => {
                look.after = true;
                continue;
            }
            "-print" => {
                look.steps.push(Step::Deed(Deed::Print(b'\n')));
                continue;
            }
            "-print0" => {
                look.steps.push(Step::Deed(Deed::Print(0)));
                continue;
            }
            "-delete" => {
                look.after = true;
                look.steps.push(Step::Deed(Deed::Delete));
                continue;
            }
            "-exec" => {
                let mut call = Vec::new();
                let together = loop {
                    let word = value()?;
                    if word == ";" {
                        break false;
                    }
                    if word == "+" && call.last().is_some_and(|last| last == "{}") {
                        break true;
                    }
                    call.push(word.clone());
                };
                if call.is_empty() {
                    return Err(Fault::Misused("-exec の後に命令がありません".into()));
                }
                look.steps.push(Step::Deed(Deed::Call(call, together)));
                look.gathered.push(Vec::new());
                continue;
            }
            _ => return Err(Fault::Misused(format!("{name} は使えません"))),
        };
        look.steps.push(Step::Test(test, std::mem::take(&mut not)));
    }
    if not {
        return Err(Fault::Misused("! の後に条件がありません".into()));
    }
    if !look.steps.iter().any(|step| matches!(step, Step::Deed(_))) {
        look.steps.push(Step::Deed(Deed::Print(b'\n')));
    }
    Ok((places, look))
}

/// Calls `words` and whether that went well.
fn called(run: &mut Run<'_>, words: &[OsString]) -> Done<bool> {
    run.out.flush()?;
    let program = crate::files::program(&words[0]).unwrap_or_else(|| PathBuf::from(&words[0]));
    match Command::new(program).args(&words[1..]).status() {
        Ok(status) => Ok(status.success()),
        Err(error) => {
            run.complain(&about(Path::new(&words[0]), &error));
            Ok(false)
        }
    }
}

impl Look {
    fn at(&mut self, run: &mut Run<'_>, path: &Path, depth: usize) -> Done {
        // The place that was given may be a link to a folder only by `/.`.
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) => {
                run.complain(&about(path, &error));
                return Ok(());
            }
        };
        if !self.after && depth >= self.least {
            self.steps(run, path, &meta)?;
        }
        if meta.is_dir() && depth < self.most {
            match fs::read_dir(path) {
                Ok(entries) => {
                    let mut names: Vec<OsString> = entries
                        .filter_map(|entry| Some(entry.ok()?.file_name()))
                        .collect();
                    names.sort();
                    for name in names {
                        self.at(run, &path.join(name), depth + 1)?;
                    }
                }
                Err(error) => run.complain(&about(path, &error)),
            }
        }
        if self.after && depth >= self.least {
            self.steps(run, path, &meta)?;
        }
        Ok(())
    }

    fn steps(&mut self, run: &mut Run<'_>, path: &Path, meta: &Metadata) -> Done {
        let mut calls = 0;
        for step in &self.steps {
            match step {
                Step::Test(test, not) => {
                    if test.holds(path, meta, self.now) == *not {
                        return Ok(());
                    }
                }
                Step::Deed(Deed::Print(end)) => {
                    let screen = run.shown.filter(|_| *end != 0);
                    if let Some(screen) = screen {
                        let folder = path.parent().map(show_folder).unwrap_or_default();
                        let name = show::name(path.file_name().unwrap_or(path.as_os_str()));
                        write!(
                            run.out,
                            "{}{}",
                            show::color(Some(screen), show::FAINT, &folder),
                            show::color(Some(screen), show::color_of(meta), &name)
                        )?;
                    } else {
                        show::write_name(run.out, None, path.as_os_str())?;
                    }
                    run.out.write_all(&[*end])?;
                }
                Step::Deed(Deed::Delete) => {
                    if path == Path::new(".") {
                        continue;
                    }
                    let gone = if meta.is_dir() {
                        fs::remove_dir(path)
                    } else {
                        fs::remove_file(path)
                    };
                    if let Err(error) = gone {
                        run.complain(&about(path, &error));
                        return Ok(());
                    }
                }
                Step::Deed(Deed::Call(words, together)) => {
                    calls += 1;
                    if *together {
                        self.gathered[calls - 1].push(path.into());
                        continue;
                    }
                    let words: Vec<OsString> = words
                        .iter()
                        .map(|word| match word.to_str() {
                            Some(text) if text.contains("{}") => {
                                text.replace("{}", &path.to_string_lossy()).into()
                            }
                            _ => word.clone(),
                        })
                        .collect();
                    if !called(run, &words)? {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }
}

fn show_folder(folder: &Path) -> String {
    let text = show::name(folder.as_os_str());
    if text.is_empty() || text.ends_with('/') {
        text
    } else {
        format!("{text}/")
    }
}

pub fn find(run: &mut Run<'_>, args: &[OsString]) -> Done {
    const TOGETHER: usize = 500;
    let (places, mut look) = read(args)?;
    for place in places {
        look.at(run, &place, 0)?;
    }
    let calls = look.steps.iter().filter_map(|step| match step {
        Step::Deed(Deed::Call(words, together)) => Some((words, *together)),
        _ => None,
    });
    for ((words, _), paths) in calls
        .zip(&look.gathered)
        .filter(|((_, together), _)| *together)
    {
        for paths in paths.chunks(TOGETHER) {
            let words: Vec<OsString> = words[..words.len() - 1]
                .iter()
                .chain(paths)
                .cloned()
                .collect();
            if !called(run, &words)? {
                run.status = run.status.max(1);
            }
        }
    }
    Ok(())
}
