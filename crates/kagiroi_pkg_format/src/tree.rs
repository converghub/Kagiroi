//! パッケージの木と、そのハッシュ（`kagiroi-pkg-tree-v1`）。
//!
//! 木は、根からの相対パスを持つ項目の並び。項目はフォルダー、ファイル、シンボリックリンクの
//! 3 種類だけ。ハッシュに入れるのは、パス、種類、ファイルの実行の印・大きさ・中身の SHA-256、
//! シンボリックリンクのリンク先の文字列だけで、持ち主、時刻、ほかの許可の印、拡張属性、
//! ハードリンクのつながりは入れない。根のフォルダーそのものは項目にしない。
//!
//! 符号化（すべて小さい方から並べる整数）:
//!
//! ```text
//! "kagiroi-pkg-tree-v1\0"            20 バイト
//! 項目の数                            u64
//! 項目ごと（パスのバイト列の辞書順）:
//!   種類                              u8  1 = フォルダー, 2 = ファイル, 3 = シンボリックリンク
//!   パスの長さ                        u32
//!   パス（UTF-8）
//!   ファイルなら: 実行の印 u8（0 / 1）、大きさ u64、中身の SHA-256 32 バイト
//!   リンクなら:   リンク先の長さ u32、リンク先（UTF-8）
//! ```
//!
//! 木のハッシュはこの符号化の SHA-256。長さを前に置くので、どのパスにどんな文字が
//! 入っていても区切りが曖昧にならない。並び順はバイト列の辞書順に決めてあり、項目を渡す
//! 順番によらない。
use crate::digest::Sha256Digest;
use crate::error::Error;
use crate::names::{MAX_SYMLINK_TARGET_BYTES, MAX_TREE_COMPONENT_BYTES, tree_path_problem};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use sha2::{Digest as _, Sha256};

/// 符号化の先頭。版を変えるときはここを変える。
pub const TREE_ENCODING_MAGIC_V1: &[u8; 20] = b"kagiroi-pkg-tree-v1\0";
/// 1 つの木に入れられる項目の数の上限。
pub const MAX_TREE_ENTRIES: usize = 1 << 20;
/// シンボリックリンクをたどる回数の上限（Linux の ELOOP と同じ 40）。
pub const MAX_SYMLINK_HOPS: u32 = 40;

const TAG_DIRECTORY: u8 = 1;
const TAG_FILE: u8 = 2;
const TAG_SYMLINK: u8 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeEntryKind {
    Directory,
    File {
        size: u64,
        sha256: Sha256Digest,
        executable: bool,
    },
    Symlink {
        target: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub path: String,
    pub kind: TreeEntryKind,
}

/// 検証済みの木。項目はパスの辞書順に並んでいる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tree {
    entries: Vec<TreeEntry>,
}

/// 木の中の数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TreeStats {
    pub directories: u64,
    pub files: u64,
    pub symlinks: u64,
    pub file_bytes: u64,
}

impl Tree {
    /// 項目の並びを検証して木にする。並び順は問わない。
    ///
    /// 断るもの: 同じパスの重複、決まりに合わないパス、親のフォルダーが無い項目、木の外を指す・
    /// 決まりに合わないシンボリックリンク。大文字と小文字だけが違うパスは許す（Linux のパッケージに
    /// 実際にある）。置き場では木を本物のフォルダーとして置かず、索引と中身で持つ。
    pub fn new(mut entries: Vec<TreeEntry>) -> Result<Self, Error> {
        if entries.len() > MAX_TREE_ENTRIES {
            return Err(Error::TreePath {
                path: String::new(),
                reason: "項目が多すぎる",
            });
        }
        entries.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
        for pair in entries.windows(2) {
            if pair[0].path == pair[1].path {
                return Err(Error::TreeDuplicate {
                    path: pair[0].path.clone(),
                });
            }
        }
        for entry in &entries {
            if let Some(reason) = tree_path_problem(&entry.path) {
                return Err(Error::TreePath {
                    path: entry.path.clone(),
                    reason,
                });
            }
        }
        let tree = Self { entries };
        for entry in &tree.entries {
            if let Some((parent, _)) = entry.path.rsplit_once('/') {
                match tree.get(parent) {
                    Some(TreeEntry {
                        kind: TreeEntryKind::Directory,
                        ..
                    }) => {}
                    _ => {
                        return Err(Error::TreeMissingParent {
                            path: entry.path.clone(),
                        });
                    }
                }
            }
            if let TreeEntryKind::Symlink { target } = &entry.kind {
                check_symlink(&entry.path, target)?;
            }
        }
        Ok(tree)
    }

