//! 入力（フォルダー、tar、単体のファイル、`.deb`）から木を作る。
//!
//! 中身はその場で [`Objects`] に中身の名前で置き、パスは索引にだけ持つ。入力の中のパスで
//! ディスクに書くことは無いので、tar の中の `a -> /etc` と `a/passwd` のような組み合わせで
//! 木の外に書くことは起きない（その組み合わせは、木の検証で `a/passwd` の親がフォルダーでない
//! として断られる）。
//!
//! 取り込むときの決まり:
//! - `layout = "fhs"` では、絶対パスのリンク先を、根からの意味を変えずに相対に書き換える
//!   （[`kagiroi_pkg_format::tree::fhs_relative_target`]）。`.` や途中の `..` を含む相対のリンク先
//!   （Debian の `usr/bin/X11 -> .` など）も、リンクのあるフォルダーから字面で解いてから同じ形に
//!   書き換える。`prefix` では書き換えず、木の検証で断る。
//! - ハードリンクは、先のファイルと同じ中身の通常のファイルにする。
//! - setuid・setgid の印は木に入れず、パスと印を記録する（説明書きの `[caps]` と照らし合わせる）。
//! - 持ち主、時刻、そのほかの許可は木に入れない。0755 でないフォルダー、0644・0755 以外の
//!   ファイル、root でない持ち主は記録して報告に出す（要るなら準備の宣言で表す）。
//! - `exclude` の前置きに当たるパス（とその下）は取り込まない。
use crate::error::ToolError;
use crate::objects::Objects;
use anyhow::{Context, Result, bail};
use kagiroi_pkg_format::names::tree_path_problem;
use kagiroi_pkg_format::tree::fhs_relative_target;
use kagiroi_pkg_format::{Layout, Tree, TreeEntry, TreeEntryKind};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// 相対のリンク先が木の決まりの形か（空・`.` の区切りが無く、`..` は先頭にだけ）。
fn relative_target_canonical(target: &str) -> bool {
    let mut seen_name = false;
    for component in target.split('/') {
        match component {
            "" | "." => return false,
            ".." if seen_name => return false,
            ".." => {}
            _ => seen_name = true,
        }
    }
    true
}

/// リンクのあるフォルダーから、相対のリンク先を字面で解いて、根からの絶対パスにする（`/` で
/// 始まる）。根より上に出るなら `None`。
fn resolve_lexically(link_path: &str, target: &str) -> Option<String> {
    let mut parts: Vec<&str> = match link_path.rsplit_once('/') {
        Some((parent, _)) => parent.split('/').collect(),
        None => Vec::new(),
    };
    for component in target.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            name => parts.push(name),
        }
    }
    Some(format!("/{}", parts.join("/")))
}

/// 取り込みで木に入らなかったことの記録。
#[derive(Debug, Clone, Default)]
pub struct Notes {
    pub dir_modes: BTreeMap<String, u32>,
    pub file_modes: BTreeMap<String, u32>,
    pub non_root_owners: BTreeSet<String>,
    pub rewritten_links: u64,
    pub normalized_links: u64,
    pub hardlinks: u64,
    pub excluded: u64,
}

impl Notes {
    pub fn to_json(&self) -> Value {
        let modes = |map: &BTreeMap<String, u32>| -> Value {
            map.iter()
                .map(|(path, mode)| (path.clone(), json!(format!("{mode:04o}"))))
                .collect::<serde_json::Map<_, _>>()
                .into()
        };
        json!({
            "dir_modes_not_0755": modes(&self.dir_modes),
            "file_modes_not_0644_0755": modes(&self.file_modes),
            "non_root_owners": self.non_root_owners,
            "rewritten_absolute_links": self.rewritten_links,
            "normalized_relative_links": self.normalized_links,
            "hardlinks_as_files": self.hardlinks,
            "excluded_entries": self.excluded,
        })
    }
}

