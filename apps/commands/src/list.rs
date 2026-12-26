//! What lies where: `ls`, `tree`, `du`, `df`, `stat`.
use crate::ask;
use crate::run::{Done, Fault, Run, about, named};
use crate::show::{self, FAINT, FOLDER, color, color_of, human, when, width};
use std::cmp::Reverse;
use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

struct Thing {
    name: OsString,
    path: PathBuf,
    meta: Metadata,
}

/// What lies in `folder`, by name. One that is gone since is left out.
fn lying(folder: &Path, hidden: bool) -> Done<Vec<Thing>> {
    let failed = |error| Fault::Said(about(folder, &error));
    let mut things = Vec::new();
    for entry in fs::read_dir(folder).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let (name, path) = (entry.file_name(), entry.path());
        if !hidden && name.as_encoded_bytes().starts_with(b".") {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(&path) {
            things.push(Thing { name, path, meta });
        }
    }
    things.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(things)
}

struct Look {
    asked: ask::Asked,
    /// One line for each, with everything about it.
    long: bool,
}

pub fn ls(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let long = [
        ("all", 'a'),
        ("almost-all", 'A'),
        ("human-readable", 'h'),
        ("recursive", 'R'),
        ("reverse", 'r'),
        ("directory", 'd'),
        ("color", 'G'),
    ];
    let args: Vec<OsString> = args
        .iter()
        .filter(|word| !word.as_encoded_bytes().starts_with(b"--color"))
        .cloned()
        .collect();
    let asked = ask::read(&args, "aAlhtSrR1dFGCp", "", &long)?;
    run.trouble = 2;
    let look = Look {
        long: asked.has('l'),
        asked,
    };
    let places = if look.asked.rest.is_empty() {
        vec![OsString::from(".")]
    } else {
        look.asked.rest.clone()
    };
    let (mut files, mut folders) = (Vec::new(), Vec::new());
    for name in places {
        let path = PathBuf::from(&name);
        // A folder behind a link is looked into, except in detail.
        let meta = fs::symlink_metadata(&path).map(|meta| match fs::metadata(&path) {
            Ok(behind) if meta.is_symlink() && !look.long && !look.asked.has('d') => behind,
            _ => meta,
        });
        match meta {
            Ok(meta) if meta.is_dir() && !look.asked.has('d') => folders.push(path),
            Ok(meta) => files.push(Thing { name, path, meta }),
            Err(error) => run.complain(&about(&path, &error)),
        }
    }
    let titled = folders.len() + files.len() > 1 || look.asked.has('R');
    let mut first = files.is_empty();
    if !first {
        written(run, &look, files, false)?;
    }
    folders.sort();
    folders.reverse();
    while let Some(folder) = folders.pop() {
        if !std::mem::take(&mut first) {
            writeln!(run.out)?;
        }
        if titled {
            writeln!(run.out, "{}:", color(run.shown, FOLDER, &named(&folder)))?;
        }
        match lying(&folder, look.asked.has('a') || look.asked.has('A')) {
            Ok(things) => {
                let inside = things.iter().rev().filter(|one| one.meta.is_dir());
                if look.asked.has('R') {
                    folders.extend(inside.map(|one| one.path.clone()));
                }
                written(run, &look, things, true)?;
            }
            Err(fault) => run.each(Err(fault))?,
        }
    }
    Ok(())
}