    pub fn entries(&self) -> &[TreeEntry] {
        &self.entries
    }

    pub fn get(&self, path: &str) -> Option<&TreeEntry> {
        self.entries
            .binary_search_by(|entry| entry.path.as_bytes().cmp(path.as_bytes()))
            .ok()
            .map(|index| &self.entries[index])
    }

    pub fn stats(&self) -> TreeStats {
        let mut stats = TreeStats::default();
        for entry in &self.entries {
            match &entry.kind {
                TreeEntryKind::Directory => stats.directories += 1,
                TreeEntryKind::File { size, .. } => {
                    stats.files += 1;
                    stats.file_bytes = stats.file_bytes.saturating_add(*size);
                }
                TreeEntryKind::Symlink { .. } => stats.symlinks += 1,
            }
        }
        stats
    }

    fn write_encoding(&self, sink: &mut impl FnMut(&[u8])) {
        fn with_len(sink: &mut impl FnMut(&[u8]), bytes: &[u8]) {
            sink(&(bytes.len() as u32).to_le_bytes());
            sink(bytes);
        }
        sink(TREE_ENCODING_MAGIC_V1);
        sink(&(self.entries.len() as u64).to_le_bytes());
        for entry in &self.entries {
            match &entry.kind {
                TreeEntryKind::Directory => {
                    sink(&[TAG_DIRECTORY]);
                    with_len(sink, entry.path.as_bytes());
                }
                TreeEntryKind::File {
                    size,
                    sha256,
                    executable,
                } => {
                    sink(&[TAG_FILE]);
                    with_len(sink, entry.path.as_bytes());
                    sink(&[u8::from(*executable)]);
                    sink(&size.to_le_bytes());
                    sink(&sha256.0);
                }
                TreeEntryKind::Symlink { target } => {
                    sink(&[TAG_SYMLINK]);
                    with_len(sink, entry.path.as_bytes());
                    with_len(sink, target.as_bytes());
                }
            }
        }
    }

