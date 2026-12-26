//! The list of a person's documents and where each one's text lies. Pure.
//!
//! StorageOS keeps named files and only their digests as names, so a name
//! that is not written down somewhere cannot be found again. One file, the
//! index, holds every document's title, version and the content files its
//! text is kept in. The content files have fixed names (`note.c.000` and
//! on) and are used again, because StorageOS never forgets a name.
//!
//! A save writes the changed pieces of a text into content files no
//! document uses, and then writes the index once. That one write is the
//! switch: until it is confirmed the index on the disk still names the
//! pieces of the version before, untouched.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The index's file.
pub const INDEX_FILE: &str = "note.index";
/// Bytes of content one named-file request carries besides the name.
const REQUEST_BYTES: usize = 4096 - 2;
/// The most the index may take.
pub const INDEX_BYTES: usize = REQUEST_BYTES - INDEX_FILE.len();
/// The text one content file holds.
pub const PIECE_BYTES: usize = REQUEST_BYTES - 10;
/// Content files there are. StorageOS's own snapshot has room for about 270
/// names in all; these leave room for the rest of the system's.
pub const PIECES: usize = 160;
/// The content files one text may take.
pub const MAX_PIECES: usize = 16;
/// The most one document may hold.
pub const MAX_TEXT: usize = PIECE_BYTES * MAX_PIECES;
pub const MAX_TITLE: usize = 60;
pub const MAX_DOCUMENTS: usize = 64;

const MAGIC: &str = "KGNOTES1";

/// The name of content file `piece`.
pub fn piece_file(piece: u8) -> String {
    format!("note.c.{piece:03}")
}

/// A text as it is kept: how long it is, what it sums to, and the content
/// files it lies in, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    pub bytes: u32,
    pub sum: u32,
    pub pieces: Vec<u8>,
}

impl Kept {
    /// Whether `text` is the text this describes.
    pub fn holds(&self, text: &[u8]) -> bool {
        text.len() == self.bytes as usize && sum_of(text) == self.sum
    }
}

/// FNV-1a over the whole text. StorageOS checks every content file against
/// its own digest; this one only shows that the files belong together.
pub fn sum_of(text: &[u8]) -> u32 {
    text.iter().fold(0x811C_9DC5, |sum, byte| {
        (sum ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
    })
}

/// One document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: u16,
    pub title: String,
    /// How often it was saved; zero while it never was.
    pub version: u32,
    /// In the trash: kept, but not listed among the documents.
    pub trashed: bool,
    pub saved: Option<Kept>,
    /// Text that was typed but not saved, and the version it was typed over.
    pub draft: Option<(u32, Kept)>,
}

/// All documents, the one used last first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Index {
    pub generation: u32,
    next_id: u16,
    pub entries: Vec<Entry>,
}

/// The title as it is kept: no blanks at its ends, one to `MAX_TITLE` bytes
/// and no control characters. `None` when nothing like that is left.
pub fn title_of(text: &str) -> Option<&str> {
    let text = text.trim();
    (!text.is_empty() && text.len() <= MAX_TITLE && !text.chars().any(char::is_control))
        .then_some(text)
}

impl Index {
    pub const fn new() -> Self {
        Self {
            generation: 0,
            next_id: 1,
            entries: Vec::new(),
        }
    }

