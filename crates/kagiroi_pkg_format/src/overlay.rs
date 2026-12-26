//! `layout = "fhs"` のパッケージを重ねて Linux の根を作る。
//!
//! 重ねる順はパッケージの名前の順で、結果は渡す順によらない。決まりは次のとおり。
//!
//! - 同じパスにフォルダーどうしが来るのは、そのまま 1 つのフォルダーにする。
//! - 同じパスに同じ中身（同じ種類、同じ SHA-256・大きさ・実行の印、同じリンク先）が来るのは許す。
//! - それ以外で同じパスに違うものが来たら断る。ただし、一方の説明書きの `replaces` にもう一方の
//!   名前があれば、`replaces` を書いた側を使う（フォルダーと、フォルダーでないものの入れ替えは
//!   `replaces` があっても断る）。
//! - setuid・setgid は、重ねたあとのそのパスのファイルが、宣言したパッケージのものであること。
//! - 準備の宣言は合わせる。同じ名前の利用者・グループ、同じパスの許可は、同じ内容なら 1 つに
//!   し、違えば断る。違う名前で同じ番号を使うのも断る。
//!
//! 宣言から作るファイル（`/etc/passwd` など）は、[`Overlay::add_generated_file`] で、まだ無い
//! パスにだけ足せる。
use crate::digest::Sha256Digest;
use crate::error::Error;
use crate::manifest::{Layout, Manifest};
use crate::setup::{Generator, GroupDecl, ModeDecl, UserDecl};
use crate::tree::{Tree, TreeEntry, TreeEntryKind};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// 重ねる 1 つのパッケージ。
#[derive(Clone, Copy)]
pub struct OverlayInput<'a> {
    pub manifest: &'a Manifest,
    pub tree: &'a Tree,
}

/// 重ねた結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overlay {
    /// パスと、その項目と、それを持つパッケージの名前（生成したものは `generated:<名前>`）。
    entries: BTreeMap<String, (TreeEntryKind, String)>,
    /// setuid で置くファイル（パスの順）。
    pub setuid: Vec<String>,
    /// setgid で置くファイル（パスの順）。
    pub setgid: Vec<String>,
    /// 書き込みの印を付けないファイル（パスの順）。
    pub readonly: Vec<String>,
    /// 決まった許可のフォルダー（パスの順）。
    pub dirs: Vec<ModeDecl>,
    /// 空のファイル（パスの順）。
    pub empty_files: Vec<ModeDecl>,
    pub users: Vec<UserDecl>,
    pub groups: Vec<GroupDecl>,
    pub generate: Vec<Generator>,
    /// 重ねたパッケージの名前（名前の順）。
    pub packages: Vec<String>,
}

fn overlay_conflict(path: &str, first: &str, second: &str, reason: &'static str) -> Error {
    Error::OverlayConflict {
        path: path.to_string(),
        first: first.to_string(),
        second: second.to_string(),
        reason,
    }
}