fn written(run: &mut Run<'_>, look: &Look, mut things: Vec<Thing>, listed: bool) -> Done {
    let asked = &look.asked;
    if asked.last('t', "S") {
        things.sort_by_key(|one| Reverse((one.meta.mtime(), one.meta.mtime_nsec())));
    } else if asked.has('S') {
        things.sort_by_key(|one| Reverse(one.meta.len()));
    }
    if asked.has('r') {
        things.reverse();
    }
    let screen = run.shown;
    let shown = |one: &Thing| {
        let mut text = if screen.is_some() {
            show::name(&one.name)
        } else {
            String::new()
        };
        if one.meta.is_dir() && (screen.is_some() || asked.has('F') || asked.has('p')) {
            text.push('/');
        }
        text
    };
    if look.long {
        let sizes: Vec<String> = things
            .iter()
            .map(
                |one| match (one.meta.is_dir(), screen.is_some() || asked.has('h')) {
                    (true, _) => String::from("-"),
                    (false, true) => human(one.meta.len()),
                    (false, false) => one.meta.len().to_string(),
                },
            )
            .collect();
        let wide = sizes.iter().map(String::len).max().unwrap_or(0);
        for (one, size) in things.iter().zip(&sizes) {
            write!(
                run.out,
                "{}  {size:>wide$}  {}  ",
                color(screen, FAINT, &show::mode(&one.meta)),
                color(screen, FAINT, &when(one.meta.mtime()))
            )?;
            name(run, one, &shown(one))?;
            if one.meta.is_symlink()
                && let Ok(target) = fs::read_link(&one.path)
            {
                write!(run.out, " -> ")?;
                show::write_name(run.out, screen, target.as_os_str())?;
            }
            writeln!(run.out)?;
        }
        if things.is_empty() && listed {
            empty(run)?;
        }
        return Ok(());
    }
    match screen {
        Some(at) if !asked.has('1') => {
            let names: Vec<(usize, String)> = things
                .iter()
                .map(|one| {
                    let text = shown(one);
                    (width(&text), color(screen, color_of(&one.meta), &text))
                })
                .collect();
            if names.is_empty() {
                return if listed { empty(run) } else { Ok(()) };
            }
            Ok(show::columns(run.out, &names, at.cols)?)
        }
        _ => {
            for one in &things {
                name(run, one, &shown(one))?;
                writeln!(run.out)?;
            }
            Ok(())
        }
    }
}

/// The name itself; `text` is it for a person, or only what follows it.
fn name(run: &mut Run<'_>, one: &Thing, text: &str) -> Done {
    if run.shown.is_some() {
        write!(run.out, "{}", color(run.shown, color_of(&one.meta), text))?;
    } else {
        show::write_name(run.out, None, &one.name)?;
        write!(run.out, "{text}")?;
    }
    Ok(())
}

/// A person is told that there is nothing, rather than shown nothing.
fn empty(run: &mut Run<'_>) -> Done {
    if run.shown.is_some() {
        writeln!(run.out, "{}", color(run.shown, FAINT, "（空です）"))?;
    }
    Ok(())
}

pub fn tree(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(args, "ad", "L", &[])?;
    let deep = asked.number('L')?.unwrap_or(usize::MAX);
    let places = if asked.rest.is_empty() {
        vec![OsString::from(".")]
    } else {
        asked.rest.clone()
    };
    let (mut folders, mut files) = (0usize, 0usize);
    for place in &places {
        let path = Path::new(place);
        writeln!(run.out, "{}", color(run.shown, FOLDER, &named(place)))?;
        // What is still to be written: a thing, and the branches before it.
        let mut left: Vec<(Thing, String, bool, usize)> = Vec::new();
        let open = |run: &mut Run<'_>,
                    left: &mut Vec<_>,
                    path: &Path,
                    before: String,
                    depth: usize|
         -> Done {
            if depth > deep {
                return Ok(());
            }
            let things = match lying(path, asked.has('a')) {
                Ok(things) => things,
                Err(fault) => return run.each(Err(fault)),
            };
            let kept = things
                .into_iter()
                .filter(|one| !asked.has('d') || one.meta.is_dir());
            let count = left.len();
            left.extend(kept.map(|one| (one, before.clone(), false, depth)));
            left[count..].reverse();
            if let Some(last) = left.get_mut(count) {
                last.2 = true;
            }
            Ok(())
        };
        open(run, &mut left, path, String::new(), 1)?;
        while let Some((one, before, last, depth)) = left.pop() {
            let (branch, below) = if last {
                ("└── ", "    ")
            } else {
                ("├── ", "│   ")
            };
            write!(
                run.out,
                "{}",
                color(run.shown, FAINT, &format!("{before}{branch}"))
            )?;
            let text = if run.shown.is_some() {
                show::name(&one.name)
            } else {
                String::new()
            };
            name(run, &one, &text)?;
            if one.meta.is_symlink()
                && let Ok(target) = fs::read_link(&one.path)
            {
                write!(run.out, " -> {}", named(target.as_os_str()))?;
            }
            writeln!(run.out)?;
            if one.meta.is_dir() {
                folders += 1;
                open(
                    run,
                    &mut left,
                    &one.path,
                    format!("{before}{below}"),
                    depth + 1,
                )?;
            } else {
                files += 1;
            }
        }
    }
    let text = if asked.has('d') {
        format!("フォルダー {folders}")
    } else {
        format!("フォルダー {folders}、ファイル {files}")
    };
    writeln!(run.out, "\n{}", color(run.shown, FAINT, &text))?;
    Ok(())
}

