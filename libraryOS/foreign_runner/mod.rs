//! Shared x86-64 console for AArch64 Dawn and a dedicated Web Worker.
//!
//! The ABI sees immutable image bytes, a bounded input, private virtual
//! memory and fresh random bytes. There is no path, descriptor, or other
//! handle from the surrounding OS in the guest register file.

use crate::adapter as cpu;
use std::cell::Cell;
use std::collections::BTreeSet;
use std::marker::PhantomData;
use std::rc::Rc;

mod elf;
mod pe;

pub type Result<T> = std::result::Result<T, String>;
pub const MAX_IMAGE: usize = 32 * 1024 * 1024;
pub const MAX_LIBRARIES: usize = 32;
pub const MAX_NAME: usize = 128;
pub const MAX_BUNDLE: usize = 64 * 1024 * 1024;
pub const LIMIT: usize = 65536;
pub const MAX_FILES: usize = 16;
pub const MAX_FILE_BYTES: usize = 1024 * 1024;
pub const MAX_INPUT_BYTES: usize = 4 * MAX_FILE_BYTES;

// Debian bookworm amd64 libc-bin 2.36-9+deb12u14, C.utf8/LC_CTYPE.
// The locale is an explicitly offered, immutable data file, never an
// environment inherited from the host or a loadable conversion module.
pub const CTYPE_BYTES: usize = 353616;
const CTYPE_SHA256: [u32; 8] = [
    0xe4b5576b, 0x19e40be5, 0x923b0eb8, 0x64750d35, 0x944404bb, 0x0a92aa68, 0xd1a9b961, 0x10c52120,
];

fn check_ctype(data: &[u8]) -> Result<()> {
    check(data.len() == CTYPE_BYTES, "invalid LC_CTYPE size")?;
    let mut state = sha2::consts::H256_256;
    let (blocks, rest) = data.as_chunks::<64>();
    sha2::soft::compress(&mut state, blocks);
    // This fixed length leaves exactly 16 bytes in the final SHA block.
    const {
        assert!(CTYPE_BYTES % 64 == 16);
    }
    let mut tail = [0u8; 64];
    tail[..16].copy_from_slice(rest);
    tail[16] = 0x80;
    tail[56..].copy_from_slice(&((CTYPE_BYTES as u64) * 8).to_be_bytes());
    sha2::soft::compress(&mut state, &[tail]);
    check(state == CTYPE_SHA256, "LC_CTYPE SHA-256 mismatch")
}

#[derive(Clone, Copy, Default)]
pub struct Selection<'a> {
    pub libraries: &'a [Library<'a>],
    pub args: &'a [&'a str],
    pub files: &'a [InputFile<'a>],
    pub ctype: Option<&'a [u8]>,
}
pub const MAX_ARGS: usize = 31;
pub const MAX_ARG_BYTES: usize = 4096;

pub fn check_args(args: &[&str]) -> Result<()> {
    check(args.len() <= MAX_ARGS, "at most 31 arguments")?;
    let mut remaining = MAX_ARG_BYTES;
    for arg in args {
        check(!arg.contains('\0'), "NUL in argument")?;
        check(
            arg.len() < remaining,
            "arguments exceed 4096 bytes including terminators",
        )?;
        remaining -= arg.len() + 1;
    }
    Ok(())
}

/// Only the selected in-memory objects are visible to a program's linker.
/// The basename is an import key, never an OS path.
pub struct Library<'a> {
    pub name: &'a str,
    pub image: &'a [u8],
}

// Names are virtual basenames; no path resolution or permission to see
// siblings of a selected file is ever transferred to the program.
pub struct InputFile<'a> {
    pub name: &'a str,
    pub data: &'a [u8],
}

pub fn check_file_name(name: &str) -> Result<()> {
    check(
        (1..=MAX_NAME).contains(&name.len())
            && !name.starts_with('.')
            && name != "-"
            && !name
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':')),
        "invalid input file name",
    )
}