    /// 符号化したバイト列（ハッシュの対象そのもの）。
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write_encoding(&mut |bytes| out.extend_from_slice(bytes));
        out
    }

    /// 符号化したバイト列（索引）から木を読む。項目の並び、長さ、種類の値、検証、もう一度
    /// 符号化して同じバイト列になることを確かめる。
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let bad = |reason| Error::TreePath {
            path: String::new(),
            reason,
        };
        let mut cursor = Cursor { bytes, at: 0 };
        if cursor.take(TREE_ENCODING_MAGIC_V1.len()) != Some(&TREE_ENCODING_MAGIC_V1[..]) {
            return Err(bad("木の索引の先頭が kagiroi-pkg-tree-v1 でない"));
        }
        let count = cursor
            .u64()
            .ok_or_else(|| bad("木の索引が途中で切れている"))?;
        if count > MAX_TREE_ENTRIES as u64 {
            return Err(bad("項目が多すぎる"));
        }
        let mut entries = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let tag = cursor
                .u8()
                .ok_or_else(|| bad("木の索引が途中で切れている"))?;
            let path = cursor
                .text()
                .ok_or_else(|| bad("木の索引のパスが読めない"))?;
            let kind = match tag {
                TAG_DIRECTORY => TreeEntryKind::Directory,
                TAG_FILE => {
                    let executable = match cursor.u8() {
                        Some(0) => false,
                        Some(1) => true,
                        _ => return Err(bad("実行の印が 0 か 1 でない")),
                    };
                    let size = cursor
                        .u64()
                        .ok_or_else(|| bad("木の索引が途中で切れている"))?;
                    let digest = cursor
                        .take(32)
                        .ok_or_else(|| bad("木の索引が途中で切れている"))?;
                    let mut sha256 = [0u8; 32];
                    sha256.copy_from_slice(digest);
                    TreeEntryKind::File {
                        size,
                        sha256: Sha256Digest(sha256),
                        executable,
                    }
                }
                TAG_SYMLINK => TreeEntryKind::Symlink {
                    target: cursor.text().ok_or_else(|| bad("リンク先が読めない"))?,
                },
                _ => return Err(bad("知らない種類の項目")),
            };
            entries.push(TreeEntry { path, kind });
        }
        if cursor.at != bytes.len() {
            return Err(bad("木の索引のあとに余計なバイトがある"));
        }
        let tree = Self::new(entries)?;
        if tree.encode() != bytes {
            return Err(Error::NonCanonical {
                what: "木の索引"
            });
        }
        Ok(tree)
    }

    /// 木のハッシュ。
    pub fn digest(&self) -> Sha256Digest {
        let mut hasher = Sha256::new();
        self.write_encoding(&mut |bytes| hasher.update(bytes));
        let mut out = [0u8; 32];
        out.copy_from_slice(&hasher.finalize());
        Sha256Digest(out)
    }

    /// パスをたどる。途中と最後のシンボリックリンクは木の中でたどる。結果はフォルダーか
    /// ファイル。
    pub fn resolve(&self, path: &str) -> Result<&TreeEntry, Error> {
        if let Some(reason) = tree_path_problem(path) {
            return Err(Error::TreePath {
                path: path.to_string(),
                reason,
            });
        }
        let missing = || Error::TreeEntryMissing {
            path: path.to_string(),
        };
        let mut resolved: Vec<String> = Vec::new();
        let mut pending: Vec<String> = path.split('/').rev().map(String::from).collect();
        let mut hops = 0u32;
        while let Some(component) = pending.pop() {
            if component == ".." {
                // 検証済みの木ではリンクが根より上を指せないので、ここで空になることは無い。
                resolved.pop().ok_or_else(missing)?;
                continue;
            }
            resolved.push(component);
            let joined = resolved.join("/");
            let entry = self.get(&joined).ok_or_else(missing)?;
            match &entry.kind {
                TreeEntryKind::Directory => {}
                TreeEntryKind::File { .. } => {
                    if !pending.is_empty() {
                        return Err(missing());
                    }
                }
                TreeEntryKind::Symlink { target } => {
                    hops += 1;
                    if hops > MAX_SYMLINK_HOPS {
                        return Err(Error::TreeSymlinkLoop {
                            path: path.to_string(),
                        });
                    }
                    resolved.pop();
                    pending.extend(target.split('/').rev().map(String::from));
                }
            }
        }
        let joined = resolved.join("/");
        if joined.is_empty() {
            // 根のフォルダー。項目としては持たない。
            return Err(Error::TreeEntryNotFile {
                path: path.to_string(),
            });
        }
        self.get(&joined).ok_or_else(missing)
    }

    /// パスをたどってファイルを得る。
    pub fn resolve_file(&self, path: &str) -> Result<&TreeEntry, Error> {
        let entry = self.resolve(path)?;
        match entry.kind {
            TreeEntryKind::File { .. } => Ok(entry),
            _ => Err(Error::TreeEntryNotFile {
                path: path.to_string(),
            }),
        }
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(len)?;
        let out = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(out)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u64(&mut self) -> Option<u64> {
        let mut out = [0u8; 8];
        out.copy_from_slice(self.take(8)?);
        Some(u64::from_le_bytes(out))
    }

    fn text(&mut self) -> Option<String> {
        let mut len = [0u8; 4];
        len.copy_from_slice(self.take(4)?);
        let len = u32::from_le_bytes(len) as usize;
        core::str::from_utf8(self.take(len)?).ok().map(String::from)
    }
}

