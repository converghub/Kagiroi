//! Terminal interface to the offline, single-process console. All executable
//! bytes stay in the private interpreter. Apart from explicit file selection
//! the application only sees its virtual stdin, stdout and stderr.
use crate::adapter;
use crate::app::{
    CTYPE_BYTES, InputFile, LIMIT, Library, MAX_BUNDLE, MAX_FILE_BYTES, MAX_FILES, MAX_IMAGE,
    MAX_INPUT_BYTES, MAX_LIBRARIES, Output, Result, Selection, Session, Step,
};
use std::fs::{self, File};
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

const DIR: &str = "/usr/share/kagiroi/x64";
const HELP: &str = "kapp [--inspect | --compare | --cached] FILE [--lib PATH]... [--file PATH]... [--ctype LC_CTYPE] [--no-input | --text TEXT] [-- ARG...]\n\
    Linux ELF and Windows console EXE for x86-64. Select every dependency.\n\
    Use --no-input for immediate EOF. Otherwise use --text or finish stdin with Ctrl+D.\n\
    Input limit 64 KiB. Up to 31 literal arguments, 4096 bytes including NULs.\n\
    --file offers a read-only copy as NAME. Linux also accepts /input/NAME.\n\
    Up to 16 files, 1 MiB each and 4 MiB total. Pass their names after --.\n\
    GNU ELF only: --ctype selects the pinned Debian C.utf8 character table.\n\
    Use --compare only for a program you can repeat 12 times.";

fn problem(error: io::Error) -> String {
    error.to_string()
}

fn bounded(reader: impl Read, limit: usize, what: &str) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    reader
        .take((limit + 1) as u64)
        .read_to_end(&mut data)
        .map_err(problem)?;
    if data.len() > limit {
        return Err(format!("{what} exceeds {limit} bytes"));
    }
    Ok(data)
}

fn selected(name: &str) -> PathBuf {
    if name.contains('/') {
        PathBuf::from(name)
    } else {
        Path::new(DIR).join(name)
    }
}

// Avoid following a replacement symlink or waiting on a replacement
// FIFO between the user selection and open. These are O_NOFOLLOW and
// O_NONBLOCK from each target SDK. The guest ABI is Linux on AArch64.
fn selected_file(path: &Path, expected: &fs::Metadata, limit: usize) -> Result<File> {
    #[cfg(unix)]
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "macos")]
    options.custom_flags(0x100 | 0x4);
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    options.custom_flags(0o100000 | 0o4000);
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    options.custom_flags(0o400000 | 0o4000);
    let file = options.open(path).map_err(problem)?;
    let opened = file.metadata().map_err(problem)?;
    #[cfg(unix)]
    if opened.dev() != expected.dev() || opened.ino() != expected.ino() {
        return Err("selected file changed before open".into());
    }
    if !opened.is_file() || opened.len() != expected.len() || opened.len() > limit as u64 {
        return Err("selected file type or size changed before open".into());
    }
    Ok(file)
}

fn image(path: &Path, remaining: usize) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path).map_err(problem)?;
    if !meta.is_file() || meta.len() > MAX_IMAGE as u64 {
        return Err("choose a regular file up to 32 MiB".into());
    }
    bounded(
        selected_file(path, &meta, remaining.min(MAX_IMAGE))?,
        remaining.min(MAX_IMAGE),
        "image",
    )
}

fn random(bytes: &mut [u8]) -> Result<()> {
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(bytes))
        .map_err(problem)
}

fn load(bytes: &[u8], input: &[u8], cached: bool, selection: Selection<'_>) -> Result<Session> {
    let mut seed = [0; 16];
    if bytes.starts_with(b"\x7fELF") {
        random(&mut seed)?;
    }
    Session::load(bytes, input, &seed, cached, selection)
}

struct Sample {
    output: Output,
    kind: &'static str,
    hits: u32,
    nanos: u128,
}

