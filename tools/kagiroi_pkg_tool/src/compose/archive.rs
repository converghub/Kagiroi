//! newc の位置は入力の名前のバイト数から求める。名前の正規化は検索用に限る。
//! ひとつのファイルを開いたまま索引・生成用の読み取り・書き出しに使う。
use super::{Content, Plan, Planned, RECORD, S_IFDIR, S_IFLNK, S_IFMT, S_IFREG};
use crate::error::ToolError;
use crate::objects::{HashingReader, Objects, hash_reader};
use anyhow::{Context, Result, bail};
use kagiroi_pkg_format::Sha256Digest;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

mod hardlinks;
pub(super) use hardlinks::plan_links;

const MAGIC: &[u8; 6] = b"070701";
const TRAILER: &str = "TRAILER!!!";
const HEADER: usize = 110;
const MAX_NAME: usize = abi::boot_archive::MAX_PATH_BYTES + 1;

pub(crate) struct BaseArchive {
    path: PathBuf,
    file: File,
    len: u64,
    pub(super) sha: Sha256Digest,
}

#[derive(Debug, Clone)]
pub(crate) struct BaseEntry {
    pub(crate) name: String,
    pub(crate) mode: u32,
    pub(super) mtime: u32,
    pub(super) size: u64,
    pub(crate) ino: u32,
    offset: u64,
    data_offset: u64,
    link: Option<hardlinks::Link>,
    span: u64,
}

impl BaseEntry {
    pub(super) fn kind(&self) -> u32 {
        self.mode & S_IFMT
    }
}

fn pad4(n: u64) -> u64 {
    (4 - n % 4) % 4
}

fn header_span(namesize: u64) -> u64 {
    (HEADER as u64 + namesize).next_multiple_of(4)
}

fn entry_span(name: &str, size: u64) -> u64 {
    header_span(name.len() as u64 + 1) + size + pad4(size)
}

fn parse_hex(field: &[u8]) -> Result<u32> {
    let text = std::str::from_utf8(field).context("cpio の見出しが読めない")?;
    u32::from_str_radix(text, 16).context("cpio の見出しが読めない")
}

impl BaseArchive {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
        let (len, sha) = hash_reader(BufReader::new(&file))?;
        Ok(Self {
            path: path.to_path_buf(),
            file,
            len,
            sha,
        })
    }

    fn invalid(&self, reason: &'static str) -> ToolError {
        ToolError::StoreLayout {
            path: self.path.display().to_string(),
            reason,
        }
    }

    /// ゲストの boot_archive::compile と同じ範囲で名前・内容・終端を読む。
    pub(crate) fn entries(&self) -> Result<Vec<BaseEntry>> {
        let mut source = BufReader::new(&self.file);
        source.rewind()?;
        let mut entries = Vec::new();
        let mut groups = hardlinks::Groups::default();
        let mut offset = 0u64;
        loop {
            let mut head = [0u8; HEADER];
            source
                .read_exact(&mut head)
                .context("cpio が TRAILER!!! の前で切れている")?;
            if &head[..6] != MAGIC {
                bail!(self.invalid("newc（070701）の cpio でない"));
            }
            let field = |i: usize| parse_hex(&head[6 + 8 * i..14 + 8 * i]);
            let namesize = field(11)? as usize;
            let size = u64::from(field(6)?);
            let data_offset = offset + header_span(namesize as u64);
            let end = data_offset + size;
            if !(1..=MAX_NAME).contains(&namesize) || end > self.len {
                bail!(self.invalid("cpio の名前または内容の範囲が不正"));
            }
            let mut raw = vec![0u8; namesize];
            source.read_exact(&mut raw)?;
            let raw = raw.strip_suffix(&[0]).unwrap_or(&raw);
            let name = std::str::from_utf8(raw).context("cpio の名前が UTF-8 でない")?;
            if name.contains('\0') {
                bail!(self.invalid("cpio の名前の途中に NUL がある"));
            }
            if name == TRAILER {
                if size != 0 {
                    bail!(self.invalid("cpio の終端にデータがある"));
                }
                groups.resolve(self, &mut entries)?;
                return Ok(entries);
            }
            let name = super::relative_name(name);
            if name.len() >= abi::boot_archive::MAX_PATH_BYTES {
                bail!(self.invalid("cpio の絶対パスがゲストの上限を超える"));
            }
            let next = end + pad4(size);
            let mode = field(1)?;
            let ino = field(0)?;
            let links = field(4)?;
            if mode & S_IFMT == S_IFREG && links > 1 {
                groups.push(
                    entries.len(),
                    (field(7)?, field(8)?, ino),
                    links,
                    (field(2)?, field(3)?),
                )?;
            }
            entries.push(BaseEntry {
                name,
                mode,
                ino,
                link: None,
                mtime: field(5)?,
                size,
                offset,
                data_offset,
                span: next - offset,
            });
            source.seek_relative((next - offset - HEADER as u64 - namesize as u64) as i64)?;
            offset = next;
        }
    }

    pub(crate) fn read(&self, entry: &BaseEntry) -> Result<Vec<u8>> {
        let mut data = vec![0; usize::try_from(entry.size)?];
        self.file.read_exact_at(&mut data, entry.data_offset)?;
        Ok(data)
    }
}

