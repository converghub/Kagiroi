//! What changes files: `cp`, `mv`, `rm`, `mkdir`, `rmdir`, `touch`, `ln`,
//! `chmod`.
use crate::ask;
use crate::run::{Done, Fault, Run, about, named, why};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, FileTimes, Metadata, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

fn said(path: &Path) -> impl Fn(io::Error) -> Fault {
    move |error| Fault::Said(about(path, &error))
}

/// The things to go and where each goes: into a folder that is there, else
/// the one thing to the name given.
fn ways(rest: &[OsString]) -> Done<Vec<(PathBuf, PathBuf)>> {
    let Some((to, from)) = rest.split_last().filter(|(_, from)| !from.is_empty()) else {
        return Err(Fault::Misused("元と先が要ります".into()));
    };
    let to = Path::new(to);
    let into = to.is_dir();
    if !into && from.len() > 1 {
        return Err(Fault::Said(format!(
            "{}: いくつもの物の行き先は、いまあるフォルダーです",
            named(to)
        )));
    }
    from.iter()
        .map(|from| {
            let from = PathBuf::from(from);
            let at = if into {
                match from.components().next_back() {
                    Some(Component::Normal(name)) => to.join(name),
                    // `cp -r .. there`: what it is called is asked for.
                    Some(Component::CurDir | Component::ParentDir) => {
                        let whole = from.canonicalize().map_err(said(&from))?;
                        whole.file_name().map_or(to.into(), |name| to.join(name))
                    }
                    _ => to.into(),
                }
            } else {
                to.into()
            };
            Ok((from, at))
        })
        .collect()
}

fn same(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

struct Copy {
    folders: bool,
    /// Times too; otherwise a copy is as new as it is.
    times: bool,
    leave: bool,
    told: bool,
    /// Links as links.
    links: bool,
}

pub fn cp(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let long = [
        ("recursive", 'r'),
        ("archive", 'a'),
        ("no-clobber", 'n'),
        ("verbose", 'v'),
        ("force", 'f'),
    ];
    let asked = ask::read(args, "rRpafnvdPL", "", &long)?;
    let all = asked.has('a');
    let how = Copy {
        folders: all || asked.has('r') || asked.has('R'),
        times: all || asked.has('p'),
        leave: asked.last('n', "f"),
        told: asked.has('v'),
        links: !asked.has('L')
            && (all || asked.has('r') || asked.has('R') || asked.has('d') || asked.has('P')),
    };
    for (from, to) in ways(&asked.rest)? {
        let done = copied(run, &how, &from, &to);
        run.each(done)?;
    }
    Ok(())
}

fn copied(run: &mut Run<'_>, how: &Copy, from: &Path, to: &Path) -> Done {
    let read = if how.links {
        fs::symlink_metadata(from)
    } else {
        fs::metadata(from)
    };
    let meta = read.map_err(said(from))?;
    let there = fs::metadata(to).ok();
    if there.as_ref().is_some_and(|there| same(&meta, there)) {
        return Err(Fault::Said(format!(
            "{} と {} は同じ物です",
            named(from),
            named(to)
        )));
    }
    if meta.is_dir() {
        if !how.folders {
            return Err(Fault::Said(format!(
                "{}: フォルダーです。中身ごと写すなら -r を付けます",
                named(from)
            )));
        }
        // Into itself it would never end.
        let whole = from.canonicalize().map_err(said(from))?;
        let parent = to
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        if parent
            .canonicalize()
            .is_ok_and(|parent| parent.starts_with(&whole))
        {
            return Err(Fault::Said(format!(
                "{} をその中の {} へは写せません",
                named(from),
                named(to)
            )));
        }
        return folder(run, how, from, to, &meta);
    }
    one(run, how, from, to, &meta)
}

fn folder(run: &mut Run<'_>, how: &Copy, from: &Path, to: &Path, meta: &Metadata) -> Done {
    // What lies in it first: a folder that is copied while it is written to
    // does not grow without end.
    let mut names = Vec::new();
    for entry in fs::read_dir(from).map_err(said(from))? {
        names.push(entry.map_err(said(from))?.file_name());
    }
    names.sort();
    match fs::create_dir(to) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && to.is_dir() => {}
        made => made.map_err(said(to))?,
    }
    told(run, how.told, from, to)?;
    for name in names {
        let (from, to) = (from.join(&name), to.join(&name));
        let done = fs::symlink_metadata(&from)
            .map_err(said(&from))
            .and_then(|meta| {
                // Only a link given by its name may be followed when links are kept.
                if meta.is_dir() {
                    folder(run, how, &from, &to, &meta)
                } else {
                    copied(run, how, &from, &to)
                }
            });
        run.each(done)?;
    }
    kept(how, to, meta)
}