fn sample(bytes: &[u8], input: &[u8], cached: bool, selection: Selection<'_>) -> Result<Sample> {
    let timer = Instant::now();
    let mut session = load(bytes, input, cached, selection)?;
    let kind = session.kind();
    let mut refill = Vec::new();
    while let Step::Random(n) = session.run(&refill)? {
        refill.resize(n, 0);
        random(&mut refill)?;
    }
    let output = session.finish()?;
    Ok(Sample {
        output,
        kind,
        hits: adapter::cache_hits(),
        nanos: timer.elapsed().as_nanos(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Interpreter,
    Cached,
    Keep,
}
impl Choice {
    fn name(self) -> &'static str {
        match self {
            Self::Interpreter => "interpreter",
            Self::Cached => "cached",
            Self::Keep => "unchanged",
        }
    }
}

struct Report {
    choice: Choice,
    plain: [u128; 2],
    cached: [u128; 2],
}

fn is_cached(index: usize) -> bool {
    matches!(index % 4, 1 | 2)
}

fn faster(a: [u128; 2], b: [u128; 2]) -> bool {
    (0..2).all(|i| a[i] * 100 <= b[i] * 95 && a[i] + 250_000 <= b[i])
}

// AB BA, repeated three times. Never turn a different answer, no actual
// decoder reuse, or a speedup in only one direction into a promotion.
fn compare(rows: &[Sample]) -> Result<Report> {
    if rows.len() != 12 {
        return Err("incomplete comparison".into());
    }
    let first = &rows[0];
    let mut times = [[[0u128; 3]; 2]; 2];
    let mut converted = true;
    for (i, row) in rows.iter().enumerate() {
        let cached = is_cached(i);
        if row.kind != first.kind
            || row.output != first.output
            || row.output.status != 0
            || !row.output.unsupported.is_empty()
            || row.output.instructions == 0
            || row.output.api_calls == 0
            || row.hits > row.output.instructions
            || !cached && row.hits != 0
        {
            return Err("dispatch comparison did not reproduce the same successful program".into());
        }
        if cached && row.hits == 0 {
            converted = false;
        }
        times[cached as usize][i / 2 % 2][i / 4] = row.nanos;
    }
    let [plain, cached] = times.map(|orders| {
        orders.map(|mut t| {
            t.sort_unstable();
            t[1]
        })
    });
    let choice = if converted && faster(cached, plain) {
        Choice::Cached
    } else if converted && faster(plain, cached) {
        Choice::Interpreter
    } else {
        Choice::Keep
    };
    Ok(Report {
        choice,
        plain,
        cached,
    })
}

fn run(bytes: &[u8], input: &[u8], mode: &str, selection: Selection<'_>) -> Result<Output> {
    if mode != "--compare" {
        let row = sample(bytes, input, mode == "--cached", selection)?;
        return Ok(row.output);
    }
    let mut rows = Vec::with_capacity(12);
    for i in 0..12 {
        let row = sample(bytes, input, is_cached(i), selection)?;
        rows.push(row);
    }
    let report = compare(&rows)?;
    let selected = if report.choice == Choice::Cached {
        1
    } else {
        0
    };
    let row = rows.swap_remove(selected);
    eprintln!(
        "{} x86-64  |  12 runs  |  {} instructions, {} ABI calls",
        row.kind, row.output.instructions, row.output.api_calls
    );
    eprintln!(
        "interpreter  {}/{} us     cached  {}/{} us",
        report.plain[0] / 1000,
        report.plain[1] / 1000,
        report.cached[0] / 1000,
        report.cached[1] / 1000
    );
    eprintln!(
        "choice for this input: {}  |  cache hits: {}",
        report.choice.name(),
        row.hits
    );
    Ok(row.output)
}

fn program_input(args: &[String], stream: impl Read, interactive: bool) -> Result<Vec<u8>> {
    match args {
        [flag] if flag == "--no-input" => Ok(Vec::new()),
        [flag, text] if flag == "--text" && text.len() <= LIMIT => Ok(text.as_bytes().to_vec()),
        [flag, _] if flag == "--text" => Err("input exceeds 64 KiB".into()),
        [] => {
            if interactive {
                eprintln!("kapp: reading input until Ctrl+D. Use --no-input for immediate EOF.");
            }
            bounded(stream, LIMIT, "input")
        }
        _ => Err(HELP.into()),
    }
}

// Consume the input option first. A literal "--" after --text is input.
// Everything past the separator is a value, including flags such as --lib.
fn split_arguments(options: &[String]) -> Result<(&[String], Vec<&str>)> {
    let count = match options {
        [text, _, ..] if text == "--text" => 2,
        [empty, ..] if empty == "--no-input" => 1,
        _ => 0,
    };
    let (input, tail) = options.split_at(count);
    let values = match tail {
        [] => Vec::new(),
        [sep, values @ ..] if sep == "--" => values.iter().map(String::as_str).collect(),
        _ => return Err(HELP.into()),
    };
    crate::app::check_args(&values)?;
    Ok((input, values))
}

fn command(identity: &str) -> Result<u32> {
    let args = std::env::args_os()
        .skip(1)
        .map(|s| {
            s.into_string()
                .map_err(|_| "arguments must be UTF-8".to_owned())
        })
        .collect::<Result<Vec<_>>>()?;
    if args.is_empty() || args == ["--help"] || args == ["--list"] {
        println!("{HELP}");
        if let Ok(list) = fs::read_to_string(Path::new(DIR).join("index.txt")) {
            print!("{list}");
        }
        return Ok(0);
    }
    if args == ["--version"] {
        println!("{identity}");
        return Ok(0);
    }
    let (mode, rest) = match args.as_slice() {
        [mode, rest @ ..] if matches!(mode.as_str(), "--inspect" | "--compare" | "--cached") => {
            (mode.as_str(), rest)
        }
        _ => ("", args.as_slice()),
    };
    let Some((name, options)) = rest.split_first() else {
        return Err(HELP.into());
    };
    if name.starts_with('-') || name.is_empty() {
        return Err(HELP.into());
    }
    let bytes = image(&selected(name), MAX_BUNDLE)?;
    let mut remaining = MAX_BUNDLE - bytes.len();
    let mut sources = Vec::new();
    let mut options = options;
    while let [flag, path, tail @ ..] = options {
        if flag != "--lib" {
            break;
        }
        if sources.len() >= MAX_LIBRARIES || path.is_empty() || path.starts_with('-') {
            return Err(HELP.into());
        }
        let file = selected(path);
        let name = Path::new(path)
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("invalid library path")?;
        let data = image(&file, remaining)?;
        remaining -= data.len();
        sources.push((name, data));
        options = tail;
    }
    let libraries: Vec<_> = sources
        .iter()
        .map(|(name, data)| Library { name, image: data })
        .collect();
    // This is the only code that turns an input path into a file. A
    // program's own arguments and system calls never enter this loop.
    let mut captures = Vec::new();
    let mut budget = remaining.min(MAX_INPUT_BYTES);
    while let [flag, path, tail @ ..] = options {
        if flag != "--file" {
            break;
        }
        if captures.len() >= MAX_FILES {
            return Err("at most 16 input files".into());
        }
        if path.is_empty() || path.starts_with('-') {
            return Err(HELP.into());
        }
        let path = Path::new(path);
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("invalid input file name")?;
        crate::app::check_file_name(name)?;
        let metadata = fs::symlink_metadata(path).map_err(problem)?;
        let limit = budget.min(MAX_FILE_BYTES);
        if !metadata.is_file() || metadata.len() > limit as u64 {
            return Err("choose a regular input file up to 1 MiB within the 4 MiB input and 64 MiB bundle limits".into());
        }
        let file = selected_file(path, &metadata, limit)?;
        let data = bounded(file, limit, "input file")?;
        budget -= data.len();
        captures.push((name, data));
        options = tail;
    }
    let files: Vec<_> = captures
        .iter()
        .map(|(name, data)| InputFile { name, data })
        .collect();
    let ctype = match options {
        [flag, path, rest @ ..] if flag == "--ctype" => {
            if !bytes.starts_with(b"\x7fELF") || path.is_empty() || path.starts_with('-') {
                return Err("LC_CTYPE requires a GNU ELF and a selected file".into());
            }
            let path = Path::new(path);
            let meta = fs::symlink_metadata(path).map_err(|_| "LC_CTYPE file not available")?;
            if !meta.is_file() || meta.len() != CTYPE_BYTES as u64 {
                return Err("invalid LC_CTYPE file or length".into());
            }
            let bytes = bounded(
                selected_file(path, &meta, CTYPE_BYTES)?,
                CTYPE_BYTES,
                "LC_CTYPE",
            )?;
            options = rest;
            Some(bytes)
        }
        _ => None,
    };
    let (options, arguments) = split_arguments(options)?;
    let selection = Selection {
        libraries: &libraries,
        args: &arguments,
        files: &files,
        ctype: ctype.as_deref(),
    };
    if mode == "--inspect" {
        if !options.is_empty() {
            return Err(HELP.into());
        }
        let session = load(&bytes, &[], false, selection)?;
        println!(
            "{} x86-64  |  {} B  |  entry checked",
            session.kind(),
            bytes.len()
        );
        if !session.unsupported_imports().is_empty() {
            println!("Unsupported imports (execution stops if called):");
            for name in session.unsupported_imports() {
                println!("  {name}");
            }
        }
        return Ok(0);
    }
    let stdin = io::stdin();
    let input = program_input(
        options,
        stdin.lock(),
        options.is_empty() && stdin.is_terminal(),
    )?;
    let output = run(&bytes, &input, mode, selection)?;
    io::stdout()
        .lock()
        .write_all(&output.stdout)
        .map_err(problem)?;
    io::stderr()
        .lock()
        .write_all(&output.stderr)
        .map_err(problem)?;
    if !output.unsupported.is_empty() {
        eprintln!("kapp: unsupported syscalls {:?}", output.unsupported);
    }
    if output.status > 255 {
        eprintln!("kapp: Windows exit status {}", output.status);
    }
    Ok(output.status)
}

pub fn main(identity: &str) -> ExitCode {
    match command(identity) {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(why) => {
            eprintln!("kapp: {why}");
            ExitCode::from(125)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn trial() -> Vec<Sample> {
        (0..12)
            .map(|index| Sample {
                output: Output {
                    instructions: 31,
                    api_calls: 3,
                    stdout: b"ok\0".to_vec(),
                    ..Output::default()
                },
                kind: "ELF64",
                hits: if is_cached(index) { 17 } else { 0 },
                nanos: if is_cached(index) {
                    5_000_000
                } else {
                    10_000_000
                },
            })
            .collect()
    }

    #[test]
    fn literal_arguments_cannot_change_the_runner_or_select_files() {
        let options = ["--text", "--", "--", "--lib", "a b", "", "--", "果物"].map(str::to_owned);
        let (input, values) = split_arguments(&options).unwrap();
        assert_eq!(input, ["--text", "--"]);
        assert_eq!(values, ["--lib", "a b", "", "--", "果物"]);
        assert!(split_arguments(&options[..1]).is_err());
        assert!(split_arguments(&options[3..]).is_err());
        assert_eq!(split_arguments(&options[..2]).unwrap().1.len(), 0);
    }

    #[test]
    fn explicit_input_does_not_consume_the_console() {
        let mut pending = &b"next command\n"[..];
        let none = ["--no-input".to_owned()];
        assert_eq!(program_input(&none, &mut pending, true).unwrap(), b"");
        let text = ["--text".to_owned(), "朝 🌏".to_owned()];
        assert_eq!(
            program_input(&text, &mut pending, true).unwrap(),
            "朝 🌏".as_bytes()
        );
        assert!(program_input(&[none[0].clone(), text[0].clone()], &mut pending, false).is_err());
        assert!(
            program_input(
                &["--text".to_owned(), "a".repeat(LIMIT + 1)],
                &mut pending,
                false
            )
            .is_err()
        );
        assert_eq!(
            program_input(&[], &mut pending, false).unwrap(),
            b"next command\n"
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn orders_must_agree_with_both_absolute_and_relative_improvement() {
        let mut rows = trial();
        assert_eq!(compare(&rows).unwrap().choice, Choice::Cached);
        rows[2].nanos = 14_000_000;
        rows[6].nanos = 13_000_000;
        assert_eq!(compare(&rows).unwrap().choice, Choice::Keep);
        assert!(!faster([1_000_000, 900_000], [1_249_999, 1_200_000]));
        assert!(!faster([9_500_001, 1_000_000], [10_000_000, 1_500_000]));
        assert!(faster([9_500_000, 1_000_000], [10_000_000, 1_250_000]));
        for (idx, row) in rows.iter_mut().enumerate() {
            row.nanos = if is_cached(idx) {
                10_000_000
            } else {
                5_000_000
            };
        }
        assert_eq!(compare(&rows).unwrap().choice, Choice::Interpreter);
        rows[1].hits = 0;
        assert_eq!(compare(&rows).unwrap().choice, Choice::Keep);
    }

    #[test]
    fn mismatched_or_incomplete_runs_cannot_promote() {
        assert!(compare(&trial()[..11]).is_err());
        for problem in 0..9 {
            let mut rows = trial();
            let row = &mut rows[7];
            match problem {
                0 => row.output.stdout[2] = 1,
                1 => row.output.stderr.push(1),
                2 => row.output.status = 1,
                3 => {
                    row.output.unsupported.insert(403);
                }
                4 => row.output.instructions += 1,
                5 => row.output.api_calls += 1,
                6 => row.kind = "PE32+",
                7 => row.hits = 2,
                _ => rows[9].hits = 99,
            }
            assert!(compare(&rows).is_err());
        }
    }

    #[test]
    fn input_is_bounded_before_launch_and_preserves_nul() {
        let data = vec![0; LIMIT + 1];
        assert!(bounded(&data[..], LIMIT, "input").is_err());
        assert_eq!(bounded(&data[1..], LIMIT, "input").unwrap(), data[1..]);
    }
}