fn check_files(files: &[InputFile<'_>], remaining: usize) -> Result<()> {
    check(files.len() <= MAX_FILES, "at most 16 input files")?;
    let mut names = BTreeSet::new();
    let mut budget = remaining.min(MAX_INPUT_BYTES);
    for file in files {
        check_file_name(file.name)?;
        check(names.insert(file.name), "duplicate input file name")?;
        check(
            file.data.len() <= MAX_FILE_BYTES,
            "input file exceeds 1 MiB",
        )?;
        budget = budget
            .checked_sub(file.data.len())
            .ok_or("input files exceed 4 MiB or bundle exceeds 64 MiB")?;
    }
    Ok(())
}

fn check_bundle(main: &[u8], libraries: &[Library<'_>]) -> Result<usize> {
    check((64..=MAX_IMAGE).contains(&main.len()), LAYOUT)?;
    check(libraries.len() <= MAX_LIBRARIES, "too many libraries")?;
    let mut remaining = MAX_BUNDLE - main.len();
    let mut names = BTreeSet::new();
    let windows = main.starts_with(b"MZ");
    for lib in libraries {
        check(
            (1..=MAX_NAME).contains(&lib.name.len())
                && lib.name.as_bytes()[0].is_ascii_alphanumeric()
                && lib.name.bytes().all(|ch| {
                    ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-' | b'.' | b'+')
                }),
            "invalid library name",
        )?;
        let name = if windows {
            lib.name.to_ascii_lowercase()
        } else {
            lib.name.to_owned()
        };
        check(names.insert(name), "duplicate library name")?;
        check(
            (64..=MAX_IMAGE).contains(&lib.image.len()) && lib.image.len() <= remaining,
            "libraries and program exceed file bounds",
        )?;
        remaining -= lib.image.len();
    }
    Ok(remaining)
}
const MAX_CALLS: u32 = 200_000;
const CALLS: u64 = 0x7fff_0000_0000;
const PAGE: u64 = 4096;
const LAYOUT: &str = "invalid program size or memory layout";

fn check(ok: bool, why: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(why.into()) }
}

fn page_size(n: u64) -> Result<u64> {
    Ok(n.checked_add(PAGE - 1).ok_or(LAYOUT)? & !(PAGE - 1))
}

fn region(addr: u64, len: u64) -> Result<()> {
    check(addr < CALLS && len <= CALLS - addr, LAYOUT)
}

fn map(base: u64, bytes: u64) -> Result<()> {
    check(
        reserve(base, bytes),
        "mapping overlap or memory limit (128 MiB)",
    )
}

fn reserve(base: u64, bytes: u64) -> bool {
    bytes <= 128 * 1024 * 1024 && cpu::guest_map(base, bytes as usize)
}

fn seal(base: u64, bytes: u64, access: u32) -> Result<()> {
    check(
        matches!(access, 1 | 3 | 5) && (access == 3 || cpu::seal(base, bytes as usize, access)),
        "invalid code permissions",
    )
}

fn read(addr: u64, bytes: &mut [u8]) -> Result<()> {
    region(addr, bytes.len() as u64)?;
    check(bytes.is_empty() || cpu::read(addr, bytes), "invalid read")
}

fn write(addr: u64, bytes: &[u8]) -> Result<()> {
    region(addr, bytes.len() as u64)?;
    check(bytes.is_empty() || cpu::write(addr, bytes), "invalid write")
}

fn qword(addr: u64) -> Result<u64> {
    let mut bytes = [0; 8];
    read(addr, &mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

fn store(addr: u64, value: u64) -> Result<()> {
    write(addr, &value.to_le_bytes())
}

fn pointer(index: usize) -> Result<u64> {
    let value = cpu::reg(index);
    region(value, 0)?;
    Ok(value)
}

#[derive(Clone, Copy)]
struct Image<'a>(&'a [u8]);

impl<'a> Image<'a> {
    fn bytes(self, p: u64, n: u64) -> Result<&'a [u8]> {
        let end = p.checked_add(n).ok_or(LAYOUT)?;
        check(end <= self.0.len() as u64, LAYOUT)?;
        Ok(&self.0[p as usize..end as usize])
    }
    fn u16(self, p: u64) -> Result<u16> {
        Ok(u16::from_le_bytes(self.bytes(p, 2)?.try_into().unwrap()))
    }
    fn u32(self, p: u64) -> Result<u64> {
        Ok(u32::from_le_bytes(self.bytes(p, 4)?.try_into().unwrap()) as u64)
    }
    fn u64(self, p: u64) -> Result<u64> {
        Ok(u64::from_le_bytes(self.bytes(p, 8)?.try_into().unwrap()))
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Output {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub status: u32,
    pub instructions: u32,
    pub api_calls: u32,
    pub unsupported: BTreeSet<u32>,
}

#[derive(Default)]
struct Console {
    input: Vec<u8>,
    cursor: usize,
    output: Output,
}

impl Console {
    fn transfer(&mut self, sending: bool, fd: u32, addr: u64, count: u64) -> Result<u64> {
        let out = &mut self.output;
        match (sending, fd) {
            (false, 0) => {
                let n = count.min((self.input.len() - self.cursor) as u64) as usize;
                write(addr, &self.input[self.cursor..self.cursor + n])?;
                self.cursor += n;
                Ok(n as u64)
            }
            (true, 1 | 2) => {
                check(
                    count <= (LIMIT - out.stdout.len() - out.stderr.len()) as u64,
                    "output exceeds 64 KiB",
                )?;
                let bytes = if fd == 1 {
                    &mut out.stdout
                } else {
                    &mut out.stderr
                };
                let start = bytes.len();
                bytes.resize(start + count as usize, 0);
                read(addr, &mut bytes[start..])?;
                Ok(count)
            }
            _ => Err("only standard input, output and error are available".into()),
        }
    }
}

enum Abi {
    Linux(elf::Linux),
    Windows(pe::Windows),
}

enum Action {
    Return(u64),
    Exit(u32),
    Random(u64, usize),
}

pub enum Step {
    Exit,
    Random(usize),
}

thread_local! {
    static IN_USE: Cell<bool> = const { Cell::new(false) };
}

struct Lease(PhantomData<Rc<()>>);
impl Lease {
    fn acquire() -> Result<Self> {
        check(
            !IN_USE.with(|busy| busy.replace(true)),
            "a program is already running",
        )?;
        Ok(Self(PhantomData))
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        IN_USE.with(|busy| busy.set(false));
    }
}

// A session is bound to its thread's private CPU. Never share a machine,
// decoder state or output with a subsequent launch.
pub struct Session {
    abi: Abi,
    io: Console,
    waiting: Option<(u64, usize)>,
    ended: bool,
    _lease: Lease,
}

impl Session {
    pub fn load(
        image: &[u8],
        input: &[u8],
        seed: &[u8; 16],
        cached: bool,
        selection: Selection<'_>,
    ) -> Result<Self> {
        let Selection {
            libraries,
            args,
            files,
            ctype,
        } = selection;
        check_args(args)?;
        let mut remaining = check_bundle(image, libraries)?;
        if let Some(data) = ctype {
            check(image.starts_with(b"\x7fELF"), "LC_CTYPE requires a GNU ELF")?;
            check_ctype(data)?;
            remaining = remaining
                .checked_sub(data.len())
                .ok_or("LC_CTYPE exceeds bundle limit")?;
        }
        check_files(files, remaining)?;
        check(input.len() <= LIMIT, "input exceeds 64 KiB")?;
        let lease = Lease::acquire()?;
        cpu::reset();
        if cached {
            cpu::enable_cache();
        }
        let abi = if image.starts_with(b"\x7fELF") {
            Abi::Linux(elf::load(
                Image(image),
                seed,
                libraries,
                args,
                files,
                ctype,
            )?)
        } else if image.starts_with(b"MZ") {
            Abi::Windows(pe::load(Image(image), libraries, args, files)?)
        } else {
            return Err("choose x86-64 Linux ELF or Windows PE32+".into());
        };
        check(
            cpu::entry_ok(),
            "invalid x86-64 entry instruction or branch",
        )?;
        Ok(Self {
            abi,
            io: Console {
                input: input.to_vec(),
                ..Console::default()
            },
            waiting: None,
            ended: false,
            _lease: lease,
        })
    }

    pub fn kind(&self) -> &'static str {
        match self.abi {
            Abi::Linux(_) => "ELF64",
            Abi::Windows(_) => "PE32+",
        }
    }

    // Resolved to explicit stop points. Loading an image and running one
    // input do not establish that all imported APIs can be used.
    pub fn unsupported_imports(&self) -> &[String] {
        match &self.abi {
            Abi::Linux(_) => &[],
            Abi::Windows(windows) => windows.unsupported_imports(),
        }
    }

    pub fn run(&mut self, random: &[u8]) -> Result<Step> {
        check(!self.ended, "program has ended")?;
        if let Some((ptr, n)) = self.waiting.take() {
            check(random.len() == n, "incomplete random data")?;
            write(ptr, random)?;
            // Linux getrandom returns a byte count. Windows rand_s fills
            // exactly one u32 and returns an errno_t (zero on success).
            cpu::set_reg(
                0,
                match self.abi {
                    Abi::Linux(_) => n as u64,
                    Abi::Windows(_) => 0,
                },
            );
        } else {
            check(random.is_empty(), "unexpected random data")?;
        }
        while self.io.output.api_calls < MAX_CALLS {
            self.io.output.api_calls += 1;
            let action = match (cpu::resume(), &mut self.abi) {
                (1, Abi::Linux(abi)) => abi.invoke(&mut self.io)?,
                (2, Abi::Linux(abi)) => abi.return_from_hook()?,
                (2, Abi::Windows(abi)) => abi.invoke(&mut self.io)?,
                (3, _) => return Err("instruction limit (50 million)".into()),
                (4, _) => return Err(cpu::error()),
                _ => return Err("ABI is not supported".into()),
            };
            match action {
                Action::Return(n) => cpu::set_reg(0, n),
                Action::Exit(status) => {
                    self.io.output.status = status;
                    self.io.output.instructions = cpu::instructions();
                    self.ended = true;
                    return Ok(Step::Exit);
                }
                Action::Random(ptr, n) => {
                    if matches!(self.abi, Abi::Windows(_)) {
                        check(n == 4, "invalid rand_s request")?;
                    }
                    self.waiting = Some((ptr, n));
                    return Ok(Step::Random(n));
                }
            }
        }
        Err("ABI call limit (200000)".into())
    }

    pub fn finish(self) -> Result<Output> {
        check(self.ended, "missing exit status")?;
        Ok(self.io.output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependencies_are_bounded_named_data_without_directory_search() {
        static IMAGE: [u8; 64] = [0; 64];
        fn lib(name: &str) -> Library<'_> {
            Library {
                name,
                image: &IMAGE,
            }
        }
        let mut pe = IMAGE;
        pe[..2].copy_from_slice(b"MZ");
        for bad in [
            "",
            "c:x.dll",
            "C:\\x.dll",
            "..",
            ".",
            "../x",
            "bad\0.dll",
            "/foo",
            "🔑.dll",
            &"a".repeat(MAX_NAME + 1),
        ] {
            assert!(check_bundle(&IMAGE, &[lib(bad)]).is_err());
        }
        check_bundle(&IMAGE, &[lib("libstdc++.so.6"), lib("Other"), lib("other")]).unwrap();
        assert!(check_bundle(&pe, &[lib("test.DLL"), lib("TEST.dll")]).is_err());
        assert!(check_bundle(&IMAGE, &[lib("a"), lib("a")]).is_err());
        assert!(
            check_bundle(
                &IMAGE,
                &[Library {
                    name: "short",
                    image: &IMAGE[..63]
                }]
            )
            .is_err()
        );
        let names: Vec<_> = (0..=MAX_LIBRARIES).map(|n| format!("lib{n}.so")).collect();
        let libs: Vec<_> = names
            .iter()
            .map(|s| Library {
                name: s,
                image: &IMAGE,
            })
            .collect();
        check_bundle(&IMAGE, &libs[..MAX_LIBRARIES]).unwrap();
        assert!(check_bundle(&IMAGE, &libs).is_err());
    }

    #[test]
    fn explicitly_selected_inputs_are_read_only_and_bounded() {
        for name in [
            "", "-", "..", ".private", "\\bad", "a/b", "X:y", "bad\n", "\u{0080}", "/input/a",
        ] {
            assert!(check_file_name(name).is_err());
        }
        let short = "朝".repeat(42);
        check_file_name(&format!("{short} a")).unwrap();
        assert!(check_file_name(&format!("{short} ab")).is_err());
        let data = vec![0; MAX_FILE_BYTES + 1];
        let names: Vec<_> = (0..17).map(|i| format!("図 {i}")).collect();
        let mut files: Vec<_> = names
            .iter()
            .map(|name| InputFile { name, data: &[] })
            .collect();
        check_files(&files[..16], 0).unwrap();
        assert!(check_files(&files, MAX_BUNDLE).is_err());
        files[0].data = &data;
        assert!(check_files(&files[..1], MAX_BUNDLE).is_err());
        for file in &mut files[..5] {
            file.data = &data[..MAX_FILE_BYTES];
        }
        check_files(&files[..4], MAX_INPUT_BYTES).unwrap();
        assert!(check_files(&files[..4], MAX_INPUT_BYTES - 1).is_err());
        assert!(check_files(&files[..5], MAX_BUNDLE).is_err());
        files[1].name = &names[0];
        assert!(check_files(&files[..2], MAX_BUNDLE).is_err());
    }

    #[test]
    fn locale_data_must_match_the_exact_selection() {
        assert!(check_ctype(&[]).is_err());
        assert!(check_ctype(&vec![0; CTYPE_BYTES]).is_err());
        let mut bytes = vec![0x80; CTYPE_BYTES + 1];
        assert!(check_ctype(&bytes).is_err());
        bytes.truncate(CTYPE_BYTES - 1);
        assert!(check_ctype(&bytes).is_err());
    }

    #[test]
    fn arguments_are_bounded_by_count_and_encoded_size() {
        check_args(&[""; 31]).unwrap();
        assert!(check_args(&[""; 32]).is_err());
        check_args(&["", &"字".repeat(1364), "x"]).unwrap();
        assert!(check_args(&["", &"字".repeat(1364), "xx"]).is_err());
        assert!(check_args(&["a\0b"]).is_err());
        let mut pe = [0; 64];
        pe[..2].copy_from_slice(b"MZ");
        assert!(
            matches!(Session::load(&pe, &[], &[0;16], false, Selection{args:&[""],files:&[InputFile{name:"a",data:&[]}],ctype:Some(&[]),..Selection::default()}), Err(why) if why.contains("LC_CTYPE requires a GNU ELF"))
        );
    }

    #[test]
    fn private_cpus_are_exclusive_and_a_failed_load_releases_one() {
        let lease = Lease::acquire().unwrap();
        assert!(Lease::acquire().is_err());
        drop(lease);
        assert!(Session::load(&[0; 64], &[], &[0; 16], false, Selection::default()).is_err());
        assert!(Lease::acquire().is_ok());
    }

    #[test]
    fn segment_and_pointer_lengths_do_not_wrap() {
        let image = Image(&[0; 128]);
        assert!(image.u64(121).is_err());
        assert!(image.u32(u64::MAX).is_err());
        assert!(image.bytes(127, u64::MAX).is_err());
        assert!(page_size(u64::MAX).is_err());
        assert!(region(CALLS, 0).is_err());
        assert!(region(1, u64::MAX).is_err());
        assert!(region(CALLS - 1, 1).is_ok());
    }

    #[test]
    fn stdout_and_stderr_share_capacity_and_input_ends_once() {
        let _lease = Lease::acquire().unwrap();
        cpu::reset();
        map(PAGE, LIMIT as u64).unwrap();
        let mut io = Console {
            input: vec![0xf0, 0x9f, 0x8d, 0x8a],
            ..Console::default()
        };
        assert_eq!(io.transfer(false, 0, PAGE, 2).unwrap(), 2);
        assert_eq!(io.transfer(false, 0, PAGE + 2, LIMIT as u64).unwrap(), 2);
        assert_eq!(io.transfer(false, 0, PAGE, LIMIT as u64).unwrap(), 0);
        assert!(io.transfer(false, 1, PAGE, 4).is_err());
        assert!(io.transfer(true, 0, PAGE, 4).is_err());
        assert_eq!(io.transfer(true, 1, PAGE, 4).unwrap(), 4);
        assert_eq!(io.output.stdout, "🍊".as_bytes());
        io.transfer(true, 2, PAGE, LIMIT as u64 - 4).unwrap();
        assert!(io.transfer(true, 1, PAGE, 1).is_err());
        assert!(io.transfer(true, 2, PAGE, 1).is_err());
        assert!(io.transfer(true, 2, PAGE, u64::MAX).is_err());
    }
}
