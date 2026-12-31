//! What the desktop's window "ファイル" (`ui::files`) and the keeper of the
//! person's files (`files_keeper.py`) say to each other.
//!
//! A frame is the length of its rest (u32), a letter, the number of the request
//! it is or answers (u32), and fields, each behind its length (u32). Every
//! request is answered: with what was asked for, or with `e` and why not.
//! `Copy`, `Move`, `Throw`, `Restore` and `Destroy` are done one after another
//! and answered with `Done`, which says what became of what, also when they went
//! no further than that.

use alloc::string::String;
use alloc::vec::Vec;
use libos_common::app_net_grant::dawn_run::{digest_hex, slim};

use kagiroi_pkg_format::reach;

const START: &str = include_str!("files_start.py");
const KEEPER: &str = include_str!("files_keeper.py");

/// What the keeper gives up before it hears anything, as the runners are told
/// it: all but the person's files, and among those the folders that are the
/// programs' own.
pub fn given_up() -> String {
    let fs = reach::parse("home:rw").unwrap_or_default();
    reach::Limits { fs, own: None }.for_runner()
}

/// What starts the keeper: the arguments of its start, and what it is handed
/// when it has connected to `socket`. A start has no room for the keeper
/// itself. Its first words are short, give up what is `given_up`, and run
/// nothing but the text whose SHA-256 is among the arguments.
pub fn start(socket: &str, utc_offset_min: i16) -> Result<(Vec<String>, Vec<u8>), String> {
    start_with(&slim(START), socket, utc_offset_min)
}

/// [`start`] with other first words.
pub fn start_with(
    first: &str,
    socket: &str,
    utc_offset_min: i16,
) -> Result<(Vec<String>, Vec<u8>), String> {
    use sha2::{Digest, Sha256};
    let keeper = slim(KEEPER);
    let words = [
        given_up(),
        digest_hex(Sha256::digest(keeper.as_bytes()).into()),
        alloc::format!("{utc_offset_min}"),
    ];
    let args = super::run_job_core::runner_args(first, socket, &words, None, None)?;
    let mut handed = Vec::from((keeper.len() as u32).to_le_bytes());
    handed.extend_from_slice(keeper.as_bytes());
    Ok((args, handed))
}

/// A name or a path as the disk has it: UTF-8 as a rule, and any bytes.
pub type Name = Vec<u8>;

/// No answer is longer: a picture for a whole display.
const FRAME_MAX: usize = 40 * 1024 * 1024;
/// Fields of an entry.
const ENTRY: usize = 5;

