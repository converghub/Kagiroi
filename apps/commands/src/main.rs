//! The basic commands of the terminal (`ls`, `cp`, `grep`…) in one program:
//! it is the command it is called by (`bin/ls` is a link to it), or the one
//! named first (`commands ls -l`).
//!
//! What only a person sees is laid out for the eye (columns, colors, sizes in
//! words); what goes to another program or a file has the usual plain form.
mod ask;
mod files;
mod find;
mod list;
mod other;
mod pattern;
mod run;
mod sed;
mod show;
#[cfg(test)]
mod tests;
mod text;

use run::Run;
use std::ffi::OsString;
use std::io::{BufReader, BufWriter};
use std::path::Path;

/// Each command: its name, what it does and how it is used. Also what the
/// package names (`scripts/kagiroi_update.py`) and what the desktop's
/// terminal offers, natively and in a browser. What a browser has nothing
/// for says why in a fourth column.
const NAMES: &str = include_str!("../names.txt");

fn rows() -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    NAMES.lines().filter_map(|line| {
        let mut parts = line.split('\t');
        Some((parts.next()?, parts.next()?, parts.next()?))
    })
}

/// Why this build does not have the command.
fn absent(name: &str) -> Option<&'static str> {
    let mut parts = NAMES
        .lines()
        .map(|line| line.split('\t'))
        .find(|parts| parts.clone().next() == Some(name))?;
    parts.nth(3).filter(|_| cfg!(feature = "browser"))
}

type Command = fn(&mut Run<'_>, &[OsString]) -> run::Done;

fn command(name: &str) -> Option<Command> {
    Some(match name {
        "ls" => list::ls,
        "tree" => list::tree,
        "du" => list::du,
        "df" => list::df,
        "stat" => list::stat,
        "cp" => files::cp,
        "mv" => files::mv,
        "rm" => files::rm,
        "mkdir" => files::mkdir,
        "rmdir" => files::rmdir,
        "touch" => files::touch,
        "ln" => files::ln,
        "chmod" => files::chmod,
        "find" => find::find,
        "cat" => text::cat,
        "head" => text::head,
        "tail" => text::tail,
        "sort" => text::sort,
        "uniq" => text::uniq,
        "cut" => text::cut,
        "tr" => text::tr,
        "wc" => text::wc,
        "tee" => text::tee,
        "grep" => text::grep,
        "diff" => text::diff,
        "cmp" => text::cmp,
        "sed" => sed::sed,
        "seq" => other::seq,
        "xargs" => other::xargs,
        "date" => other::date,
        "sleep" => other::sleep,
        "which" => other::which,
        "env" => other::env,
        "basename" => other::basename,
        "dirname" => other::dirname,
        "realpath" => other::realpath,
        "readlink" => other::readlink,
        "uname" => other::uname,
        _ => return None,
    })
}

/// Runs one command; its exit status.
fn call(run: &mut Run<'_>, args: &[OsString]) -> i32 {
    let usage = rows().find(|row| row.0 == run.name).map_or("", |row| row.2);
    let done = if args.first().is_some_and(|word| word == "--help") {
        let about = rows().find(|row| row.0 == run.name).map_or("", |row| row.1);
        writeln!(
            run.out,
            "{}: {about}\n使い方: {} {usage}",
            run.name, run.name
        )
        .map_err(Into::into)
    } else {
        command(&run.name).map_or(Ok(()), |command| command(run, args))
    };
    let flushed = run.out.flush();
    match done.and(flushed.map_err(Into::into)) {
        Ok(()) => run.status,
        // Whoever read the output has seen enough.
        Err(run::Fault::Closed) => 141,
        Err(run::Fault::Said(what)) => {
            let _ = writeln!(run.err, "{}: {what}", run.name);
            run.status.max(run.trouble)
        }
        Err(run::Fault::Misused(what)) => {
            let _ = writeln!(
                run.err,
                "{}: {what}\n使い方: {} {usage}",
                run.name, run.name
            );
            2
        }
    }
}

fn main() {
    let mut args: Vec<OsString> = std::env::args_os().collect();
    let base = |word: &OsString| {
        Path::new(word)
            .file_name()
            .map_or(String::new(), |name| name.to_string_lossy().into_owned())
    };
    let mut name = args.first().map(base).unwrap_or_default();
    if command(&name).is_none() {
        // By the program's own name: the command is the first word.
        if args.len() > 1 {
            args.remove(0);
            name = base(&args[0]);
        }
        if command(&name).is_none() {
            for (name, about, _) in rows().filter(|row| absent(row.0).is_none()) {
                println!("{name:<10}{about}");
            }
            std::process::exit(if args.len() > 1 { 127 } else { 0 });
        }
    }
    if let Some(why) = absent(&name) {
        eprintln!("{name}: {why}");
        std::process::exit(1);
    }
    let (stdin, stdout) = (std::io::stdin(), std::io::stdout());
    let input = BufReader::new(stdin.lock());
    let mut out = BufWriter::with_capacity(32 << 10, stdout.lock());
    let mut run = Run {
        name,
        input: Box::new(input),
        out: &mut out,
        err: &mut std::io::stderr(),
        shown: show::shown(),
        status: 0,
        trouble: 1,
    };
    let status = call(&mut run, &args[1..]);
    // Written, or known not to be: nothing is left to try again.
    std::process::exit(status);
}