/// ほかの区間を読み直しても、入力全体のハッシュを計算する読み手の位置を動かさない。
struct Extent<'a> {
    file: &'a File,
    offset: u64,
}

impl Read for Extent<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read_at(buf, self.offset)?;
        self.offset += n as u64;
        Ok(n)
    }
}

impl BaseArchive {
    pub(super) fn digest(&self, entry: &BaseEntry) -> Result<Sha256Digest> {
        if let Some(link) = &entry.link {
            return Ok(link.digest);
        }
        self.copy_extent(entry, &mut io::sink())
    }

    fn copy_extent(&self, entry: &BaseEntry, out: &mut impl Write) -> Result<Sha256Digest> {
        let mut reader = HashingReader::new(Extent {
            file: &self.file,
            offset: entry.data_offset,
        });
        copy_exact(&mut reader, out, entry.size)?;
        Ok(reader.finish().1)
    }
}

fn write_header(
    out: &mut impl Write,
    ino: u32,
    mode: u32,
    nlink: u32,
    mtime: u32,
    size: u64,
    name: &str,
) -> Result<()> {
    // newc の大きさの欄は 32 ビット。rootfs の上限（1536 MiB）より先に当たることは無いが、黙って
    // 切り詰めない。
    if size > u64::from(u32::MAX) {
        bail!(ToolError::RootfsTooLarge {
            bytes: size,
            limit: u64::from(u32::MAX),
            largest: vec![format!("{name} {size}（cpio の 1 つのファイルの上限）")],
        });
    }
    if name.len() >= abi::boot_archive::MAX_PATH_BYTES {
        bail!(ToolError::StoreLayout {
            path: name.to_string(),
            reason: "cpio の絶対パスがゲストの上限を超える",
        });
    }
    let namesize = name.len() as u32 + 1;
    let fields = [
        ino,
        mode,
        0,
        0,
        nlink,
        mtime,
        size as u32,
        0,
        0,
        0,
        0,
        namesize,
        0,
    ];
    out.write_all(MAGIC)?;
    for value in fields {
        write!(out, "{value:08x}")?;
    }
    out.write_all(name.as_bytes())?;
    out.write_all(&[0])?;
    write_padding(out, HEADER as u64 + u64::from(namesize))?;
    Ok(())
}

/// 同じ一覧から出力サイズと書き込む項目を決める。既存のフォルダーは見出しだけ直す。
pub(super) struct ArchivePlan<'a> {
    pub(super) original: &'a BaseArchive,
    pub(super) entries: &'a [BaseEntry],
    pub(super) base: &'a BTreeMap<String, BaseEntry>,
    pub(super) replaced: &'a BTreeSet<String>,
    pub(super) opened_dirs: &'a BTreeMap<String, (u32, u32)>,
    pub(super) plan: &'a Plan,
    pub(super) record: &'a str,
    pub(super) mtime: u32,
}

impl ArchivePlan<'_> {
    fn retained(&self) -> impl Iterator<Item = &BaseEntry> {
        self.entries
            .iter()
            .filter(|e| !self.replaced.contains(&e.name))
    }

    fn additions(&self) -> impl Iterator<Item = (&String, &Planned)> {
        self.plan
            .entries
            .iter()
            .filter(|(path, _)| self.base.get(*path).is_none_or(|e| e.kind() != S_IFDIR))
    }

    pub(super) fn size(&self) -> u64 {
        let retained: u64 = self
            .retained()
            .map(|e| e.link.as_ref().map_or(e.span, |link| link.span(e)))
            .sum();
        let additions: u64 = self
            .additions()
            .map(|(path, planned)| {
                let size = match planned {
                    Planned::Dir(_) => 0,
                    Planned::File { size, .. } => *size,
                    Planned::Symlink(target) | Planned::StoreCommand(target) => target.len() as u64,
                };
                entry_span(path, size)
            })
            .sum();
        retained + additions + entry_span(RECORD, self.record.len() as u64) + entry_span(TRAILER, 0)
    }

    /// 除外・置換した範囲と末尾の詰め物も順に読み、入力全体を照合する。
    /// 大きなファイルも一項目分をメモリに展開しない。
    fn copy_base(&self, out: &mut impl Write) -> Result<()> {
        let mut file = &self.original.file;
        file.rewind()?;
        let mut source = HashingReader::new(BufReader::new(file));
        let mut offset = 0;
        for entry in self.retained() {
            copy_exact(&mut source, &mut io::sink(), entry.offset - offset)?;
            offset = entry.offset + entry.span;
            if let Some(link) = &entry.link {
                link.write(entry, self.original, &mut source, out)?;
                continue;
            }
            let mode = match self.plan.entries.get(&entry.name) {
                Some(Planned::Dir(Some(mode))) => Some(*mode),
                _ => self.opened_dirs.get(&entry.name).map(|(_, mode)| *mode),
            };
            let mut count = entry.span;
            if let Some(mode) = mode {
                let mut header = [0; HEADER];
                source.read_exact(&mut header)?;
                let field = format!("{:08x}", (entry.mode & S_IFMT) | (mode & 0o7777));
                header[14..22].copy_from_slice(field.as_bytes());
                out.write_all(&header)?;
                count -= HEADER as u64;
            }
            copy_exact(&mut source, out, count)?;
        }
        io::copy(&mut source, &mut io::sink())?;
        if source.finish() != (self.original.len, self.original.sha) {
            bail!(ToolError::ContentChanged {
                path: self.original.path.display().to_string()
            });
        }
        Ok(())
    }

    pub(super) fn write(&self, path: &Path, objects: &Objects) -> Result<()> {
        let mut out = BufWriter::new(File::create_new(path)?);
        self.copy_base(&mut out)?;
        let mut fresh = hardlinks::free_inodes(self.entries);
        let mut next_ino = || {
            fresh
                .next()
                .ok_or_else(|| self.original.invalid("cpio の inode 番号を使い切った"))
        };
        for (name, planned) in self.additions() {
            write_entry(&mut out, next_ino()?, self.mtime, name, planned, objects)?;
        }
        write_header(
            &mut out,
            next_ino()?,
            S_IFREG | 0o644,
            1,
            self.mtime,
            self.record.len() as u64,
            RECORD,
        )?;
        out.write_all(self.record.as_bytes())?;
        write_padding(&mut out, self.record.len() as u64)?;
        write_header(&mut out, 0, 0, 1, 0, 0, TRAILER)?;
        out.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        Ok(())
    }
}