/// What the keeper is asked for.
pub enum Ask<'a> {
    /// What lies in a folder: `Entries`, then `End`.
    List(&'a [u8]),
    /// What lies in the bin of the disk that begins at this folder.
    Bin(&'a [u8]),
    /// What below `top` is called so, or has it written in it.
    Search {
        top: &'a [u8],
        words: &'a str,
    },
    /// The files below `top` that were written last: `Entries`, then `End`.
    Newest {
        top: &'a [u8],
        many: usize,
    },
    /// A picture `wide` by `high`: filled, or `whole` within it.
    Picture {
        path: &'a [u8],
        wide: u32,
        high: u32,
        whole: bool,
    },
    /// The first bytes of a text.
    Head {
        path: &'a [u8],
        most: usize,
    },
    /// How much the disk of this folder holds.
    Room(&'a [u8]),
    /// Each `from` gets a copy called `to`, or moves there. A name that is
    /// taken gets a number.
    Copy(&'a [(Name, Name)]),
    Move(&'a [(Name, Name)]),
    /// Into the bin of the disk that begins at `top`.
    Throw {
        top: &'a [u8],
        paths: &'a [Name],
    },
    /// Out of that bin, to where it came from.
    Restore {
        top: &'a [u8],
        keys: &'a [Name],
    },
    /// Out of that bin, for good.
    Destroy {
        top: &'a [u8],
        keys: &'a [Name],
    },
    Rename {
        path: &'a [u8],
        name: &'a str,
    },
    NewFolder {
        folder: &'a [u8],
        name: &'a str,
    },
    /// `Changed` follows, once and again, when something in one of these
    /// folders does. It takes the place of the ones before.
    Watch(&'a [&'a [u8]]),
    /// The request with this number is no longer wanted.
    Stop(u32),
}

impl Ask<'_> {
    /// The request as it is sent.
    pub fn frame(&self, id: u32) -> Vec<u8> {
        let mut out = Frame::new(match self {
            Self::List(_) => b'l',
            Self::Bin(_) => b'g',
            Self::Search { .. } => b's',
            Self::Newest { .. } => b'y',
            Self::Picture { .. } => b't',
            Self::Head { .. } => b'h',
            Self::Room(_) => b'v',
            Self::Copy(_) => b'c',
            Self::Move(_) => b'm',
            Self::Throw { .. } => b'b',
            Self::Restore { .. } => b'r',
            Self::Destroy { .. } => b'k',
            Self::Rename { .. } => b'n',
            Self::NewFolder { .. } => b'f',
            Self::Watch(_) => b'w',
            Self::Stop(_) => b'q',
        });
        match self {
            Self::List(path) | Self::Bin(path) | Self::Room(path) => out.field(path),
            Self::Search { top, words } => {
                out.field(top);
                out.field(words.as_bytes());
            }
            Self::Newest { top, many } => {
                out.field(alloc::format!("{many}").as_bytes());
                out.field(top);
            }
            Self::Picture {
                path,
                wide,
                high,
                whole,
            } => {
                let asked = alloc::format!("{wide} {high} {}", u8::from(*whole));
                out.field(asked.as_bytes());
                out.field(path);
            }
            Self::Head { path, most } => {
                out.field(alloc::format!("{most}").as_bytes());
                out.field(path);
            }
            Self::Copy(pairs) | Self::Move(pairs) => {
                for (from, to) in *pairs {
                    out.field(from);
                    out.field(to);
                }
            }
            Self::Throw { top, paths: names }
            | Self::Restore { top, keys: names }
            | Self::Destroy { top, keys: names } => {
                out.field(top);
                for name in *names {
                    out.field(name);
                }
            }
            Self::Rename { path, name } | Self::NewFolder { folder: path, name } => {
                out.field(path);
                out.field(name.as_bytes());
            }
            Self::Watch(folders) => {
                for folder in *folders {
                    out.field(folder);
                }
            }
            Self::Stop(other) => out.field(alloc::format!("{other}").as_bytes()),
        }
        out.done(id)
    }
}

struct Frame(Vec<u8>);

impl Frame {
    fn new(letter: u8) -> Self {
        Self(Vec::from([0, 0, 0, 0, letter, 0, 0, 0, 0]))
    }

    fn field(&mut self, bytes: &[u8]) {
        self.0
            .extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        self.0.extend_from_slice(bytes);
    }

    fn done(mut self, id: u32) -> Vec<u8> {
        let rest = (self.0.len() - 4) as u32;
        self.0[..4].copy_from_slice(&rest.to_le_bytes());
        self.0[5..9].copy_from_slice(&id.to_le_bytes());
        self.0
    }
}

/// What a thing in a folder is, as far as the disk and its first bytes tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nature {
    Folder,
    File,
    /// A file that begins like a text.
    Text,
    /// A file the system can run.
    Program,
    /// Another name for something, which `Entry::note` tells.
    Link,
    Other,
}

/// A thing in a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub nature: Nature,
    pub bytes: u64,
    /// When it was last written, in milliseconds since 1970.
    pub when_ms: i64,
    /// Of a folder: how many things lie in it.
    pub count: u32,
    pub name: Name,
    /// The folder it lies in, when it is another than the one asked about.
    pub place: Name,
    /// Of what was found by what is written in it: that line. In the bin:
    /// where it came from, and in a second line when it was thrown away.
    pub note: Name,
    /// Of a folder: the last files in it, pictures before others.
    pub held: Vec<Name>,
}

/// What the keeper says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Told {
    Entries(Vec<Entry>),
    /// That was all; or so many more there are, or folders not looked in.
    End {
        more: usize,
    },
    Picture {
        wide: u32,
        high: u32,
        /// Of the file.
        size: (u32, u32),
        /// Red, green, blue and how much of it covers, row by row.
        rgba: Vec<u8>,
    },
    Head(String),
    Room {
        all: u64,
        free: u64,
    },
    Progress {
        bytes: u64,
        of: u64,
        /// Things done, and asked for.
        at: usize,
        many: usize,
        name: Name,
    },
    /// What became of what, and why it went no further, if it did not.
    Done {
        made: Vec<(Name, Name)>,
        why: String,
    },
    Failed(String),
    Changed,
}

/// The bytes that came, until they are whole frames.
#[derive(Default)]
pub struct Heard {
    bytes: Vec<u8>,
    at: usize,
}

/// The other side does not speak as it should.
#[derive(Debug, PartialEq, Eq)]
pub struct Garbled;

impl Heard {
    pub fn push(&mut self, piece: &[u8]) -> Result<(), Garbled> {
        if self.at > 0 && self.at == self.bytes.len() {
            self.bytes.clear();
            self.at = 0;
        }
        self.bytes.try_reserve(piece.len()).map_err(|_| Garbled)?;
        self.bytes.extend_from_slice(piece);
        Ok(())
    }