fn one(run: &mut Run<'_>, how: &Copy, from: &Path, to: &Path, meta: &Metadata) -> Done {
    let there = fs::symlink_metadata(to).ok();
    if there.is_some() && how.leave {
        return Ok(());
    }
    if there.as_ref().is_some_and(Metadata::is_dir) {
        return Err(Fault::Said(format!(
            "{}: 同じ名前のフォルダーがあります",
            named(to)
        )));
    }
    if meta.is_symlink() {
        let target = fs::read_link(from).map_err(said(from))?;
        if there.is_some() {
            fs::remove_file(to).map_err(said(to))?;
        }
        symlink(target, to).map_err(said(to))?;
        return told(run, how.told, from, to);
    }
    if !meta.is_file() {
        return Err(Fault::Said(format!(
            "{}: ふつうのファイルではありません",
            named(from)
        )));
    }
    let mut source = File::open(from).map_err(said(from))?;
    let mut target = File::create(to).map_err(said(to))?;
    let mut buffer = vec![0; 256 << 10];
    loop {
        let read = match source.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(said(from)(error)),
        };
        target.write_all(&buffer[..read]).map_err(said(to))?;
    }
    drop(target);
    if there.is_none() || how.times {
        kept(how, to, meta)?;
    }
    told(run, how.told, from, to)
}

/// What the copy has of the thing it is a copy of.
fn kept(how: &Copy, to: &Path, meta: &Metadata) -> Done {
    fs::set_permissions(to, Permissions::from_mode(meta.mode() & 0o7777)).map_err(said(to))?;
    if how.times {
        let mut times = FileTimes::new();
        if let Ok(at) = meta.accessed() {
            times = times.set_accessed(at);
        }
        if let Ok(at) = meta.modified() {
            times = times.set_modified(at);
        }
        File::open(to)
            .and_then(|file| file.set_times(times))
            .map_err(said(to))?;
    }
    Ok(())
}

fn told(run: &mut Run<'_>, told: bool, from: &Path, to: &Path) -> Done {
    if told {
        writeln!(run.out, "{} -> {}", named(from), named(to))?;
    }
    Ok(())
}

pub fn mv(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(
        args,
        "fnv",
        "",
        &[("no-clobber", 'n'), ("verbose", 'v'), ("force", 'f')],
    )?;
    for (from, to) in ways(&asked.rest)? {
        let done = moved(run, &from, &to, asked.last('n', "f"));
        run.each(done)?;
        if asked.has('v') && fs::symlink_metadata(&from).is_err() {
            told(run, true, &from, &to)?;
        }
    }
    Ok(())
}

fn moved(run: &mut Run<'_>, from: &Path, to: &Path, leave: bool) -> Done {
    const OTHER_DISK: i32 = 18;
    let meta = fs::symlink_metadata(from).map_err(said(from))?;
    if let Ok(there) = fs::symlink_metadata(to) {
        if leave {
            return Ok(());
        }
        if same(&meta, &there) && from.canonicalize().ok() == to.canonicalize().ok() {
            return Err(Fault::Said(format!(
                "{} と {} は同じ物です",
                named(from),
                named(to)
            )));
        }
    }
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        // To another disk: a whole copy first, and only then is it gone here.
        Err(error) if error.raw_os_error() == Some(OTHER_DISK) => {
            let how = Copy {
                folders: true,
                times: true,
                leave: false,
                told: false,
                links: true,
            };
            let before = std::mem::take(&mut run.status);
            let done = copied(run, &how, from, to);
            let whole = run.status == 0;
            run.status = run.status.max(before);
            done?;
            if !whole {
                return Err(Fault::Said(format!(
                    "{}: 写しきれなかったので、元はそのままです",
                    named(from)
                )));
            }
            removed(run, from, false)
        }
        Err(error) if error.kind() == io::ErrorKind::InvalidInput => Err(Fault::Said(format!(
            "{} をその中の {} へは移せません",
            named(from),
            named(to)
        ))),
        Err(error) => Err(Fault::Said(format!(
            "{} -> {}: {}",
            named(from),
            named(to),
            why(&error)
        ))),
    }
}