/// 取り込みの結果。
#[derive(Debug, Clone)]
pub struct Collected {
    pub tree: Tree,
    /// setuid・setgid の印のあるファイル（パス → 印）。
    pub special_modes: BTreeMap<String, u32>,
    /// 書き込みの印の無いファイル。作るときに説明書きの `[setup] readonly` に足す。
    pub readonly: BTreeSet<String>,
    pub notes: Notes,
}

/// 木を作る途中の状態。
pub struct Collector<'a> {
    objects: &'a Objects,
    layout: Layout,
    exclude: Vec<String>,
    entries: BTreeMap<String, TreeEntryKind>,
    special: BTreeMap<String, u32>,
    readonly: BTreeSet<String>,
    notes: Notes,
}

fn non_utf8(path: &Path) -> anyhow::Error {
    ToolError::NonUtf8Path {
        path: path.to_string_lossy().into_owned(),
    }
    .into()
}

fn parent_dirs(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut prefix = String::new();
    let components: Vec<&str> = path.split('/').collect();
    for component in &components[..components.len().saturating_sub(1)] {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(component);
        out.push(prefix.clone());
    }
    out
}

/// tar の項目のパスを木のパスにする。根（`.`）と外す前置きのフォルダーそのものは `None`。
pub fn member_path(raw: &str, strip_prefix: Option<&str>) -> Result<Option<String>> {
    let mut text = raw;
    while let Some(rest) = text.strip_prefix("./") {
        text = rest;
    }
    let text = text.trim_end_matches('/');
    if text.is_empty() || text == "." {
        return Ok(None);
    }
    let Some(prefix) = strip_prefix else {
        return Ok(Some(text.to_string()));
    };
    if text == prefix {
        return Ok(None);
    }
    match text
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_prefix('/'))
    {
        Some(rest) => Ok(Some(rest.to_string())),
        None => bail!(ToolError::StripPrefix {
            path: text.to_string(),
        }),
    }
}

impl<'a> Collector<'a> {
    pub fn new(objects: &'a Objects, layout: Layout, exclude: &[String]) -> Self {
        Self {
            objects,
            layout,
            exclude: exclude.to_vec(),
            entries: BTreeMap::new(),
            special: BTreeMap::new(),
            readonly: BTreeSet::new(),
            notes: Notes::default(),
        }
    }

