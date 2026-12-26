//! Compile cpio names and immutable extents for the Linux compatibility image.

use crate::boot_archive_wire as wire;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{self, Read, Seek, SeekFrom};

const NEWC: &[u8; 6] = b"070701";
const HEADER_BYTES: u64 = 110;
const EXPORTS: &str = "/opt/kagiroi/readonly-exports-v1";

#[derive(Clone, Copy)]
struct Node {
    offset: u64,
    len: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    archived: bool,
    builtin: Option<&'static [u8]>,
    digest: [u8; 32],
}

const PARENT: Node = Node {
    offset: 0,
    len: 0,
    mode: 0o755,
    uid: 0,
    gid: 0,
    archived: false,
    builtin: None,
    digest: [0; 32],
};

fn normalize(raw: &str) -> String {
    let mut path = String::with_capacity(raw.len() + 1);
    path.push('/');
    for part in raw.split('/') {
        match part {
            "" | "." => {}
            ".." => path.truncate(path.rfind('/').unwrap_or(0).max(1)),
            part => {
                if path.len() > 1 {
                    path.push('/');
                }
                path.push_str(part);
            }
        }
    }
    path
}

fn field(header: &[u8; HEADER_BYTES as usize], index: usize) -> io::Result<u32> {
    let at = 6 + index * 8;
    let value = core::str::from_utf8(&header[at..at + 8])
        .ok()
        .and_then(|digits| u32::from_str_radix(digits, 16).ok());
    value.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid newc field"))
}

fn region(reader: &mut (impl Read + Seek), offset: u64, bytes: &mut [u8]) -> io::Result<()> {
    reader.seek(SeekFrom::Start(offset))?;
    reader.read_exact(bytes)
}

fn digest_region(
    archive: &mut (impl Read + Seek),
    offset: u64,
    mut len: u64,
    scratch: &mut [u8],
) -> io::Result<[u8; 32]> {
    archive.seek(SeekFrom::Start(offset))?;
    let mut digest = Sha256::new();
    while len != 0 {
        let count = len.min(scratch.len() as u64) as usize;
        archive.read_exact(&mut scratch[..count])?;
        digest.update(&scratch[..count]);
        len -= count as u64;
    }
    Ok(digest.finalize().into())
}

fn exports(
    archive: &mut (impl Read + Seek),
    nodes: &BTreeMap<String, Node>,
    archive_start: u64,
) -> Option<BTreeMap<String, [u8; 32]>> {
    let manifest = nodes.get(EXPORTS)?;
    if !manifest.archived || manifest.mode & 0o170000 != 0o100000 || manifest.len > 64 * 1024 {
        return None;
    }
    let mut bytes = vec![0; manifest.len as usize];
    region(archive, archive_start + manifest.offset, &mut bytes).ok()?;
    let mut result = BTreeMap::new();
    for line in core::str::from_utf8(&bytes).ok()?.lines() {
        let (hex, path) = line.split_once(' ')?;
        if result.len() == 256 || path == EXPORTS || hex.len() != 64 {
            return None;
        }
        let node = nodes.get(path)?;
        if !node.archived
            || node.mode & 0o170000 != 0o100000
            || node.mode & 0o6222 != 0
            || node.mode & 4 == 0
        {
            return None;
        }
        let mut digest = [0; 32];
        for (dst, pair) in digest.iter_mut().zip(hex.as_bytes().chunks_exact(2)) {
            if !pair
                .iter()
                .all(|digit| digit.is_ascii_digit() || (b'a'..=b'f').contains(digit))
            {
                return None;
            }
            *dst = u8::from_str_radix(core::str::from_utf8(pair).ok()?, 16).ok()?;
        }
        if result.insert(path.to_owned(), digest).is_some() {
            return None;
        }
    }
    Some(result)
}