/// Folders that are the system's own places: never what is meant.
const NEVER: [&str; 4] = ["/", "/home", "/tmp", "/workspace"];

pub fn rm(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(
        args,
        "rRfvd",
        "",
        &[("recursive", 'r'), ("force", 'f'), ("verbose", 'v')],
    )?;
    let all = asked.has('r') || asked.has('R');
    if asked.rest.is_empty() && !asked.has('f') {
        return Err(Fault::Misused("何を消すかがありません".into()));
    }
    for name in &asked.rest {
        let path = Path::new(name);
        let done = match fs::symlink_metadata(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound && asked.has('f') => continue,
            Err(error) => Err(Fault::Said(about(path, &error))),
            Ok(meta) if !meta.is_dir() => removed(run, path, asked.has('v')),
            Ok(_) if !all && asked.has('d') => fs::remove_dir(path).map_err(said(path)),
            Ok(_) if !all => Err(Fault::Said(format!(
                "{}: フォルダーです。中身ごと消すなら -r を付けます",
                named(name)
            ))),
            Ok(_) if held(path) => Err(Fault::Said(format!("{}: ここは消せません", named(name)))),
            Ok(_) => removed(run, path, asked.has('v')),
        };
        run.each(done)?;
    }
    Ok(())
}

/// The folder one is in, one of the system's places, or one these lie in.
pub fn held(path: &Path) -> bool {
    let Ok(whole) = path.canonicalize() else {
        return false;
    };
    NEVER
        .iter()
        .map(|never| Path::new(never).canonicalize())
        .chain([std::env::current_dir()])
        .any(|kept| kept.is_ok_and(|kept| kept.starts_with(&whole)))
}

fn removed(run: &mut Run<'_>, path: &Path, told: bool) -> Done {
    let meta = fs::symlink_metadata(path).map_err(said(path))?;
    if meta.is_dir() {
        let mut names = Vec::new();
        for entry in fs::read_dir(path).map_err(said(path))? {
            names.push(entry.map_err(said(path))?.file_name());
        }
        for name in names {
            let done = removed(run, &path.join(name), told);
            run.each(done)?;
        }
        fs::remove_dir(path).map_err(said(path))?;
    } else {
        fs::remove_file(path).map_err(said(path))?;
    }
    if told {
        writeln!(run.out, "消しました: {}", named(path))?;
    }
    Ok(())
}

pub fn mkdir(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(args, "pv", "", &[("parents", 'p'), ("verbose", 'v')])?;
    if asked.rest.is_empty() {
        return Err(Fault::Misused("名前がありません".into()));
    }
    for name in &asked.rest {
        let path = Path::new(name);
        let made = if asked.has('p') {
            fs::create_dir_all(path)
        } else {
            fs::create_dir(path)
        };
        run.each(made.map_err(said(path)))?;
        if asked.has('v') && path.is_dir() {
            writeln!(run.out, "作りました: {}", named(name))?;
        }
    }
    Ok(())
}

pub fn rmdir(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(args, "p", "", &[("parents", 'p')])?;
    if asked.rest.is_empty() {
        return Err(Fault::Misused("名前がありません".into()));
    }
    for name in &asked.rest {
        let path = Path::new(name);
        let above = path
            .ancestors()
            .skip(1)
            .filter(|above| asked.has('p') && !above.as_os_str().is_empty());
        let done = std::iter::once(path)
            .chain(above)
            .try_for_each(|path| fs::remove_dir(path).map_err(said(path)));
        run.each(done)?;
    }
    Ok(())
}

pub fn touch(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(args, "camf", "r", &[("no-create", 'c'), ("reference", 'r')])?;
    if asked.rest.is_empty() {
        return Err(Fault::Misused("ファイルの名前がありません".into()));
    }
    let (read, written) = match asked.value('r') {
        Some(like) => {
            let meta = fs::metadata(like).map_err(said(Path::new(like)))?;
            let now = SystemTime::now();
            (
                meta.accessed().unwrap_or(now),
                meta.modified().unwrap_or(now),
            )
        }
        None => (SystemTime::now(), SystemTime::now()),
    };
    let mut times = FileTimes::new();
    if asked.has('a') || !asked.has('m') {
        times = times.set_accessed(read);
    }
    if asked.has('m') || !asked.has('a') {
        times = times.set_modified(written);
    }
    for name in &asked.rest {
        let path = Path::new(name);
        let file = match File::open(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if asked.has('c') {
                    continue;
                }
                OpenOptions::new().create(true).append(true).open(path)
            }
            opened => opened,
        };
        run.each(
            file.and_then(|file| file.set_times(times))
                .map_err(said(path)),
        )?;
    }
    Ok(())
}