    fn excluded(&self, path: &str) -> bool {
        self.exclude.iter().any(|prefix| {
            path == prefix
                || path
                    .strip_prefix(prefix.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
        })
    }

    /// 項目を 1 つ足す。`mode` は元の許可（無ければ見ない）。
    fn add(&mut self, path: String, kind: TreeEntryKind, mode: Option<u32>) -> Result<()> {
        if self.excluded(&path) {
            self.notes.excluded += 1;
            return Ok(());
        }
        if let Some(reason) = tree_path_problem(&path) {
            bail!(kagiroi_pkg_format::Error::TreePath { path, reason });
        }
        let kind = match kind {
            TreeEntryKind::Symlink { target }
                if target.starts_with('/') && self.layout == Layout::Fhs =>
            {
                self.notes.rewritten_links += 1;
                TreeEntryKind::Symlink {
                    target: fhs_relative_target(&path, &target)?,
                }
            }
            TreeEntryKind::Symlink { target }
                if self.layout == Layout::Fhs && !relative_target_canonical(&target) =>
            {
                let absolute = resolve_lexically(&path, &target).ok_or_else(|| {
                    kagiroi_pkg_format::Error::TreeSymlink {
                        path: path.clone(),
                        target: target.clone(),
                        reason: "木の外を指す",
                    }
                })?;
                self.notes.normalized_links += 1;
                TreeEntryKind::Symlink {
                    target: fhs_relative_target(&path, &absolute)?,
                }
            }
            other => other,
        };
        let readonly = matches!(kind, TreeEntryKind::File { .. })
            && mode.is_some_and(|mode| mode & 0o222 == 0);
        if let Some(mode) = mode {
            match &kind {
                TreeEntryKind::Directory => {
                    if mode & 0o7777 != 0o755 {
                        self.notes.dir_modes.insert(path.clone(), mode & 0o7777);
                    }
                }
                TreeEntryKind::File { .. } => {
                    let special = mode & 0o6000;
                    if special != 0 {
                        self.special.insert(path.clone(), special);
                    }
                    if !matches!(mode & 0o777, 0o644 | 0o755 | 0o444 | 0o555) {
                        self.notes.file_modes.insert(path.clone(), mode & 0o7777);
                    }
                }
                TreeEntryKind::Symlink { .. } => {}
            }
        }
        match self.entries.get(&path) {
            None => {
                if readonly {
                    self.readonly.insert(path.clone());
                }
                self.entries.insert(path, kind);
            }
            // 同じものが 2 度あって、片方に書き込みの印があれば、書き込める方に寄せる。
            Some(existing) if *existing == kind => {
                if !readonly {
                    self.readonly.remove(&path);
                }
            }
            Some(_) => bail!(kagiroi_pkg_format::Error::TreeDuplicate { path }),
        }
        Ok(())
    }

    /// 手元のフォルダーを取り込む（シンボリックリンクはたどらない）。
    pub fn add_dir(&mut self, root: &Path) -> Result<()> {
        self.walk(root, "")
    }

    fn walk(&mut self, root: &Path, rel: &str) -> Result<()> {
        let dir = if rel.is_empty() {
            root.to_path_buf()
        } else {
            root.join(rel)
        };
        let mut names = Vec::new();
        for item in fs::read_dir(&dir).with_context(|| format!("read_dir {}", dir.display()))? {
            let item = item?;
            let name = item.file_name();
            let name = name.to_str().ok_or_else(|| non_utf8(&item.path()))?;
            names.push(name.to_string());
        }
        names.sort();
        for name in names {
            let child = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            let full = root.join(&child);
            let meta = fs::symlink_metadata(&full)?;
            let mode = meta.permissions().mode();
            let kind = meta.file_type();
            if kind.is_dir() {
                self.add(child.clone(), TreeEntryKind::Directory, Some(mode))?;
                self.walk(root, &child)?;
            } else if kind.is_file() {
                let mut file = BufReader::new(File::open(&full)?);
                let (size, sha256) = self.objects.put(&mut file)?;
                self.add(
                    child,
                    TreeEntryKind::File {
                        size,
                        sha256,
                        executable: mode & 0o111 != 0,
                    },
                    Some(mode),
                )?;
            } else if kind.is_symlink() {
                let target = fs::read_link(&full)?;
                let target = target.to_str().ok_or_else(|| non_utf8(&full))?.to_string();
                self.add(child, TreeEntryKind::Symlink { target }, None)?;
            } else {
                bail!(ToolError::SpecialFile { path: child });
            }
        }
        Ok(())
    }

    /// 単体のファイルを木の `as_path` に置く。`force_exec` なら元の許可によらず実行の印を付ける
    /// （取得したままのファイルは実行の印を持たないことがある）。
    pub fn add_file(&mut self, path: &Path, as_path: &str, force_exec: bool) -> Result<()> {
        let mode = fs::metadata(path)?.permissions().mode() | if force_exec { 0o111 } else { 0 };
        let mut file = BufReader::new(File::open(path)?);
        let (size, sha256) = self.objects.put(&mut file)?;
        self.add(
            as_path.to_string(),
            TreeEntryKind::File {
                size,
                sha256,
                executable: mode & 0o111 != 0,
            },
            Some(mode),
        )
    }

    /// tar を取り込む。
    pub fn add_tar(&mut self, reader: impl Read, strip_prefix: Option<&str>) -> Result<()> {
        let mut archive = tar::Archive::new(reader);
        for member in archive.entries()? {
            let mut member = member?;
            let kind = member.header().entry_type();
            if matches!(
                kind,
                tar::EntryType::XGlobalHeader
                    | tar::EntryType::XHeader
                    | tar::EntryType::GNULongName
                    | tar::EntryType::GNULongLink
            ) {
                continue;
            }
            let raw = member.path()?.into_owned();
            let raw = raw.to_str().ok_or_else(|| non_utf8(&raw))?.to_string();
            let Some(rel) = member_path(&raw, strip_prefix)? else {
                continue;
            };
            let header = member.header();
            // 持ち主は木に入れないので、読めない欄は記録しないだけにする。
            if header.uid().unwrap_or(0) != 0 || header.gid().unwrap_or(0) != 0 {
                self.notes.non_root_owners.insert(rel.clone());
            }
            if kind.is_dir() {
                let mode = header.mode()?;
                self.add(rel, TreeEntryKind::Directory, Some(mode))?;
            } else if kind.is_file() || kind == tar::EntryType::Continuous {
                let mode = header.mode()?;
                let (size, sha256) = self.objects.put(&mut member)?;
                self.add(
                    rel,
                    TreeEntryKind::File {
                        size,
                        sha256,
                        executable: mode & 0o111 != 0,
                    },
                    Some(mode),
                )?;
            } else if kind.is_symlink() {
                let target = member
                    .link_name()?
                    .ok_or_else(|| ToolError::SpecialFile { path: rel.clone() })?;
                let target = target
                    .to_str()
                    .ok_or_else(|| non_utf8(&target))?
                    .to_string();
                self.add(rel, TreeEntryKind::Symlink { target }, None)?;
            } else if kind.is_hard_link() {
                let target = member
                    .link_name()?
                    .ok_or_else(|| ToolError::HardLink { path: rel.clone() })?;
                let target = target
                    .to_str()
                    .ok_or_else(|| non_utf8(&target))?
                    .to_string();
                let target = member_path(&target, strip_prefix)?
                    .ok_or_else(|| ToolError::HardLink { path: rel.clone() })?;
                let Some(TreeEntryKind::File {
                    size,
                    sha256,
                    executable,
                }) = self.entries.get(&target).cloned()
                else {
                    bail!(ToolError::HardLink { path: rel });
                };
                self.notes.hardlinks += 1;
                if let Some(bits) = self.special.get(&target).copied() {
                    self.special.insert(rel.clone(), bits);
                }
                let readonly = self.readonly.contains(&target);
                self.add(
                    rel.clone(),
                    TreeEntryKind::File {
                        size,
                        sha256,
                        executable,
                    },
                    None,
                )?;
                if readonly && self.entries.contains_key(&rel) {
                    self.readonly.insert(rel);
                }
            } else {
                bail!(ToolError::SpecialFile { path: rel });
            }
        }
        Ok(())
    }

    /// 無い親をフォルダーとして足し、木を検証する。親がファイルやリンクとしてあるときは足さず、
    /// 検証で断る。
    pub fn finish(mut self) -> Result<Collected> {
        let mut implied = BTreeSet::new();
        for path in self.entries.keys() {
            for dir in parent_dirs(path) {
                if !self.entries.contains_key(&dir) {
                    implied.insert(dir);
                }
            }
        }
        for dir in implied {
            self.entries.insert(dir, TreeEntryKind::Directory);
        }
        let tree = Tree::new(
            self.entries
                .into_iter()
                .map(|(path, kind)| TreeEntry { path, kind })
                .collect(),
        )?;
        Ok(Collected {
            tree,
            special_modes: self.special,
            readonly: self.readonly,
            notes: self.notes,
        })
    }
}

/// tar のファイルを開く（gzip で縮めたものも可）。
pub fn open_tar_file(path: &Path) -> Result<Box<dyn Read>> {
    let mut file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut magic = [0u8; 2];
    let gz = file.read(&mut magic)? == 2 && magic == [0x1f, 0x8b];
    let file = BufReader::new(File::open(path)?);
    Ok(if gz {
        Box::new(flate2::read::GzDecoder::new(file))
    } else {
        Box::new(file)
    })
}