    /// The next whole answer and the number of what it answers.
    pub fn next(&mut self) -> Result<Option<(u32, Told)>, Garbled> {
        let rest = &self.bytes[self.at..];
        let Some(size) = word(rest, 0) else {
            return Ok(None);
        };
        if !(5..=FRAME_MAX).contains(&size) {
            return Err(Garbled);
        }
        let Some(frame) = rest.get(4..4 + size) else {
            // Room for all of it at once, and none for what was taken.
            let whole = 4 + size;
            if self.at > 0 {
                self.bytes.drain(..self.at);
                self.at = 0;
            }
            let more = whole.saturating_sub(self.bytes.len());
            self.bytes.try_reserve(more).map_err(|_| Garbled)?;
            return Ok(None);
        };
        let id = word(frame, 1).ok_or(Garbled)? as u32;
        let told = told(frame[0], &frame[5..])?;
        self.at += 4 + size;
        Ok(Some((id, told)))
    }
}

fn word(bytes: &[u8], at: usize) -> Option<usize> {
    let four = bytes.get(at..at + 4)?;
    Some(u32::from_le_bytes(four.try_into().ok()?) as usize)
}

fn told(letter: u8, body: &[u8]) -> Result<Told, Garbled> {
    let mut fields: Vec<&[u8]> = Vec::new();
    let mut rest = body;
    while !rest.is_empty() {
        let size = word(rest, 0).ok_or(Garbled)?;
        fields.push(rest.get(4..4 + size).ok_or(Garbled)?);
        rest = &rest[4 + size..];
    }
    let said = |at: usize| -> Result<String, Garbled> {
        let field = fields.get(at).ok_or(Garbled)?;
        Ok(String::from_utf8_lossy(field).into_owned())
    };
    let first = fields.first().copied().unwrap_or_default();
    Ok(match letter {
        b'l' if fields.len() % ENTRY == 0 => Told::Entries(
            fields
                .chunks_exact(ENTRY)
                .map(entry)
                .collect::<Result<_, _>>()?,
        ),
        b'z' => {
            let [more] = numbers(first)?;
            Told::End {
                more: more as usize,
            }
        }
        b't' => {
            let [wide, high, w, h] = numbers(first)?;
            let rgba = fields.get(1).ok_or(Garbled)?;
            if wide.checked_mul(high).and_then(|all| all.checked_mul(4)) != Some(rgba.len() as u64)
            {
                return Err(Garbled);
            }
            let mut held = Vec::new();
            held.try_reserve_exact(rgba.len()).map_err(|_| Garbled)?;
            held.extend_from_slice(rgba);
            Told::Picture {
                wide: wide as u32,
                high: high as u32,
                size: (w as u32, h as u32),
                rgba: held,
            }
        }
        b'h' => Told::Head(said(0)?),
        b'v' => {
            let [all, free] = numbers(first)?;
            Told::Room { all, free }
        }
        b'p' => {
            let [bytes, of, at, many] = numbers(first)?;
            Told::Progress {
                bytes,
                of,
                at: at as usize,
                many: many as usize,
                name: fields.get(1).ok_or(Garbled)?.to_vec(),
            }
        }
        b'd' if fields.len() % 2 == 1 => Told::Done {
            made: fields[1..]
                .chunks_exact(2)
                .map(|pair| (pair[0].to_vec(), pair[1].to_vec()))
                .collect(),
            why: said(0)?,
        },
        b'e' => Told::Failed(said(0)?),
        b'w' => Told::Changed,
        _ => return Err(Garbled),
    })
}

fn numbers<const N: usize>(field: &[u8]) -> Result<[u64; N], Garbled> {
    let mut parts = core::str::from_utf8(field).map_err(|_| Garbled)?.split(' ');
    let mut out = [0; N];
    for one in &mut out {
        *one = parts.next().ok_or(Garbled)?.parse().map_err(|_| Garbled)?;
    }
    parts.next().is_none().then_some(out).ok_or(Garbled)
}

fn entry(fields: &[&[u8]]) -> Result<Entry, Garbled> {
    let head = core::str::from_utf8(fields[0]).map_err(|_| Garbled)?;
    let mut parts = head.split(' ');
    let mut next = || parts.next().ok_or(Garbled);
    let nature = match next()? {
        "d" => Nature::Folder,
        "f" => Nature::File,
        "t" => Nature::Text,
        "x" => Nature::Program,
        "l" => Nature::Link,
        "o" => Nature::Other,
        _ => return Err(Garbled),
    };
    Ok(Entry {
        nature,
        bytes: next()?.parse().map_err(|_| Garbled)?,
        when_ms: next()?.parse().map_err(|_| Garbled)?,
        count: next()?.parse().map_err(|_| Garbled)?,
        name: fields[1].to_vec(),
        place: fields[2].to_vec(),
        note: fields[3].to_vec(),
        held: fields[4]
            .split(|&byte| byte == b'/')
            .filter(|name| !name.is_empty())
            .map(<[u8]>::to_vec)
            .collect(),
    })
}