/// The one place whose files are still there after a restart.
const DISK: &str = "/home";

/// The size of the volume `place` lies on and the room left there, in bytes.
fn room(place: &Path) -> std::io::Result<(u64, u64)> {
    unsafe extern "C" {
        fn statfs(place: *const std::ffi::c_char, room: *mut u64) -> std::ffi::c_int;
    }
    let place = std::ffi::CString::new(place.as_os_str().as_bytes())?;
    // `struct statfs`: its type, the size of a block, the blocks, the free
    // ones. It has 120 bytes.
    let mut told = [0; 16];
    // SAFETY: a string that ends, and more room than is written.
    if unsafe { statfs(place.as_ptr(), told.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let [_, block, all, free, ..] = told;
    Ok((all.saturating_mul(block), free.saturating_mul(block)))
}

pub fn df(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(args, "hkP", "", &[("human-readable", 'h')])?;
    let screen = run.shown;
    let places = if asked.rest.is_empty() {
        vec![OsString::from(DISK)]
    } else {
        asked.rest.clone()
    };
    let written = |size: u64| {
        if asked.has('h') || screen.is_some() {
            human(size)
        } else {
            (size / 1024).to_string()
        }
    };
    if screen.is_none() {
        writeln!(
            run.out,
            "Filesystem 1024-blocks Used Available Capacity Mounted on"
        )?;
    }
    for place in &places {
        let path = PathBuf::from(place);
        let real = match fs::canonicalize(&path) {
            Ok(real) => real,
            Err(error) => {
                run.complain(&about(&path, &error));
                continue;
            }
        };
        if !real.starts_with(DISK) {
            if screen.is_some() {
                show::write_name(run.out, None, place)?;
                writeln!(
                    run.out,
                    "  メモリの上にある。起動し直すと消えるので、残すものは {DISK} に置く"
                )?;
            } else {
                run.complain(&format!("{}: ディスクの上にない", path.display()));
            }
            continue;
        }
        let (all, free) = match room(&real) {
            Ok(room) => room,
            Err(error) => {
                run.complain(&about(&path, &error));
                continue;
            }
        };
        let used = all.saturating_sub(free);
        let percent = (used * 100).div_ceil(all.max(1));
        if let Some(at) = screen {
            let cells = at.cols.saturating_sub(44).clamp(10, 40);
            let full = (used * cells as u64).div_ceil(all.max(1)) as usize;
            let hue = match percent {
                0..80 => "32",
                80..95 => "33",
                _ => "31",
            };
            writeln!(
                run.out,
                "{DISK}  {}{}  空き {} / {}（{percent}% 使用中）",
                color(screen, hue, &"█".repeat(full)),
                color(screen, FAINT, &"░".repeat(cells - full.min(cells))),
                written(free),
                written(all)
            )?;
        } else {
            writeln!(
                run.out,
                "disk {} {} {} {percent}% {DISK}",
                written(all),
                written(used),
                written(free)
            )?;
        }
    }
    Ok(())
}

pub fn du(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(
        args,
        "shakbc",
        "d",
        &[
            ("max-depth", 'd'),
            ("summarize", 's'),
            ("human-readable", 'h'),
        ],
    )?;
    let screen = run.shown;
    // A person sees what lies here, the largest first; a program is given a
    // folder after what is in it, in KiB.
    let deep = match asked.number('d')? {
        Some(deep) => deep,
        None if asked.has('s') => 0,
        None if screen.is_some() => 1,
        None => usize::MAX,
    };
    let places = if asked.rest.is_empty() {
        vec![OsString::from(".")]
    } else {
        asked.rest.clone()
    };
    let mut found: Vec<(u64, PathBuf)> = Vec::new();
    for place in &places {
        let path = PathBuf::from(place);
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                weighed(
                    run,
                    &path,
                    &meta,
                    0,
                    deep,
                    asked.has('a') || screen.is_some(),
                    &mut found,
                )?;
            }
            Err(error) => run.complain(&about(&path, &error)),
        }
    }
    let written = |size: u64| {
        if asked.has('b') {
            size.to_string()
        } else if asked.has('h') || screen.is_some() {
            human(size)
        } else {
            size.div_ceil(1024).to_string()
        }
    };
    let Some(at) = screen else {
        for (size, path) in found {
            write!(run.out, "{}\t", written(size))?;
            show::write_name(run.out, None, path.as_os_str())?;
            writeln!(run.out)?;
        }
        return Ok(());
    };
    found.sort_by_key(|one| Reverse(one.0));
    let most = found.first().map_or(1, |one| one.0.max(1));
    let bar = (at.cols / 4).clamp(4, 24);
    for (size, path) in found {
        let full = ((size as u128 * bar as u128).div_ceil(most as u128) as usize).min(bar);
        writeln!(
            run.out,
            "{:>6}  {}{}  {}",
            written(size),
            color(screen, show::PLACE, &"█".repeat(full)),
            color(screen, FAINT, &"░".repeat(bar - full)),
            named(&path)
        )?;
    }
    Ok(())
}

