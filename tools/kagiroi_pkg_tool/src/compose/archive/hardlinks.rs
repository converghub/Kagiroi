//! newc は同じ装置・inode の名前のどれか一つだけに内容を持てる。
//! 入力の区間を先に決め、除外や置換でその名前が消えても別名から同じ内容を読めるようにする。
use super::{BaseArchive, BaseEntry, HEADER, S_IFLNK, copy_exact, pad4, write_padding};
use crate::compose::{DEDUP_MIN_BYTES, READONLY_EXPORTS, RUN_DIRS};
use crate::error::ToolError;
use anyhow::{Result, bail};
use kagiroi_pkg_format::Sha256Digest;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write};

#[derive(Debug, Clone)]
pub(super) struct Link {
    // 入力の見出しと元の名前（詰め物込み）。別名の内容の位置とは独立。
    header_len: u64,
    pub(super) digest: Sha256Digest,
    target: Option<String>,
}

#[derive(Default)]
pub(super) struct Groups(BTreeMap<(u32, u32, u32), Group>);

struct Group {
    links: u32,
    owner: (u32, u32),
    members: Vec<usize>,
}

impl Groups {
    pub(super) fn push(
        &mut self,
        index: usize,
        key: (u32, u32, u32),
        links: u32,
        owner: (u32, u32),
    ) -> Result<()> {
        let group = self.0.entry(key).or_insert_with(|| Group {
            links,
            owner,
            members: Vec::new(),
        });
        if group.links != links || group.owner != owner || group.members.len() >= links as usize {
            bail!("newc のハードリンクの数または所有者が一致しない");
        }
        group.members.push(index);
        Ok(())
    }

    pub(super) fn resolve(self, archive: &BaseArchive, entries: &mut [BaseEntry]) -> Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        let mut fresh = free_inodes(entries);
        for group in self.0.into_values() {
            let first = &entries[group.members[0]];
            // すべてが空なら正しい空ファイルの組として扱い、出力前に台帳と照合する。
            let source = group
                .members
                .iter()
                .map(|&index| &entries[index])
                .find(|entry| entry.size != 0)
                .unwrap_or(first);
            let (offset, size, mode) = (source.data_offset, source.size, source.mode);
            let digest = archive.copy_extent(source, &mut io::sink())?;
            for index in group.members {
                let entry = &mut entries[index];
                if entry.mode != mode
                    || (entry.size != 0
                        && entry.data_offset != offset
                        && (entry.size != size
                            || archive.copy_extent(entry, &mut io::sink())? != digest))
                {
                    bail!(archive.invalid("newc のハードリンクの中身またはモードが一致しない"));
                }
                entry.link = Some(Link {
                    header_len: entry.data_offset - entry.offset,
                    digest,
                    target: None,
                });
                entry.data_offset = offset;
                entry.size = size;
                entry.ino = fresh
                    .next()
                    .ok_or_else(|| archive.invalid("cpio の inode 番号を使い切った"))?;
            }
        }
        Ok(())
    }
}

/// 既存の番号の続きから使い、上限に達したときだけ空き番号を探す。
pub(super) fn free_inodes(entries: &[BaseEntry]) -> impl Iterator<Item = u32> + use<> {
    let taken: BTreeSet<_> = entries.iter().map(|e| e.ino).collect();
    let last = taken.last().copied().unwrap_or(0);
    (u64::from(last) + 1..=u64::from(u32::MAX))
        .map(|n| n as u32)
        .chain((1..=last).filter(move |n| !taken.contains(n)))
}

/// 置換後も残る名前の中から、大きな同一ファイルのリンク先を同じディレクトリ内で選ぶ。
/// 起動コマンドと読み取り専用の公開対象は、必ず独立した通常ファイルにする。
pub(in crate::compose) fn plan_links(
    entries: &mut [BaseEntry],
    replaced: &BTreeSet<String>,
    exported: &BTreeSet<String>,
    rows: &mut BTreeMap<String, String>,
) {
    let mut files: Vec<_> = entries
        .iter_mut()
        .filter(|entry| entry.link.is_some() && !replaced.contains(&entry.name))
        .collect();
    files.sort_by(|a, b| a.name.cmp(&b.name));
    let mut siblings = BTreeMap::new();
    for entry in files {
        let link = entry.link.as_mut().expect("linked files");
        let name = &entry.name;
        if entry.size >= DEDUP_MIN_BYTES
            && entry.mode & 0o6000 == 0
            && !RUN_DIRS.iter().any(|dir| name.starts_with(dir))
            && !exported.contains(name)
            && name != READONLY_EXPORTS
            && name != "usr/lib/chromium/chrome-sandbox"
        {
            let (dir, file) = name.rsplit_once('/').unwrap_or(("", name));
            let key = (entry.data_offset, dir);
            if let Some(target) = siblings.get(&key) {
                link.target = Some(String::from(*target));
                rows.remove(name);
                continue;
            }
            siblings.insert(key, file);
        }
    }
}

impl Link {
    fn output_size(&self, entry: &BaseEntry) -> u64 {
        self.target
            .as_ref()
            .map_or(entry.size, |path| path.len() as u64)
    }

    pub(super) fn span(&self, entry: &BaseEntry) -> u64 {
        let size = self.output_size(entry);
        self.header_len + size + pad4(size)
    }

    pub(super) fn write(
        &self,
        entry: &BaseEntry,
        archive: &BaseArchive,
        source: &mut impl Read,
        out: &mut impl Write,
    ) -> Result<()> {
        let mut header = [0; HEADER];
        source.read_exact(&mut header)?;
        // 所有者、時刻、もとの名前を引き継ぎ、各ファイルを単独で読めるようにする。
        let mode = if self.target.is_some() {
            S_IFLNK | 0o777
        } else {
            entry.mode
        };
        let size = self.output_size(entry);
        for (index, value) in [(0, entry.ino), (1, mode), (4, 1), (6, u32::try_from(size)?)] {
            let start = 6 + index * 8;
            header[start..start + 8].copy_from_slice(format!("{value:08x}").as_bytes());
        }
        out.write_all(&header)?;
        copy_exact(source, out, self.header_len - HEADER as u64)?;
        copy_exact(source, &mut io::sink(), entry.span - self.header_len)?;
        if let Some(target) = &self.target {
            out.write_all(target.as_bytes())?;
        } else if archive.copy_extent(entry, out)? != self.digest {
            bail!(ToolError::ContentChanged {
                path: entry.name.clone()
            });
        }
        write_padding(out, size)
    }
}