/// `layout = "fhs"` の木で、絶対パスのリンク先を、リンクのある場所からの相対のリンク先に
/// 書き換える。木の根が Linux の根（`/`）なので、意味は変わらない（リンクのあるフォルダーまでの
/// 途中は本物のフォルダーで、共通の祖先まで `..` で上ってから下りるのは、根から下りるのと同じ）。
///
/// 書き換えたリンク先は [`Tree::new`] の決まり（`..` は先頭だけ、深さまで）をそのまま満たす。
/// 絶対パスに `.`・`..`・空の区切りがあるもの、根そのものを指す根の直下のリンクは断る。
pub fn fhs_relative_target(link_path: &str, absolute: &str) -> Result<String, Error> {
    let fail = |reason| Error::TreeSymlink {
        path: link_path.to_string(),
        target: absolute.to_string(),
        reason,
    };
    let rest = absolute
        .strip_prefix('/')
        .ok_or_else(|| fail("絶対パスでない"))?;
    let target: Vec<&str> = if rest.is_empty() {
        Vec::new()
    } else {
        rest.split('/').collect()
    };
    if target
        .iter()
        .any(|c| c.is_empty() || *c == "." || *c == "..")
    {
        return Err(fail("絶対パスのリンク先に `.`・`..`・空の区切りがある"));
    }
    let parent: Vec<&str> = match link_path.rsplit_once('/') {
        Some((parent, _)) => parent.split('/').collect(),
        None => Vec::new(),
    };
    let mut common = parent
        .iter()
        .zip(&target)
        .take_while(|(a, b)| a == b)
        .count();
    // リンク先がリンクのあるフォルダーそのもの（または祖先）のときは、1 つ上ってから名前で下りる。
    if common == target.len() && common > 0 {
        common -= 1;
    }
    let ups = parent.len() - common;
    let mut out = String::new();
    for _ in 0..ups {
        if !out.is_empty() {
            out.push('/');
        }
        out.push_str("..");
    }
    for component in &target[common..] {
        if !out.is_empty() {
            out.push('/');
        }
        out.push_str(component);
    }
    if out.is_empty() {
        return Err(fail("根の直下のリンクが根そのものを指している"));
    }
    Ok(out)
}

