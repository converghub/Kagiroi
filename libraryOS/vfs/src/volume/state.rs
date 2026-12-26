//! The whole tree in memory, and the records that change it. A live change
//! and a replayed change go through the same `apply`, so what was accepted
//! before a loss of power is what a later mount reconstructs.
use super::codec::{Reader, Writer};
use crate::{
    error::{Error, Result},
    name::MAX_NAME_BYTES,
    node::{LinkKind, NodeKind, Posix, Times, Timestamp},
};
use alloc::{collections::BTreeMap, vec::Vec};

pub(super) const ROOT: u64 = 1;
pub(super) const MAX_TARGET_BYTES: usize = 4095;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Body {
    /// `map[i]` is the device page holding bytes `i * PAGE..`; zero is a hole.
    File {
        size: u64,
        map: Vec<u32>,
    },
    Directory(BTreeMap<Vec<u8>, u64>),
    Link(LinkKind, Vec<u8>),
    Special,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Inode {
    pub kind: NodeKind,
    pub posix: Posix,
    pub times: Times,
    pub links: u32,
    pub body: Body,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Record {
    /// Creates the node with an empty body, or replaces its header fields.
    Inode {
        ino: u64,
        kind: NodeKind,
        posix: Posix,
        times: Times,
        links: u32,
    },
    Drop {
        ino: u64,
    },
    DirSet {
        dir: u64,
        name: Vec<u8>,
        ino: u64,
    },
    DirRemove {
        dir: u64,
        name: Vec<u8>,
    },
    Size {
        ino: u64,
        size: u64,
    },
    MapSet {
        ino: u64,
        index: u32,
        pages: Vec<u32>,
    },
    /// Keeps the first `len` map entries.
    MapTrim {
        ino: u64,
        len: u32,
    },
    Target {
        ino: u64,
        kind: LinkKind,
        bytes: Vec<u8>,
    },
}

const INODE_FIXED: usize = 8 + 1 + 4 + 4 + 2 + 4 + 4 * 8;
const FILE_FIXED: usize = 8 + 4;
const DIR_FIXED: usize = 4;
const LINK_FIXED: usize = 1 + 4 + 4;
const ENTRY_FIXED: usize = 2 + 8;
const STATE_FIXED: usize = 8 + 8;

fn kind_tag(kind: NodeKind) -> u8 {
    match kind {
        NodeKind::File => 1,
        NodeKind::Directory => 2,
        NodeKind::Link => 3,
        NodeKind::Fifo => 4,
        NodeKind::Socket => 5,
        // Never stored: this backend does not declare device nodes.
        NodeKind::Device => 0,
    }
}

fn kind_from(tag: u8) -> Result<NodeKind> {
    Ok(match tag {
        1 => NodeKind::File,
        2 => NodeKind::Directory,
        3 => NodeKind::Link,
        4 => NodeKind::Fifo,
        5 => NodeKind::Socket,
        _ => return Err(Error::Corrupt),
    })
}

fn put_link_kind(out: &mut Writer, kind: LinkKind) {
    let (tag, value) = match kind {
        LinkKind::Symbolic => (1, 0),
        LinkKind::Reparse(value) => (2, value),
        LinkKind::Other(value) => (3, value),
    };
    out.u8(tag);
    out.u32(value);
}

fn link_kind(input: &mut Reader<'_>) -> Result<LinkKind> {
    let tag = input.u8()?;
    let value = input.u32()?;
    Ok(match (tag, value) {
        (1, 0) => LinkKind::Symbolic,
        (2, value) => LinkKind::Reparse(value),
        (3, value) => LinkKind::Other(value),
        _ => return Err(Error::Corrupt),
    })
}

fn put_header(out: &mut Writer, ino: u64, kind: NodeKind, posix: Posix, times: Times, links: u32) {
    out.u64(ino);
    out.u8(kind_tag(kind));
    out.u32(posix.uid);
    out.u32(posix.gid);
    out.u16(posix.mode);
    out.u32(links);
    for time in [times.accessed, times.modified, times.changed, times.created] {
        out.i64(time.0);
    }
}

fn header(input: &mut Reader<'_>) -> Result<(u64, NodeKind, Posix, Times, u32)> {
    let ino = input.u64()?;
    let kind = kind_from(input.u8()?)?;
    let posix = Posix {
        uid: input.u32()?,
        gid: input.u32()?,
        mode: input.u16()?,
    };
    let links = input.u32()?;
    let times = Times {
        accessed: Timestamp(input.i64()?),
        modified: Timestamp(input.i64()?),
        changed: Timestamp(input.i64()?),
        created: Timestamp(input.i64()?),
    };
    if ino == 0 || posix.mode & !0o7777 != 0 {
        return Err(Error::Corrupt);
    }
    Ok((ino, kind, posix, times, links))
}

fn name(input: &mut Reader<'_>) -> Result<Vec<u8>> {
    let len = input.u16()? as usize;
    if len == 0 || len > MAX_NAME_BYTES {
        return Err(Error::Corrupt);
    }
    Ok(input.raw(len)?.to_vec())
}

fn put_name(out: &mut Writer, name: &[u8]) {
    out.u16(name.len() as u16);
    out.raw(name);
}

impl Record {
    pub fn encode(&self, out: &mut Writer) {
        match self {
            Self::Inode {
                ino,
                kind,
                posix,
                times,
                links,
            } => {
                out.u8(1);
                put_header(out, *ino, *kind, *posix, *times, *links);
            }
            Self::Drop { ino } => {
                out.u8(2);
                out.u64(*ino);
            }
            Self::DirSet { dir, name, ino } => {
                out.u8(3);
                out.u64(*dir);
                put_name(out, name);
                out.u64(*ino);
            }
            Self::DirRemove { dir, name } => {
                out.u8(4);
                out.u64(*dir);
                put_name(out, name);
            }
            Self::Size { ino, size } => {
                out.u8(5);
                out.u64(*ino);
                out.u64(*size);
            }
            Self::MapSet { ino, index, pages } => {
                out.u8(6);
                out.u64(*ino);
                out.u32(*index);
                out.u32(pages.len() as u32);
                for page in pages {
                    out.u32(*page);
                }
            }
            Self::MapTrim { ino, len } => {
                out.u8(7);
                out.u64(*ino);
                out.u32(*len);
            }
            Self::Target { ino, kind, bytes } => {
                out.u8(8);
                out.u64(*ino);
                put_link_kind(out, *kind);
                out.u32(bytes.len() as u32);
                out.raw(bytes);
            }
        }
    }

    pub fn decode(input: &mut Reader<'_>) -> Result<Self> {
        Ok(match input.u8()? {
            1 => {
                let (ino, kind, posix, times, links) = header(input)?;
                Self::Inode {
                    ino,
                    kind,
                    posix,
                    times,
                    links,
                }
            }
            2 => Self::Drop { ino: input.u64()? },
            3 => Self::DirSet {
                dir: input.u64()?,
                name: name(input)?,
                ino: input.u64()?,
            },
            4 => Self::DirRemove {
                dir: input.u64()?,
                name: name(input)?,
            },
            5 => Self::Size {
                ino: input.u64()?,
                size: input.u64()?,
            },
            6 => {
                let ino = input.u64()?;
                let index = input.u32()?;
                let count = input.u32()? as usize;
                let raw = input.raw(count.checked_mul(4).ok_or(Error::Corrupt)?)?;
                let pages = raw
                    .chunks_exact(4)
                    .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
                    .collect();
                Self::MapSet { ino, index, pages }
            }
            7 => Self::MapTrim {
                ino: input.u64()?,
                len: input.u32()?,
            },
            8 => {
                let ino = input.u64()?;
                let kind = link_kind(input)?;
                let len = input.u32()? as usize;
                if len > MAX_TARGET_BYTES {
                    return Err(Error::Corrupt);
                }
                Self::Target {
                    ino,
                    kind,
                    bytes: input.raw(len)?.to_vec(),
                }
            }
            _ => return Err(Error::Corrupt),
        })
    }

    /// An upper bound on how much this record lengthens the stored tree.
    pub fn growth(&self) -> usize {
        match self {
            Self::Inode { .. } => INODE_FIXED + FILE_FIXED.max(DIR_FIXED).max(LINK_FIXED),
            Self::DirSet { name, .. } => ENTRY_FIXED + name.len(),
            Self::MapSet { pages, .. } => 4 * pages.len(),
            Self::Target { bytes, .. } => bytes.len(),
            Self::Drop { .. }
            | Self::DirRemove { .. }
            | Self::Size { .. }
            | Self::MapTrim { .. } => 0,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct State {
    pub inodes: BTreeMap<u64, Inode>,
    /// The containing directory of every directory but the root.
    pub parents: BTreeMap<u64, u64>,
    pub next: u64,
    /// Exactly the length `encode` produces.
    pub bytes: usize,
}

fn body_len(body: &Body) -> usize {
    match body {
        Body::File { map, .. } => FILE_FIXED + 4 * map.len(),
        Body::Directory(entries) => {
            DIR_FIXED
                + entries
                    .keys()
                    .map(|name| ENTRY_FIXED + name.len())
                    .sum::<usize>()
        }
        Body::Link(_, bytes) => LINK_FIXED + bytes.len(),
        Body::Special => 0,
    }
}

fn empty_body(kind: NodeKind) -> Body {
    match kind {
        NodeKind::File => Body::File {
            size: 0,
            map: Vec::new(),
        },
        NodeKind::Directory => Body::Directory(BTreeMap::new()),
        NodeKind::Link => Body::Link(LinkKind::Symbolic, Vec::new()),
        NodeKind::Fifo | NodeKind::Socket | NodeKind::Device => Body::Special,
    }
}

impl State {
    pub fn empty(now: Timestamp) -> Self {
        let root = Inode {
            kind: NodeKind::Directory,
            posix: Posix {
                uid: 0,
                gid: 0,
                mode: 0o755,
            },
            times: Times {
                accessed: now,
                modified: now,
                changed: now,
                created: now,
            },
            links: 1,
            body: Body::Directory(BTreeMap::new()),
        };
        let bytes = STATE_FIXED + INODE_FIXED + body_len(&root.body);
        Self {
            inodes: BTreeMap::from([(ROOT, root)]),
            parents: BTreeMap::new(),
            next: ROOT + 1,
            bytes,
        }
    }

    pub fn inode(&self, ino: u64) -> Result<&Inode> {
        self.inodes.get(&ino).ok_or(Error::NotFound)
    }

    pub fn directory(&self, ino: u64) -> Result<&BTreeMap<Vec<u8>, u64>> {
        match &self.inode(ino)?.body {
            Body::Directory(entries) => Ok(entries),
            _ => Err(Error::NotDirectory),
        }
    }

    /// Pages given up by this record are appended to `released`. A record that
    /// does not fit the tree leaves it unchanged and reports corruption.
    pub fn apply(&mut self, record: &Record, released: &mut Vec<u32>) -> Result<()> {
        match record {
            Record::Inode {
                ino,
                kind,
                posix,
                times,
                links,
            } => {
                if let Some(inode) = self.inodes.get_mut(ino) {
                    if inode.kind != *kind {
                        return Err(Error::Corrupt);
                    }
                    inode.posix = *posix;
                    inode.times = *times;
                    inode.links = *links;
                } else {
                    let body = empty_body(*kind);
                    self.bytes += INODE_FIXED + body_len(&body);
                    self.inodes.insert(
                        *ino,
                        Inode {
                            kind: *kind,
                            posix: *posix,
                            times: *times,
                            links: *links,
                            body,
                        },
                    );
                    self.next = self.next.max(ino.checked_add(1).ok_or(Error::Corrupt)?);
                }
            }
            Record::Drop { ino } => {
                if *ino == ROOT {
                    return Err(Error::Corrupt);
                }
                let inode = self.inodes.remove(ino).ok_or(Error::Corrupt)?;
                self.bytes -= INODE_FIXED + body_len(&inode.body);
                self.parents.remove(ino);
                if let Body::File { map, .. } = inode.body {
                    released.extend(map.into_iter().filter(|page| *page != 0));
                }
            }
            Record::DirSet { dir, name, ino } => {
                let target_is_directory = match self.inodes.get(ino) {
                    Some(inode) => inode.kind == NodeKind::Directory,
                    None => return Err(Error::Corrupt),
                };
                let Some(Inode {
                    body: Body::Directory(entries),
                    ..
                }) = self.inodes.get_mut(dir)
                else {
                    return Err(Error::Corrupt);
                };
                if name.is_empty() || name.len() > MAX_NAME_BYTES || entries.contains_key(name) {
                    return Err(Error::Corrupt);
                }
                entries.insert(name.clone(), *ino);
                self.bytes += ENTRY_FIXED + name.len();
                if target_is_directory {
                    self.parents.insert(*ino, *dir);
                }
            }
            Record::DirRemove { dir, name } => {
                let Some(Inode {
                    body: Body::Directory(entries),
                    ..
                }) = self.inodes.get_mut(dir)
                else {
                    return Err(Error::Corrupt);
                };
                let ino = entries.remove(name).ok_or(Error::Corrupt)?;
                self.bytes -= ENTRY_FIXED + name.len();
                if self.parents.get(&ino) == Some(dir) {
                    self.parents.remove(&ino);
                }
            }
            Record::Size { ino, size } => {
                let Some(Inode {
                    body: Body::File { size: current, .. },
                    ..
                }) = self.inodes.get_mut(ino)
                else {
                    return Err(Error::Corrupt);
                };
                *current = *size;
            }
            Record::MapSet { ino, index, pages } => {
                let Some(Inode {
                    body: Body::File { map, .. },
                    ..
                }) = self.inodes.get_mut(ino)
                else {
                    return Err(Error::Corrupt);
                };
                let start = *index as usize;
                let end = start.checked_add(pages.len()).ok_or(Error::Corrupt)?;
                if end > u32::MAX as usize {
                    return Err(Error::Corrupt);
                }
                if map.len() < end {
                    self.bytes += 4 * (end - map.len());
                    map.resize(end, 0);
                }
                for (slot, page) in map[start..end].iter_mut().zip(pages) {
                    if *slot != 0 && *slot != *page {
                        released.push(*slot);
                    }
                    *slot = *page;
                }
            }
            Record::MapTrim { ino, len } => {
                let Some(Inode {
                    body: Body::File { map, .. },
                    ..
                }) = self.inodes.get_mut(ino)
                else {
                    return Err(Error::Corrupt);
                };
                let keep = *len as usize;
                if keep < map.len() {
                    self.bytes -= 4 * (map.len() - keep);
                    released.extend(map.drain(keep..).filter(|page| *page != 0));
                }
            }
            Record::Target { ino, kind, bytes } => {
                let Some(Inode {
                    body: Body::Link(current_kind, current),
                    ..
                }) = self.inodes.get_mut(ino)
                else {
                    return Err(Error::Corrupt);
                };
                if bytes.len() > MAX_TARGET_BYTES {
                    return Err(Error::Corrupt);
                }
                self.bytes = self.bytes - current.len() + bytes.len();
                *current_kind = *kind;
                *current = bytes.clone();
            }
        }
        Ok(())
    }

    pub fn encode(&self, out: &mut Writer) {
        out.u64(self.next);
        out.u64(self.inodes.len() as u64);
        for (ino, inode) in &self.inodes {
            put_header(out, *ino, inode.kind, inode.posix, inode.times, inode.links);
            match &inode.body {
                Body::File { size, map } => {
                    out.u64(*size);
                    out.u32(map.len() as u32);
                    for page in map {
                        out.u32(*page);
                    }
                }
                Body::Directory(entries) => {
                    out.u32(entries.len() as u32);
                    for (name, target) in entries {
                        put_name(out, name);
                        out.u64(*target);
                    }
                }
                Body::Link(kind, bytes) => {
                    put_link_kind(out, *kind);
                    out.u32(bytes.len() as u32);
                    out.raw(bytes);
                }
                Body::Special => {}
            }
        }
    }

    /// Accepts only a tree `encode` can have written: every entry names a
    /// stored node, every directory but the root has exactly one parent.
    pub fn decode(data: &[u8]) -> Result<Self> {
        let mut input = Reader::new(data);
        let next = input.u64()?;
        let count = input.u64()?;
        let mut inodes = BTreeMap::new();
        for _ in 0..count {
            let (ino, kind, posix, times, links) = header(&mut input)?;
            let body = match kind {
                NodeKind::File => {
                    let size = input.u64()?;
                    let len = input.u32()? as usize;
                    let raw = input.raw(len.checked_mul(4).ok_or(Error::Corrupt)?)?;
                    let map = raw
                        .chunks_exact(4)
                        .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
                        .collect();
                    Body::File { size, map }
                }
                NodeKind::Directory => {
                    let mut entries = BTreeMap::new();
                    for _ in 0..input.u32()? {
                        let name = name(&mut input)?;
                        let target = input.u64()?;
                        if entries.insert(name, target).is_some() {
                            return Err(Error::Corrupt);
                        }
                    }
                    Body::Directory(entries)
                }
                NodeKind::Link => {
                    let kind = link_kind(&mut input)?;
                    let len = input.u32()? as usize;
                    if len > MAX_TARGET_BYTES {
                        return Err(Error::Corrupt);
                    }
                    Body::Link(kind, input.raw(len)?.to_vec())
                }
                NodeKind::Fifo | NodeKind::Socket => Body::Special,
                NodeKind::Device => return Err(Error::Corrupt),
            };
            if ino >= next
                || inodes
                    .insert(
                        ino,
                        Inode {
                            kind,
                            posix,
                            times,
                            links,
                            body,
                        },
                    )
                    .is_some()
            {
                return Err(Error::Corrupt);
            }
        }
        if !input.done() {
            return Err(Error::Corrupt);
        }
        let mut parents = BTreeMap::new();
        for (dir, inode) in &inodes {
            let Body::Directory(entries) = &inode.body else {
                continue;
            };
            for target in entries.values() {
                let child = inodes.get(target).ok_or(Error::Corrupt)?;
                if child.kind == NodeKind::Directory
                    && (*target == ROOT || parents.insert(*target, *dir).is_some())
                {
                    return Err(Error::Corrupt);
                }
            }
        }
        if !matches!(
            inodes.get(&ROOT),
            Some(Inode {
                kind: NodeKind::Directory,
                ..
            })
        ) {
            return Err(Error::Corrupt);
        }
        Ok(Self {
            inodes,
            parents,
            next,
            bytes: data.len(),
        })
    }

    pub fn mapped_pages(&self) -> impl Iterator<Item = u32> + '_ {
        self.inodes.values().flat_map(|inode| {
            let map: &[u32] = match &inode.body {
                Body::File { map, .. } => map,
                _ => &[],
            };
            map.iter().copied().filter(|page| *page != 0)
        })
    }
}