    pub fn get(&self, id: u16) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    pub fn get_mut(&mut self, id: u16) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|entry| entry.id == id)
    }

    /// The document titled `title` that is not in the trash.
    pub fn titled(&self, title: &str) -> Option<&Entry> {
        self.live().find(|entry| entry.title == title)
    }

    /// The document titled `title` that is in the trash.
    pub fn trashed(&self, title: &str) -> Option<&Entry> {
        self.trash().find(|entry| entry.title == title)
    }

    pub fn live(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|entry| !entry.trashed)
    }

    pub fn trash(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|entry| entry.trashed)
    }

    /// Adds a document that holds nothing yet, in front of the others.
    /// `None` when there are as many as the index takes.
    pub fn create(&mut self, title: &str) -> Option<u16> {
        if self.entries.len() >= MAX_DOCUMENTS {
            return None;
        }
        let mut id = self.next_id.max(1);
        while self.get(id).is_some() {
            id = if id == u16::MAX { 1 } else { id + 1 };
        }
        self.next_id = if id == u16::MAX { 1 } else { id + 1 };
        self.entries.insert(
            0,
            Entry {
                id,
                title: String::from(title),
                version: 0,
                trashed: false,
                saved: None,
                draft: None,
            },
        );
        Some(id)
    }

    /// Puts the document first: it is the one used last.
    pub fn touch(&mut self, id: u16) {
        if let Some(at) = self.entries.iter().position(|entry| entry.id == id) {
            let entry = self.entries.remove(at);
            self.entries.insert(0, entry);
        }
    }

    /// The content files a saved text or a draft lies in.
    pub fn used(&self) -> [bool; PIECES] {
        let mut used = [false; PIECES];
        for entry in &self.entries {
            let kept = entry
                .saved
                .iter()
                .chain(entry.draft.iter().map(|(_, kept)| kept));
            for piece in kept.flat_map(|kept| &kept.pieces) {
                if let Some(slot) = used.get_mut(usize::from(*piece)) {
                    *slot = true;
                }
            }
        }
        used
    }

    /// The index as its file. `None` when it does not fit.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut out = format!("{MAGIC} {} {}\n", self.generation, self.next_id);
        for entry in &self.entries {
            let state = if entry.trashed { 't' } else { 'n' };
            let saved = entry.saved.as_ref().map_or(String::from("-"), encode_kept);
            let draft = entry
                .draft
                .as_ref()
                .map_or(String::from("-"), |(base, kept)| {
                    format!("{base}/{}", encode_kept(kept))
                });
            out.push_str(&format!(
                "{} {state} {} {saved} {draft} {}\n",
                entry.id, entry.version, entry.title
            ));
        }
        (out.len() <= INDEX_BYTES).then(|| out.into_bytes())
    }

    /// The index in `bytes`, or `None` when they are not one this build
    /// can read: nothing is guessed, because a save would then write over
    /// what could not be read.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let text = core::str::from_utf8(bytes).ok()?;
        let mut lines = text.strip_suffix('\n')?.split('\n');
        let mut head = lines.next()?.split(' ');
        if head.next()? != MAGIC {
            return None;
        }
        let mut index = Self {
            generation: head.next()?.parse().ok()?,
            next_id: head.next()?.parse().ok()?,
            entries: Vec::new(),
        };
        if head.next().is_some() {
            return None;
        }
        let mut seen = [false; PIECES];
        for line in lines {
            let mut part = line.splitn(6, ' ');
            let id: u16 = part.next()?.parse().ok()?;
            let trashed = match part.next()? {
                "n" => false,
                "t" => true,
                _ => return None,
            };
            let version: u32 = part.next()?.parse().ok()?;
            let saved = match part.next()? {
                "-" => None,
                kept => Some(parse_kept(kept)?),
            };
            let draft = match part.next()? {
                "-" => None,
                draft => {
                    let (base, kept) = draft.split_once('/')?;
                    Some((base.parse().ok()?, parse_kept(kept)?))
                }
            };
            let title = part.next()?;
            if title_of(title) != Some(title)
                || index.get(id).is_some()
                || index.entries.len() >= MAX_DOCUMENTS
                || (version == 0) != saved.is_none()
            {
                return None;
            }
            // Two documents never share a content file; a draft may share
            // pieces with the saved text of its own document.
            let mut own: Vec<u8> = Vec::new();
            for piece in saved
                .iter()
                .chain(draft.iter().map(|(_, kept)| kept))
                .flat_map(|kept| &kept.pieces)
            {
                if !own.contains(piece) {
                    own.push(*piece);
                    if core::mem::replace(&mut seen[usize::from(*piece)], true) {
                        return None;
                    }
                }
            }
            index.entries.push(Entry {
                id,
                title: String::from(title),
                version,
                trashed,
                saved,
                draft,
            });
        }
        Some(index)
    }
}

fn encode_kept(kept: &Kept) -> String {
    let mut out = format!("{}:{:08x}:", kept.bytes, kept.sum);
    for (at, piece) in kept.pieces.iter().enumerate() {
        if at > 0 {
            out.push('.');
        }
        out.push_str(&format!("{piece}"));
    }
    out
}

fn parse_kept(text: &str) -> Option<Kept> {
    let mut part = text.splitn(3, ':');
    let bytes: u32 = part.next()?.parse().ok()?;
    let sum = part.next()?;
    let sum = (sum.len() == 8)
        .then(|| u32::from_str_radix(sum, 16).ok())
        .flatten()?;
    let list = part.next()?;
    let mut pieces = Vec::new();
    if !list.is_empty() {
        for piece in list.split('.') {
            let piece: u8 = piece.parse().ok()?;
            if usize::from(piece) >= PIECES || pieces.contains(&piece) {
                return None;
            }
            pieces.push(piece);
        }
    }
    (pieces.len() == (bytes as usize).div_ceil(PIECE_BYTES) && pieces.len() <= MAX_PIECES)
        .then_some(Kept { bytes, sum, pieces })
}