pub fn ln(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(
        args,
        "sfvn",
        "",
        &[("symbolic", 's'), ("force", 'f'), ("verbose", 'v')],
    )?;
    let rest = match asked.rest.as_slice() {
        [one] => vec![one.clone(), OsString::from(".")],
        rest => rest.to_vec(),
    };
    for (from, to) in ways(&rest)? {
        if asked.has('f') && fs::symlink_metadata(&to).is_ok_and(|meta| !meta.is_dir()) {
            fs::remove_file(&to).map_err(said(&to))?;
        }
        let made = if asked.has('s') {
            symlink(&from, &to)
        } else {
            fs::hard_link(&from, &to)
        };
        run.each(made.map_err(said(&to)))?;
        told(run, asked.has('v'), &to, &from)?;
    }
    Ok(())
}

/// The bits `change` (`755`, `u+x`, `go-w,a=r`) makes of `mode`.
pub fn bits(change: &str, mode: u32, folder: bool) -> Option<u32> {
    if change.chars().all(|ch| ch.is_digit(8)) {
        return u32::from_str_radix(change, 8)
            .ok()
            .filter(|bits| *bits <= 0o7777);
    }
    let mut mode = mode & 0o7777;
    for part in change.split(',') {
        let at = part.find(['+', '-', '='])?;
        let (whom, how) = part.split_at(at);
        let mut who = 0;
        for ch in whom.chars() {
            who |= match ch {
                'u' => 0o700,
                'g' => 0o070,
                'o' => 0o007,
                'a' => 0o777,
                _ => return None,
            };
        }
        if whom.is_empty() {
            who = 0o777;
        }
        let mut what = 0;
        for ch in how[1..].chars() {
            what |= match ch {
                'r' => 0o444,
                'w' => 0o222,
                'x' => 0o111,
                'X' if folder || mode & 0o111 != 0 => 0o111,
                'X' => 0,
                _ => return None,
            };
        }
        mode = match how.as_bytes()[0] {
            b'+' => mode | who & what,
            b'-' => mode & !(who & what),
            _ => mode & !who | who & what,
        };
    }
    Some(mode)
}

pub fn chmod(run: &mut Run<'_>, args: &[OsString]) -> Done {
    // `-x` is a change, not an option.
    let (options, rest): (Vec<_>, Vec<_>) = args
        .iter()
        .cloned()
        .partition(|word| word == "-R" || word == "-v");
    let Some((change, things)) = rest.split_first().filter(|(_, things)| !things.is_empty()) else {
        return Err(Fault::Misused("許しと、変える物が要ります".into()));
    };
    let change = change.to_string_lossy().into_owned();
    if bits(&change, 0, false).is_none() {
        return Err(Fault::Misused(format!(
            "{change} は許しの書き方ではありません（755、u+x など）"
        )));
    }
    let mut left: Vec<PathBuf> = things.iter().map(PathBuf::from).rev().collect();
    while let Some(path) = left.pop() {
        let done = fs::metadata(&path).map_err(said(&path)).and_then(|meta| {
            let mode = bits(&change, meta.mode(), meta.is_dir()).unwrap_or(meta.mode());
            fs::set_permissions(&path, Permissions::from_mode(mode)).map_err(said(&path))?;
            if meta.is_dir() && options.iter().any(|word| word == "-R") {
                for entry in fs::read_dir(&path).map_err(said(&path))? {
                    let entry = entry.map_err(said(&path))?.path();
                    if !entry.is_symlink() {
                        left.push(entry);
                    }
                }
            }
            Ok(())
        });
        run.each(done)?;
    }
    Ok(())
}

/// The first of these folders that has a program called `name`.
pub fn program(name: &OsStr) -> Option<PathBuf> {
    let runs = |path: &Path| {
        fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.mode() & 0o111 != 0)
    };
    if name.as_encoded_bytes().contains(&b'/') {
        return Some(PathBuf::from(name)).filter(|path| runs(path));
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|folder| folder.join(name))
        .find(|path| runs(path))
}