/// `fhs` のパッケージを重ねる。`prefix` のものは無視する。
pub fn overlay(inputs: &[OverlayInput<'_>]) -> Result<Overlay, Error> {
    let mut sorted: Vec<OverlayInput<'_>> = inputs
        .iter()
        .copied()
        .filter(|input| input.manifest.layout == Layout::Fhs)
        .collect();
    sorted.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
    for pair in sorted.windows(2) {
        if pair[0].manifest.name == pair[1].manifest.name {
            return Err(Error::Duplicate {
                what: "重ねるパッケージの名前",
                value: pair[0].manifest.name.clone(),
            });
        }
    }
    let replaces = |winner: &str, loser: &str| -> bool {
        sorted
            .iter()
            .find(|input| input.manifest.name == winner)
            .is_some_and(|input| input.manifest.replaces.iter().any(|name| name == loser))
    };

    let mut entries: BTreeMap<String, (TreeEntryKind, String)> = BTreeMap::new();
    for input in &sorted {
        let name = &input.manifest.name;
        for entry in input.tree.entries() {
            let Some((existing, owner)) = entries.get(&entry.path) else {
                entries.insert(entry.path.clone(), (entry.kind.clone(), name.clone()));
                continue;
            };
            if *existing == entry.kind {
                continue;
            }
            let dir_involved =
                *existing == TreeEntryKind::Directory || entry.kind == TreeEntryKind::Directory;
            if !dir_involved && replaces(name, owner) {
                entries.insert(entry.path.clone(), (entry.kind.clone(), name.clone()));
            } else if !dir_involved && replaces(owner, name) {
                // 先に入ったほうが優先する。
            } else {
                return Err(overlay_conflict(
                    &entry.path,
                    owner,
                    name,
                    if dir_involved {
                        "フォルダーとフォルダーでないものが重なる"
                    } else {
                        "同じパスに違う中身が来る"
                    },
                ));
            }
        }
    }

    let mut result = Overlay {
        entries,
        setuid: Vec::new(),
        readonly: Vec::new(),
        setgid: Vec::new(),
        dirs: Vec::new(),
        empty_files: Vec::new(),
        users: Vec::new(),
        groups: Vec::new(),
        generate: Vec::new(),
        packages: sorted.iter().map(|i| i.manifest.name.clone()).collect(),
    };

    for input in &sorted {
        let manifest = input.manifest;
        let name = &manifest.name;
        for (paths, target) in [
            (&manifest.caps.setuid, &mut result.setuid),
            (&manifest.caps.setgid, &mut result.setgid),
            (&manifest.setup.readonly, &mut result.readonly),
        ] {
            for path in paths {
                match result.entries.get(path) {
                    Some((TreeEntryKind::File { .. }, owner)) if owner == name => {}
                    Some((_, owner)) => {
                        return Err(overlay_conflict(
                            path,
                            owner,
                            name,
                            "setuid・setgid・読み取り専用を宣言したファイルが、宣言したパッケージのものでない",
                        ));
                    }
                    None => return Err(Error::TreeEntryMissing { path: path.clone() }),
                }
                if !target.contains(path) {
                    target.push(path.clone());
                }
            }
        }
        for (decls, target, is_dir) in [
            (&manifest.setup.dirs, &mut result.dirs, true),
            (&manifest.setup.empty_files, &mut result.empty_files, false),
        ] {
            for decl in decls {
                if let Some(seen) = target.iter().find(|d: &&ModeDecl| d.path == decl.path) {
                    if seen.mode != decl.mode {
                        return Err(overlay_conflict(
                            &decl.path,
                            "（ほかのパッケージの宣言）",
                            name,
                            "同じパスに違う許可が宣言されている",
                        ));
                    }
                    continue;
                }
                match result.entries.get(&decl.path) {
                    Some((TreeEntryKind::Directory, _)) if is_dir => {}
                    Some((_, owner)) => {
                        return Err(overlay_conflict(
                            &decl.path,
                            owner,
                            name,
                            "準備で作るパスが、ほかの中身と重なる",
                        ));
                    }
                    None => {}
                }
                target.push(decl.clone());
            }
        }
        for user in &manifest.setup.users {
            if let Some(seen) = result.users.iter().find(|u| u.name == user.name) {
                if seen != user {
                    return Err(overlay_conflict(
                        "etc/passwd",
                        &seen.name,
                        name,
                        "同じ名前の利用者が違う内容で宣言されている",
                    ));
                }
                continue;
            }
            if result.users.iter().any(|u| u.uid == user.uid) {
                return Err(overlay_conflict(
                    "etc/passwd",
                    &user.name,
                    name,
                    "違う名前の利用者が同じ番号を使う",
                ));
            }
            result.users.push(user.clone());
        }
        for group in &manifest.setup.groups {
            if let Some(seen) = result.groups.iter().find(|g| g.name == group.name) {
                if seen != group {
                    return Err(overlay_conflict(
                        "etc/group",
                        &seen.name,
                        name,
                        "同じ名前のグループが違う内容で宣言されている",
                    ));
                }
                continue;
            }
            if result.groups.iter().any(|g| g.gid == group.gid) {
                return Err(overlay_conflict(
                    "etc/group",
                    &group.name,
                    name,
                    "違う名前のグループが同じ番号を使う",
                ));
            }
            result.groups.push(group.clone());
        }
        for generator in &manifest.setup.generate {
            if !result.generate.contains(generator) {
                result.generate.push(*generator);
            }
        }
    }
    result.setuid.sort();
    result.setgid.sort();
    result.readonly.sort();
    result.dirs.sort();
    result.empty_files.sort();
    result.users.sort_by(|a, b| a.name.cmp(&b.name));
    result.groups.sort_by(|a, b| a.name.cmp(&b.name));
    result.generate.sort();

    // 宣言したフォルダーで木に無いものは（無い親も含めて）足す。空のファイルも足す。
    for decl in result.dirs.clone() {
        result.ensure_parents(&decl.path, "setup")?;
        result
            .entries
            .entry(decl.path.clone())
            .or_insert((TreeEntryKind::Directory, "setup".to_string()));
    }
    for decl in result.empty_files.clone() {
        result.add_generated_file(&decl.path, 0, Sha256Digest::of(b""), false, "setup")?;
    }
    // 親のフォルダーがそろっているか（宣言したパスの親も含めて）を確かめる。
    result.tree()?;
    Ok(result)
}

impl Overlay {
    /// 重ねた木。
    pub fn tree(&self) -> Result<Tree, Error> {
        Tree::new(
            self.entries
                .iter()
                .map(|(path, (kind, _))| TreeEntry {
                    path: path.clone(),
                    kind: kind.clone(),
                })
                .collect(),
        )
    }

    /// パスを持つパッケージの名前。
    pub fn owner(&self, path: &str) -> Option<&str> {
        self.entries.get(path).map(|(_, owner)| owner.as_str())
    }

    /// パスの項目。
    pub fn get(&self, path: &str) -> Option<&TreeEntryKind> {
        self.entries.get(path).map(|(kind, _)| kind)
    }

    /// `path` の親のフォルダーで無いものを足す。親がフォルダーでないものとしてあれば断る。
    fn ensure_parents(&mut self, path: &str, generator: &str) -> Result<(), Error> {
        let mut prefix = String::new();
        let components: Vec<&str> = path.split('/').collect();
        for component in &components[..components.len().saturating_sub(1)] {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(component);
            match self.entries.get(&prefix) {
                Some((TreeEntryKind::Directory, _)) => {}
                Some((_, owner)) => {
                    return Err(overlay_conflict(
                        &prefix,
                        owner,
                        generator,
                        "宣言から作るパスの親がフォルダーでない",
                    ));
                }
                None => {
                    self.entries.insert(
                        prefix.clone(),
                        (TreeEntryKind::Directory, format!("generated:{generator}")),
                    );
                }
            }
        }
        Ok(())
    }

    /// 宣言から作ったファイルを足す（無い親のフォルダーも足す）。もうあるパスには足せない。
    pub fn add_generated_file(
        &mut self,
        path: &str,
        size: u64,
        sha256: Sha256Digest,
        executable: bool,
        generator: &str,
    ) -> Result<(), Error> {
        if let Some(owner) = self.owner(path) {
            return Err(overlay_conflict(
                path,
                owner,
                generator,
                "宣言から作るファイルが、パッケージの中身と重なる",
            ));
        }
        self.ensure_parents(path, generator)?;
        self.entries.insert(
            path.to_string(),
            (
                TreeEntryKind::File {
                    size,
                    sha256,
                    executable,
                },
                format!("generated:{generator}"),
            ),
        );
        Ok(())
    }
}