fn copy_exact(input: &mut impl Read, out: &mut impl Write, len: u64) -> Result<()> {
    if io::copy(&mut input.take(len), out)? != len {
        bail!(io::Error::from(io::ErrorKind::UnexpectedEof));
    }
    Ok(())
}

fn write_padding(out: &mut impl Write, size: u64) -> Result<()> {
    out.write_all(&[0; 3][..pad4(size) as usize])?;
    Ok(())
}

fn write_entry(
    out: &mut impl Write,
    ino: u32,
    mtime: u32,
    name: &str,
    planned: &Planned,
    objects: &Objects,
) -> Result<()> {
    match planned {
        Planned::Dir(mode) => {
            write_header(out, ino, S_IFDIR | mode.unwrap_or(0o755), 2, mtime, 0, name)?;
        }
        Planned::Symlink(target) | Planned::StoreCommand(target) => {
            let size = target.len() as u64;
            write_header(out, ino, S_IFLNK | 0o777, 1, mtime, size, name)?;
            out.write_all(target.as_bytes())?;
            write_padding(out, size)?;
        }
        Planned::File {
            mode,
            size,
            content,
        } => {
            write_header(out, ino, S_IFREG | mode, 1, mtime, *size, name)?;
            let written = match content {
                Content::Bytes(bytes) => {
                    out.write_all(bytes)?;
                    bytes.len() as u64
                }
                Content::Object(sha) => objects.copy_verified(sha, *size, out)?,
            };
            if written != *size {
                bail!(ToolError::ContentChanged {
                    path: name.to_string()
                });
            }
            write_padding(out, *size)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn copying_the_base_checks_the_bytes_outside_the_retained_entries_too() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input.cpio");
        let mut bytes = Vec::new();
        for (ino, name) in [(1, "skip"), (2, "keep")] {
            write_header(&mut bytes, ino, S_IFREG | 0o644, 1, 0, 4, name).unwrap();
            bytes.extend_from_slice(b"data");
        }
        write_header(&mut bytes, 0, 0, 1, 0, 0, TRAILER).unwrap();
        bytes.extend_from_slice(&[0; 12]);
        fs::write(&path, &bytes).unwrap();
        let original = BaseArchive::open(&path).unwrap();
        let entries = original.entries().unwrap();
        let archive = ArchivePlan {
            original: &original,
            entries: &entries[1..],
            base: &BTreeMap::new(),
            replaced: &BTreeSet::new(),
            opened_dirs: &BTreeMap::new(),
            plan: &Plan::default(),
            record: "",
            mtime: 0,
        };
        let mut out = Vec::new();
        archive.copy_base(&mut out).unwrap();
        let keep = &entries[1];
        assert_eq!(
            out,
            &bytes[keep.offset as usize..(keep.offset + keep.span) as usize]
        );
        for offset in [
            entries[0].data_offset as usize,
            keep.data_offset as usize,
            bytes.len() - 1,
        ] {
            let mut changed = bytes.clone();
            changed[offset] ^= 1;
            fs::write(&path, changed).unwrap();
            let err = archive.copy_base(&mut io::sink()).unwrap_err();
            assert_eq!(
                crate::error::error_code(&err),
                Some("PKG_TOOL_CONTENT_CHANGED")
            );
        }
    }
}