/// The bytes under `path`, noted for each folder down to `deep`.
fn weighed(
    run: &mut Run<'_>,
    path: &Path,
    meta: &Metadata,
    depth: usize,
    deep: usize,
    files: bool,
    found: &mut Vec<(u64, PathBuf)>,
) -> Done<u64> {
    let mut size = 0;
    if meta.is_dir() {
        match lying(path, true) {
            Ok(things) => {
                for one in things {
                    size += weighed(run, &one.path, &one.meta, depth + 1, deep, files, found)?;
                }
            }
            Err(fault) => run.each(Err(fault))?,
        }
    } else {
        size = meta.len();
    }
    if depth <= deep && (meta.is_dir() || files || depth == 0) {
        found.push((size, path.into()));
    }
    Ok(size)
}

pub fn stat(run: &mut Run<'_>, args: &[OsString]) -> Done {
    let asked = ask::read(args, "L", "", &[])?;
    if asked.rest.is_empty() {
        return Err(Fault::Misused("何を見るかがありません".into()));
    }
    for name in &asked.rest {
        let path = Path::new(name);
        let meta = match if asked.has('L') {
            fs::metadata(path)
        } else {
            fs::symlink_metadata(path)
        } {
            Ok(meta) => meta,
            Err(error) => {
                run.complain(&about(path, &error));
                continue;
            }
        };
        let kind = match (meta.is_dir(), meta.is_symlink(), meta.is_file()) {
            (true, ..) => "フォルダー",
            (_, true, _) => "ほかを指す名前",
            (_, _, true) => "ファイル",
            _ => "特別なファイル",
        };
        let mode = meta.mode() & 0o7777;
        writeln!(
            run.out,
            "{}",
            color(run.shown, color_of(&meta), &named(name))
        )?;
        if meta.is_symlink()
            && let Ok(target) = fs::read_link(path)
        {
            writeln!(run.out, "  指す先: {}", named(target.as_os_str()))?;
        }
        writeln!(
            run.out,
            "  種類: {kind}\n  大きさ: {} バイト（{}）",
            meta.len(),
            human(meta.len())
        )?;
        writeln!(
            run.out,
            "  許し: {} ({mode:04o})  持ち主: {}:{}",
            show::mode(&meta),
            meta.uid(),
            meta.gid()
        )?;
        writeln!(
            run.out,
            "  書いた: {}\n  見た: {}",
            when(meta.mtime()),
            when(meta.atime())
        )?;
        writeln!(
            run.out,
            "  番号: {}  名前の数: {}",
            meta.ino(),
            meta.nlink()
        )?;
    }
    Ok(())
}