/// シンボリックリンクの決まり。
///
/// リンク先は相対パスで、先頭にだけ `..` を置ける（`../lib/x` は可、`a/../b` は不可）。`..` の数は
/// リンクのあるフォルダーの深さまで。こうすると、どのリンクをどの順でたどっても木の根より
/// 上に出られない（途中のリンクのリンク先も同じ決まりで木の中に収まるため）。
fn check_symlink(path: &str, target: &str) -> Result<(), Error> {
    let fail = |reason| Error::TreeSymlink {
        path: path.to_string(),
        target: target.to_string(),
        reason,
    };
    if target.is_empty() {
        return Err(fail("リンク先が空"));
    }
    if target.len() > MAX_SYMLINK_TARGET_BYTES {
        return Err(fail("リンク先が長すぎる"));
    }
    if target.starts_with('/') {
        return Err(fail("絶対パスの先（木の外）"));
    }
    if target.chars().any(|c| (c as u32) < 0x20 || c == '\u{7f}') {
        return Err(fail("リンク先に制御文字がある"));
    }
    let depth = path.matches('/').count();
    let mut ups = 0usize;
    let mut seen_name = false;
    for component in target.split('/') {
        match component {
            "" => return Err(fail("リンク先に空の区切りがある")),
            "." => return Err(fail("リンク先に `.` の区切りがある")),
            ".." => {
                if seen_name {
                    return Err(fail("`..` はリンク先の先頭にだけ置ける"));
                }
                ups += 1;
            }
            name => {
                if name.len() > MAX_TREE_COMPONENT_BYTES {
                    return Err(fail("リンク先の区切りが長すぎる"));
                }
                seen_name = true;
            }
        }
    }
    if ups > depth {
        return Err(fail("木の外を指す"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn dir(path: &str) -> TreeEntry {
        TreeEntry {
            path: path.into(),
            kind: TreeEntryKind::Directory,
        }
    }

    fn file(path: &str, content: &[u8], executable: bool) -> TreeEntry {
        TreeEntry {
            path: path.into(),
            kind: TreeEntryKind::File {
                size: content.len() as u64,
                sha256: Sha256Digest::of(content),
                executable,
            },
        }
    }

    fn link(path: &str, target: &str) -> TreeEntry {
        TreeEntry {
            path: path.into(),
            kind: TreeEntryKind::Symlink {
                target: target.into(),
            },
        }
    }

    fn sample() -> Vec<TreeEntry> {
        vec![
            dir("bin"),
            file("bin/hello", b"\x7fELF-hello", true),
            dir("share"),
            dir("share/empty"),
            file("share/readme.txt", b"hello\n", false),
            link("bin/hi", "hello"),
            link("share/hello", "../bin/hello"),
        ]
    }

    #[test]
    fn digest_is_pinned_for_a_known_tree() {
        // 符号化を変えたらこの値が変わる。変えるときは版（TREE_ENCODING_MAGIC_V1）も変える。
        // 値は形式の文書の決まりだけから書いた別の実装（Python）でも同じになることを確かめた。
        let tree = Tree::new(sample()).unwrap();
        assert_eq!(
            tree.digest().to_text(),
            "sha256:6ff5b0706f1a05c881a5ba44d69df0bd178b09d9901e256ef4f987548427f14e"
        );
    }

    #[test]
    fn every_recorded_property_changes_the_digest() {
        let base = Tree::new(sample()).unwrap().digest();
        let mut exec = sample();
        exec[1] = file("bin/hello", b"\x7fELF-hello", false);
        assert_ne!(Tree::new(exec).unwrap().digest(), base);
        let mut content = sample();
        content[1] = file("bin/hello", b"\x7fELF-hellO", true);
        assert_ne!(Tree::new(content).unwrap().digest(), base);
        let mut target = sample();
        target[5] = link("bin/hi", "../bin/hello");
        assert_ne!(Tree::new(target).unwrap().digest(), base);
        let mut no_empty_dir = sample();
        no_empty_dir.remove(3);
        assert_ne!(Tree::new(no_empty_dir).unwrap().digest(), base);
        let mut renamed = sample();
        renamed[4] = file("share/README.txt", b"hello\n", false);
        assert_ne!(Tree::new(renamed).unwrap().digest(), base);
    }

    #[test]
    fn rejects_duplicates_and_missing_parents_but_allows_case_only_names() {
        let mut dup = sample();
        dup.push(file("bin/hello", b"other", true));
        assert_eq!(Tree::new(dup).unwrap_err().code(), "PKG_TREE_DUPLICATE");
        let orphan = vec![file("lib/x.so", b"x", false)];
        assert_eq!(
            Tree::new(orphan).unwrap_err().code(),
            "PKG_TREE_MISSING_PARENT"
        );
        let under_file = vec![file("a", b"x", false), file("a/b", b"y", false)];
        assert_eq!(
            Tree::new(under_file).unwrap_err().code(),
            "PKG_TREE_MISSING_PARENT"
        );
        // 大文字と小文字だけが違うパスは許す。並びはバイト順（`README` < `Readme`）。
        let case = vec![file("Readme", b"x", false), file("README", b"y", false)];
        let tree = Tree::new(case).unwrap();
        assert_eq!(tree.entries()[0].path, "README");
        assert_eq!(Tree::decode(&tree.encode()).unwrap(), tree);
        for bad in ["/etc/passwd", "a/../b", "a//b", "a/", ".", ""] {
            let entries = vec![file(bad, b"x", false)];
            assert_eq!(
                Tree::new(entries).unwrap_err().code(),
                "PKG_TREE_PATH",
                "{bad}"
            );
        }
    }

    #[test]
    fn rejects_symlinks_that_leave_the_tree() {
        for (path, target) in [
            ("escape", "../outside"),
            ("bin/escape", "../../outside"),
            ("abs", "/etc/passwd"),
            ("bin/mid", "x/../../outside"),
            ("bin/dot", "./hello"),
            ("bin/empty", ""),
            ("bin/slash", "hello/"),
        ] {
            let entries = vec![dir("bin"), link(path, target)];
            let err = Tree::new(entries).unwrap_err();
            assert_eq!(err.code(), "PKG_TREE_SYMLINK", "{path} -> {target}");
        }
        // 先頭の `..` がフォルダーの深さに収まるものは通す。
        let ok = vec![dir("a"), dir("a/b"), link("a/b/up", "../../a")];
        Tree::new(ok).unwrap();
    }

    #[test]
    fn decode_reads_back_exactly_and_rejects_damage() {
        let tree = Tree::new(sample()).unwrap();
        let bytes = tree.encode();
        assert_eq!(Tree::decode(&bytes).unwrap(), tree);
        let mut extra = bytes.clone();
        extra.push(0);
        assert_eq!(Tree::decode(&extra).unwrap_err().code(), "PKG_TREE_PATH");
        assert_eq!(
            Tree::decode(&bytes[..bytes.len() - 1]).unwrap_err().code(),
            "PKG_TREE_PATH"
        );
        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert_eq!(
            Tree::decode(&bad_magic).unwrap_err().code(),
            "PKG_TREE_PATH"
        );
        // 並びを崩した索引（同じ項目でも符号化が違う）は正規でない。
        let mut swapped = Tree::new(vec![dir("a"), dir("b")]).unwrap().encode();
        let first = 20 + 8;
        let (head, tail) = swapped.split_at_mut(first + 6);
        head[first..].swap_with_slice(&mut tail[..6]);
        assert_eq!(
            Tree::decode(&swapped).unwrap_err().code(),
            "PKG_NON_CANONICAL"
        );
    }

    #[test]
    fn fhs_absolute_targets_become_equivalent_relative_targets() {
        for (link, absolute, expected) in [
            ("usr/bin/python3", "/usr/bin/python3.11", "python3.11"),
            ("bin/sh", "/bin/bash", "bash"),
            ("lib64", "/lib", "lib"),
            ("usr/lib64", "/usr/lib", "lib"),
            (
                "lib/libc.so.6",
                "/lib/aarch64-linux-gnu/libc.so.6",
                "aarch64-linux-gnu/libc.so.6",
            ),
            (
                "etc/ssl/certs/x.pem",
                "/usr/share/ca-certificates/x.crt",
                "../../../usr/share/ca-certificates/x.crt",
            ),
            ("a/b/c", "/a", "../../a"),
            ("a/b", "/a", "../a"),
            ("a/b", "/", ".."),
        ] {
            let got = fhs_relative_target(link, absolute).unwrap();
            assert_eq!(got, expected, "{link} -> {absolute}");
            // 書き換えたものは木の決まりをそのまま満たす。
            let mut entries = vec![link_entry(link, &got)];
            let mut prefix = String::new();
            for part in link.split('/').collect::<Vec<_>>().split_last().unwrap().1 {
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(part);
                entries.push(dir(&prefix));
            }
            Tree::new(entries).unwrap();
        }
        for (link, absolute) in [
            ("x", "/"),
            ("a/b", "/a/../c"),
            ("a/b", "relative"),
            ("a/b", "/a//c"),
        ] {
            assert_eq!(
                fhs_relative_target(link, absolute).unwrap_err().code(),
                "PKG_TREE_SYMLINK",
                "{link} -> {absolute}"
            );
        }
    }

    #[test]
    fn resolve_follows_links_inside_the_tree() {
        let tree = Tree::new(sample()).unwrap();
        assert_eq!(tree.resolve_file("bin/hi").unwrap().path, "bin/hello");
        assert_eq!(tree.resolve_file("share/hello").unwrap().path, "bin/hello");
        assert_eq!(
            tree.resolve_file("share").unwrap_err().code(),
            "PKG_TREE_ENTRY_NOT_FILE"
        );
        assert_eq!(
            tree.resolve_file("bin/none").unwrap_err().code(),
            "PKG_TREE_ENTRY_MISSING"
        );
        // フォルダーを指すリンクを途中に通す。
        let entries = vec![
            dir("real"),
            file("real/tool", b"t", true),
            link("alias", "real"),
            dir("x"),
            link("x/up", ".."),
        ];
        let tree = Tree::new(entries).unwrap();
        assert_eq!(tree.resolve_file("alias/tool").unwrap().path, "real/tool");
        assert_eq!(
            tree.resolve_file("x/up/real/tool").unwrap().path,
            "real/tool"
        );
        assert_eq!(
            tree.resolve_file("x/up").unwrap_err().code(),
            "PKG_TREE_ENTRY_NOT_FILE"
        );
        let looped = Tree::new(vec![link("a", "b"), link("b", "a")]).unwrap();
        assert_eq!(
            looped.resolve_file("a").unwrap_err().code(),
            "PKG_TREE_SYMLINK_LOOP"
        );
    }

    fn link_entry(path: &str, target: &str) -> TreeEntry {
        link(path, target)
    }
}