pub fn compile(archive: &mut (impl Read + Seek), archive_start: u64) -> io::Result<Vec<u8>> {
    let length = archive
        .seek(SeekFrom::End(0))?
        .checked_sub(archive_start)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid archive start"))?;
    let mut nodes = BTreeMap::new();
    let mut export_count = 0usize;
    let mut sealed = false;
    let mut off = 0;
    let mut name = Vec::new();
    while off + HEADER_BYTES <= length {
        let mut header = [0; HEADER_BYTES as usize];
        region(archive, archive_start + off, &mut header)?;
        if &header[..6] != NEWC {
            break;
        }
        let mode = field(&header, 1)?;
        let uid = field(&header, 2)?;
        let gid = field(&header, 3)?;
        let len = u64::from(field(&header, 6)?);
        let name_len = usize::try_from(field(&header, 11)?).unwrap();
        let name_at = off + HEADER_BYTES;
        let data_at = (name_at + name_len as u64).next_multiple_of(4);
        if !(1..=wire::MAX_PATH_BYTES + 1).contains(&name_len) || data_at + len > length {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "newc extent out of bounds",
            ));
        }
        name.resize(name_len, 0);
        archive.read_exact(&mut name)?;
        let raw = core::str::from_utf8(name.strip_suffix(&[0]).unwrap_or(&name))
            .ok()
            .filter(|text| !text.as_bytes().contains(&0))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid newc path"))?;
        if raw == "TRAILER!!!" {
            sealed = len == 0;
            break;
        }
        let path = normalize(raw);
        if path.len() > wire::MAX_PATH_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "newc path too long",
            ));
        }
        if path == EXPORTS {
            export_count += 1;
        }
        for (end, _) in path.match_indices('/').skip(1) {
            let parent = &path[..end];
            if !nodes.contains_key(parent) {
                nodes.insert(parent.to_owned(), PARENT);
            }
        }
        nodes.insert(
            path,
            Node {
                offset: data_at,
                len,
                mode,
                uid,
                gid,
                archived: true,
                builtin: None,
                digest: [0; 32],
            },
        );
        off = (data_at + len).next_multiple_of(4);
    }
    let mut grants = if sealed && export_count == 1 {
        exports(archive, &nodes, archive_start).unwrap_or_default()
    } else {
        BTreeMap::new()
    };

    // Fill the standard root holes before either projection is compiled.
    use crate::boot_defaults::{DEFAULTS, RootfsDefault};
    nodes.entry("/".into()).or_insert(PARENT);
    for entry in DEFAULTS {
        let (path, mode, body) = match *entry {
            RootfsDefault::Directory(path, mode) => (path, 0o040000 | mode, &[][..]),
            RootfsDefault::File(path, mode, body) => (path, 0o100000 | mode, body.as_bytes()),
            RootfsDefault::Symlink(path, body) => (path, 0o120777, body.as_bytes()),
        };
        nodes.entry(path.into()).or_insert(Node {
            mode,
            len: body.len() as u64,
            builtin: Some(body),
            ..PARENT
        });
    }

    let mut scratch = vec![0; 64 * 1024];
    for node in nodes.values_mut() {
        node.digest = if node.archived {
            digest_region(archive, archive_start + node.offset, node.len, &mut scratch)?
        } else {
            Sha256::digest(node.builtin.unwrap_or_default()).into()
        };
    }
    // Treat the manifest as one grant set. One mismatched entry prevents
    // all export flags from being emitted.
    if !grants
        .iter()
        .all(|(path, expected)| nodes[path].digest == *expected)
    {
        grants.clear();
    }
    let digest = digest_region(archive, archive_start, length, &mut scratch)?;

    let mut out = Vec::new();
    out.extend_from_slice(&wire::MAGIC);
    out.extend_from_slice(&length.to_le_bytes());
    let count = u32::try_from(nodes.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "too many boot entries"))?;
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&digest);
    let record_base = nodes
        .len()
        .checked_mul(wire::OFFSET_BYTES)
        .and_then(|bytes| wire::HEADER_BYTES.checked_add(bytes))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "boot index too large"))?;
    out.resize(record_base, 0);
    for (index, (path, node)) in nodes.into_iter().enumerate() {
        let offset = u32::try_from(out.len() - record_base)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "boot catalog too large"))?;
        let at = wire::HEADER_BYTES + index * wire::OFFSET_BYTES;
        out[at..at + wire::OFFSET_BYTES].copy_from_slice(&offset.to_le_bytes());
        let readonly_export = grants.contains_key(&path);
        let flags = (u16::from(node.archived) * wire::ARCHIVED)
            | (u16::from(readonly_export) * wire::EXPORT)
            | (u16::from(node.builtin.is_some()) * wire::BUILTIN);
        out.extend_from_slice(&node.offset.to_le_bytes());
        out.extend_from_slice(&node.len.to_le_bytes());
        for value in [node.mode, node.uid, node.gid] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&(path.len() as u16).to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&node.digest);
        out.extend_from_slice(path.as_bytes());
        if let Some(body) = node.builtin {
            out.extend_from_slice(body);
        }
    }
    Ok(out)
}

/// Build the same initial boot view for every caller before the kernel runs.
pub fn compile_index(
    archive: &mut (impl Read + Seek),
    archive_start: u64,
    catalog: &[u8],
) -> io::Result<(Vec<u8>, Vec<u8>)> {
    use crate::boot_view_wire as index;

    let length = archive.seek(SeekFrom::End(0))? - archive_start;
    if length == 0 {
        return Ok(Default::default());
    }
    let bad_catalog = || io::Error::new(io::ErrorKind::InvalidData, "invalid generated catalog");
    if catalog.len() > index::MAX_CUSTODIAN_CATALOG_BYTES_V1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "boot catalog exceeds the LinuxCompat custody limit",
        ));
    }
    let catalog = wire::Catalog::new(catalog, length as usize).ok_or_else(bad_catalog)?;
    let entries = catalog.records().collect::<Vec<_>>();
    let mut links = BTreeMap::new();
    for node in &entries {
        if !node.archived || node.mode & 0o170000 != 0o120000 {
            continue;
        }
        if node.len > index::MAX_VIEW_BYTES as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "boot catalog symlink exceeds the index limit",
            ));
        }
        let mut data = vec![0; node.len as usize];
        region(archive, archive_start + node.offset, &mut data)?;
        links.insert(node.path, data);
    }

    let mut names = BTreeMap::new();
    for entry in entries {
        let kind = match (
            entry.archived || entry.builtin.is_some(),
            entry.mode & 0o170000,
        ) {
            (false, _) | (true, 0o040000) => index::KIND_DIR,
            (true, 0o120000) => index::KIND_SYMLINK,
            _ => index::KIND_FILE,
        };
        let link = if kind == index::KIND_SYMLINK {
            entry
                .builtin
                .or_else(|| links.get(entry.path).map(Vec::as_slice))
                .unwrap_or_default()
        } else {
            &[]
        };
        names.insert(
            entry.path,
            index::Node {
                parent: 0,
                name: &[],
                kind,
                archive: entry.archived,
                mode: entry.node_mode(),
                uid: entry.uid,
                gid: entry.gid,
                size: entry.len,
                ino: 0,
                link,
            },
        );
    }
    crate::boot_index::encode(names.into_iter().collect())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "boot view cannot be encoded"))
}
