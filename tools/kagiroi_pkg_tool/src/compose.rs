//! 世代から rootfs を組む（`kagiroi-pkg rootfs compose`）。
//!
//! もとになる互換用の rootfs（`dist/compat` の `rootfs.cpio` と付属のファイル）と、置き場の今の
//! 世代（`system` と `user`）を受け取り、世代のパッケージを置いた新しい rootfs を出す。
//!
//! - `fhs` のパッケージは、重ね合わせ（[`kagiroi_pkg_format::overlay`]）を根に置く。もとの rootfs
//!   と同じパスのファイルやリンクは、パッケージのものに置き換え、置き換えたパスを報告する。
//!   フォルダーとフォルダーでないものが重なるときは断る。
//! - `prefix` のパッケージは、置き方（[`PrefixPlacement`]）で 2 通り。
//!   - `rootfs`: `opt/kagiroi/pkg/<名前>/` に置く。`[[entry]]` の `command` は、Dawn の `run` が起動
//!     できるように、`usr/local/bin/<command>` に通常のファイル（0755）で置く。同じ中身を 2 つ持た
//!     ないように、パッケージの中のそのパスは `/usr/local/bin/<command>` へのリンクにする。
//!   - `store-disk`: rootfs には中身を置かず、置き場のディスクに残す。ゲストでは置き場のディスクを
//!     読む側が `/opt/kagiroi/pkg/<名前>/` に見せる（同じパス）。rootfs には、空の
//!     `opt/kagiroi/pkg/` と、`usr/local/bin/<command>` から `/opt/kagiroi/pkg/<名前>/<入口>` への
//!     リンクと、置き方の記録だけを置く。
//!
//!   `app` のある入口は `usr/share/applications/kagiroi-pkg-<名前>-<command>.desktop` を作る。
//! - 置いたパスの途中のフォルダーが他人に開いていない（もとの rootfs の `usr/local` などの 0700）
//!   ときは、他人の読み取りと実行の印を足す（`run` の公開の実行ファイルの経路を通れるように）。
//! - 準備の宣言の利用者・グループは、もとの `etc/passwd`・`etc/group` の行のあとに足す。
//!   `ca-bundle` は、もとの rootfs とパッケージの `usr/share/ca-certificates` から作り直す。
//! - ダイジェストの記録（`opt/kagiroi/rootfs-file-digests-v1.txt`）を出力する通常ファイルから作る。
//!   残すファイルの記録が既にあれば中身と照合し、パスの区切りごとの順に並べる。
//! - 組んだ世代と、その説明書き・署名・木の索引を `opt/kagiroi/pkg-store/` に写し、ゲストが何が
//!   どの世代で入っているかを読めるようにする。パッケージごとの置き方（rootfs か置き場のディスク
//!   か）とコマンドは `opt/kagiroi/pkg-store/placement.toml` に書く。
//! - 組む世代は、既定は今の世代。`system_generation`・`user_generation` で番号を選べる（同じ置き場
//!   から、Chromium を入れた像と Claude Code を入れた像を別の世代として組む）。
//! - 出す前に大きさを計算し、上限（broker が受け付ける 1536 MiB）を超えるなら、rootfs に置く
//!   パッケージを大きい順に挙げて断る。上限は rootfs の出力にだけ当てる（置き場のディスクに残す
//!   パッケージは数えない）。結果には、パッケージごとの展開後の大きさを大きい順に出す。
//!
//! 出力のフォルダーには `rootfs.cpio`、`rootfs.cpio.sha256`、`rootfs.packages.txt`、
//! `rootfs.cpio.inputs.json` を書く。`inputs.json` はもとのものの `rootfs_sha256` だけを新しい値に
//! する（xtask の新しさの判定と食い違わないように）。`packages.txt` には、もとのものの最後に
//! 世代、置き方、飛ばした生成の記録の行を足す。
use crate::error::ToolError;
use crate::fsx;
use crate::objects::{Objects, hash_file};
use crate::store::Store;
use anyhow::{Result, bail};
use kagiroi_pkg_format::setup::Generator;
use kagiroi_pkg_format::{Layout, Manifest, Sha256Digest, Tree, TreeEntryKind};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

mod archive;
mod base;
mod packages;
mod setup;
use archive::ArchivePlan;
pub(crate) use archive::{BaseArchive, BaseEntry};

/// broker が受け付ける rootfs の大きさの上限（`tools/kagiroi_broker/src/identity.rs`）。
pub const BROKER_ROOTFS_LIMIT: u64 = 1536 << 20;
const RECORD: &str = "opt/kagiroi/rootfs-file-digests-v1.txt";
const PREFIX_ROOT: &str = "opt/kagiroi/pkg";
/// 組んだ世代の写しと置き方の記録の場所（パッケージの名前と重ならないように `pkg/` の外）。
pub const STORE_MIRROR: &str = "opt/kagiroi/pkg-store";
const PLACEMENT: &str = "opt/kagiroi/pkg-store/placement.toml";
/// `libraryOS/linux_compat/build_support/boot_archive.rs` の `exports` と同じ書式。
/// 不正な行が一つでもあれば公開対象を確定できないため、書庫を作る前に照合する。
const READONLY_EXPORTS: &str = "opt/kagiroi/readonly-exports-v1";
const READONLY_EXPORTS_MAX_BYTES: u64 = 64 * 1024;
const READONLY_EXPORTS_MAX_ROWS: usize = 256;
const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;
const S_IFLNK: u32 = 0o120000;
const S_IFMT: u32 = 0o170000;

/// 置く中身。
#[derive(Debug, Clone)]
enum Content {
    Object(Sha256Digest),
    Bytes(Vec<u8>),
}

/// 新しく置く項目。
#[derive(Debug, Clone)]
enum Planned {
    /// `None` はもとの許可のまま（無ければ 0755）。
    Dir(Option<u32>),
    File {
        mode: u32,
        size: u64,
        content: Content,
    },
    Symlink(String),
    /// 置き場のディスクから読むコマンド。書庫内の旧コピーとは別の参照。
    StoreCommand(String),
}

/// パスを区切りごとに比べる（Python の `sorted(Path.rglob(...))` と同じ順）。
fn component_order(a: &str, b: &str) -> std::cmp::Ordering {
    a.trim_start_matches('/')
        .split('/')
        .cmp(b.trim_start_matches('/').split('/'))
}

/// ゲストの boot_archive::normalize と同じく、根より上には移動しない。
/// 索引は先頭のスラッシュを除いた形で持つ。newc 本体の名前は書き換えない。
fn relative_name(raw: &str) -> String {
    let mut path = String::with_capacity(raw.len());
    for part in raw.split('/') {
        match part {
            "" | "." => {}
            ".." => path.truncate(path.rfind('/').unwrap_or(0)),
            part => {
                if !path.is_empty() {
                    path.push('/');
                }
                path.push_str(part);
            }
        }
    }
    path
}

struct Omissions {
    prefixes: Vec<String>,
    removed: BTreeSet<String>,
}

impl Omissions {
    fn parse(paths: &[String]) -> Result<Self> {
        let mut prefixes = Vec::new();
        for raw in paths {
            let path = relative_name(raw);
            if path.is_empty()
                || path.len() >= abi::boot_archive::MAX_PATH_BYTES
                || raw.split('/').any(|part| part == "..")
                || raw.chars().any(char::is_control)
            {
                bail!(kagiroi_pkg_format::Error::TreePath {
                    path: raw.clone(),
                    reason: "--omit には根より下のパスを指定する（親への移動と制御文字は不可）",
                });
            }
            prefixes.push(path);
        }
        Ok(Self {
            prefixes,
            removed: BTreeSet::new(),
        })
    }

    fn contains(&self, path: &str) -> bool {
        self.prefixes.iter().any(|prefix| {
            path.strip_prefix(prefix.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    }

    // 実際に取り除いた名前だけを照合する。別のディスクにあるファイルへの
    // リンクなど、もともと書庫に無いリンク先は対象外。
    fn keep(&mut self, path: &str) -> bool {
        if self.contains(path) {
            self.removed.insert(path.into());
            return false;
        }
        true
    }

    fn check_link(&self, path: &str, target: &str) -> Result<()> {
        let dest = match path.rsplit_once('/') {
            Some((parent, _)) if !target.starts_with('/') => {
                relative_name(&format!("{parent}/{target}"))
            }
            _ => relative_name(target),
        };
        self.check_target(path, &dest)
    }

    fn check_target(&self, path: &str, dest: &str) -> Result<()> {
        // 台帳は元の記録を除いたときも最後に書き直す。
        if dest != RECORD && self.removed.contains(dest) {
            bail!(ToolError::StoreLayout {
                path: path.to_string(),
                reason: "--omit でリンク先だけが取り除かれる。リンク元も外すか、リンク先を残す",
            });
        }
        Ok(())
    }
}

fn parents(path: &str) -> Vec<String> {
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

fn conflict(path: &str, first: &str, second: &str, reason: &'static str) -> anyhow::Error {
    kagiroi_pkg_format::Error::OverlayConflict {
        path: path.to_string(),
        first: first.to_string(),
        second: second.to_string(),
        reason,
    }
    .into()
}

/// 組み立ての計画。
#[derive(Default)]
struct Plan {
    entries: BTreeMap<String, Planned>,
    owners: BTreeMap<String, String>,
    commands: Vec<(String, String)>,
    desktop: Vec<String>,
}

impl Plan {
    fn put(&mut self, path: String, planned: Planned, owner: &str) -> Result<()> {
        if let Some(existing) = self.entries.get(&path) {
            let both_dirs =
                matches!(existing, Planned::Dir(_)) && matches!(planned, Planned::Dir(_));
            if !both_dirs {
                bail!(conflict(
                    &path,
                    self.owners.get(&path).map(String::as_str).unwrap_or("?"),
                    owner,
                    "同じパスに 2 つのパッケージのものを置こうとした",
                ));
            }
            if let Planned::Dir(Some(_)) = planned {
                self.entries.insert(path.clone(), planned);
            }
            return Ok(());
        }
        self.owners.insert(path.clone(), owner.to_string());
        self.entries.insert(path, planned);
        Ok(())
    }

    fn put_bytes(&mut self, path: String, bytes: Vec<u8>, owner: &str) -> Result<()> {
        self.put_dirs_for(&path, owner)?;
        self.put(
            path,
            Planned::File {
                mode: 0o644,
                size: bytes.len() as u64,
                content: Content::Bytes(bytes),
            },
            owner,
        )
    }

    fn put_dirs_for(&mut self, path: &str, owner: &str) -> Result<()> {
        for dir in parents(path) {
            self.put(dir, Planned::Dir(None), owner)?;
        }
        Ok(())
    }

    /// prefix のパッケージの木を `base` の下に置く。ファイルの許可は説明書きの宣言に従う。
    fn put_tree(&mut self, base: &str, tree: &Tree, manifest: &Manifest) -> Result<()> {
        let owner = manifest.name.as_str();
        let join = |path: &str| {
            if base.is_empty() {
                path.to_string()
            } else {
                format!("{base}/{path}")
            }
        };
        if !base.is_empty() {
            self.put_dirs_for(&format!("{base}/x"), owner)?;
            self.put(base.to_string(), Planned::Dir(None), owner)?;
        }
        for entry in tree.entries() {
            let planned = match &entry.kind {
                TreeEntryKind::Directory => Planned::Dir(None),
                TreeEntryKind::File {
                    size,
                    sha256,
                    executable,
                } => Planned::File {
                    mode: manifest.file_mode(&entry.path, *executable),
                    size: *size,
                    content: Content::Object(*sha256),
                },
                TreeEntryKind::Symlink { target } => Planned::Symlink(target.clone()),
            };
            self.put(join(&entry.path), planned, owner)?;
        }
        Ok(())
    }
}

/// `prefix` のパッケージの置き方。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefixPlacement {
    /// rootfs の中に置く。
    Rootfs,
    /// rootfs には置かず、置き場のディスクに残す。
    StoreDisk,
}

impl PrefixPlacement {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rootfs => "rootfs",
            Self::StoreDisk => "store-disk",
        }
    }
}

/// パッケージごとの大きさと置き方（報告用）。
struct PackageInfo {
    name: String,
    id: Sha256Digest,
    layout: Layout,
    tree: Sha256Digest,
    files: u64,
    file_bytes: u64,
    placement: &'static str,
}

/// 同じ中身とみなしてリンクにするファイルの大きさの下限。
pub const DEDUP_MIN_BYTES: u64 = 64 * 1024;
/// Dawn の `run` が探すフォルダー（`libraryOS/displayos/src/shell/program_list.rs` の `BIN_DIRS`）。
const RUN_DIRS: [&str; 5] = ["usr/local/bin/", "usr/bin/", "bin/", "usr/sbin/", "sbin/"];

/// 同じ中身・同じ許可の大きなファイルを、最初の 1 つ（パスの順）へのリンクにする。
/// 返すのは（リンクにした数、減ったバイト数）。
/// `keep` のパス（読み取り専用で渡すファイル）は、リンクにも、リンクの先にもしない。
fn deduplicate_large_files(plan: &mut Plan, keep: &BTreeSet<String>) -> Result<(u64, u64)> {
    let mut first: BTreeMap<(Sha256Digest, u32), String> = BTreeMap::new();
    let mut links: Vec<(String, String, u64)> = Vec::new();
    for (path, planned) in &plan.entries {
        let Planned::File {
            mode,
            size,
            content: Content::Object(sha),
        } = planned
        else {
            continue;
        };
        if *size < DEDUP_MIN_BYTES
            || RUN_DIRS.iter().any(|dir| path.starts_with(dir))
            || path == READONLY_EXPORTS
            || keep.contains(path)
        {
            continue;
        }
        match first.get(&(*sha, *mode)) {
            Some(kept) => links.push((path.clone(), kept.clone(), *size)),
            None => {
                first.insert((*sha, *mode), path.clone());
            }
        }
    }
    let mut saved = 0u64;
    for (path, kept, size) in &links {
        let target = kagiroi_pkg_format::tree::fhs_relative_target(path, &format!("/{kept}"))?;
        plan.entries.insert(path.clone(), Planned::Symlink(target));
        saved += size;
    }
    Ok((links.len() as u64, saved))
}

/// 組んだ rootfs の 1 つのパスに置かれるもの。
enum Placed {
    File {
        mode: u32,
        size: u64,
        content: Content,
    },
    Other,
    Missing,
}

/// 組んだ rootfs の `path` に置かれるもの（置くものが先、なければもとの rootfs）。
fn placed(
    plan: &Plan,
    base: &BTreeMap<String, BaseEntry>,
    base_cpio: &BaseArchive,
    path: &str,
) -> Result<Placed> {
    Ok(match plan.entries.get(path) {
        Some(Planned::File {
            mode,
            size,
            content,
        }) => Placed::File {
            mode: *mode,
            size: *size,
            content: content.clone(),
        },
        Some(_) => Placed::Other,
        None => match base.get(path) {
            Some(entry) if entry.kind() == S_IFREG => Placed::File {
                mode: entry.mode & 0o7777,
                size: entry.size,
                content: Content::Bytes(base_cpio.read(entry)?),
            },
            Some(_) => Placed::Other,
            None => Placed::Missing,
        },
    })
}

/// 読み取り専用で渡すファイルの記録の行を読む（パスは先頭の `/` を外したもの）。形の違う行は
/// `problems` に足す。記録が無ければ空。
fn readonly_export_rows(
    plan: &Plan,
    base: &BTreeMap<String, BaseEntry>,
    base_cpio: &BaseArchive,
    objects: &Objects,
    problems: &mut Vec<String>,
) -> Result<Vec<(String, String)>> {
    let bytes = match placed(plan, base, base_cpio, READONLY_EXPORTS)? {
        Placed::Missing => return Ok(Vec::new()),
        Placed::Other => {
            problems.push(format!("/{READONLY_EXPORTS}: 通常のファイルでない"));
            return Ok(Vec::new());
        }
        Placed::File { size, .. } if size > READONLY_EXPORTS_MAX_BYTES => {
            problems.push(format!(
                "/{READONLY_EXPORTS}: {size} バイト（上限 {READONLY_EXPORTS_MAX_BYTES}）"
            ));
            return Ok(Vec::new());
        }
        Placed::File { content, .. } => match content {
            Content::Bytes(bytes) => bytes,
            Content::Object(sha) => objects.read(&sha)?,
        },
    };
    let Ok(text) = String::from_utf8(bytes) else {
        problems.push(format!("/{READONLY_EXPORTS}: UTF-8 でない"));
        return Ok(Vec::new());
    };
    let mut rows: Vec<(String, String)> = Vec::new();
    for (index, row) in text.lines().enumerate() {
        let line = index + 1;
        let Some((digest, path)) = row.split_once(' ') else {
            problems.push(format!(
                "/{READONLY_EXPORTS} {line} 行目: 「ハッシュ パス」の形でない"
            ));
            continue;
        };
        let bad_path = !path.starts_with('/')
            || path.len() > 4096
            || path
                .split('/')
                .skip(1)
                .any(|p| matches!(p, "" | "." | ".."));
        if rows.len() >= READONLY_EXPORTS_MAX_ROWS {
            problems.push(format!(
                "/{READONLY_EXPORTS}: {READONLY_EXPORTS_MAX_ROWS} 行より多い"
            ));
            break;
        }
        if bad_path || path == format!("/{READONLY_EXPORTS}") {
            problems.push(format!(
                "/{READONLY_EXPORTS} {line} 行目: 使えないパス {path}"
            ));
            continue;
        }
        let rel = path[1..].to_string();
        if rows.iter().any(|(_, p)| *p == rel) {
            problems.push(format!(
                "/{READONLY_EXPORTS} {line} 行目: {path} が 2 度ある"
            ));
            continue;
        }
        rows.push((digest.to_string(), rel));
    }
    Ok(rows)
}

/// 読み取り専用で渡すファイルの記録と、組んだ rootfs が合うことを、書く前に確かめる。
/// 載っているファイルは、通常のファイルで、書き込みと setuid・setgid の印が無く、ほかの人が読めて、
/// 中身のハッシュが記録と同じでなければならない。合わなければ、合わないものを全部並べて断る。
/// 返すのは確かめたパス。
fn check_readonly_exports(
    plan: &Plan,
    base: &BTreeMap<String, BaseEntry>,
    base_cpio: &BaseArchive,
    rows: Vec<(String, String)>,
    mut problems: Vec<String>,
) -> Result<Vec<String>> {
    let mut verified = Vec::new();
    for (digest, rel) in rows {
        match placed(plan, base, base_cpio, &rel)? {
            Placed::Missing => problems.push(format!("/{rel}: rootfs に無い")),
            Placed::Other => problems.push(format!(
                "/{rel}: 通常のファイルでない（リンクかフォルダー）"
            )),
            Placed::File { mode, content, .. } => {
                let mut wrong = Vec::new();
                if mode & 0o6222 != 0 {
                    wrong.push(format!(
                        "許可が {mode:04o}（書き込みか setuid・setgid の印がある）"
                    ));
                }
                if mode & 0o004 == 0 {
                    wrong.push(format!("許可が {mode:04o}（ほかの人が読めない）"));
                }
                let actual = match &content {
                    Content::Object(sha) => *sha,
                    Content::Bytes(bytes) => Sha256Digest::of(bytes),
                };
                if actual.to_hex() != digest {
                    wrong.push(format!(
                        "中身のハッシュが {}（記録は {digest}）",
                        actual.to_hex()
                    ));
                }
                if wrong.is_empty() {
                    verified.push(rel);
                } else {
                    problems.push(format!("/{rel}: {}", wrong.join("、")));
                }
            }
        }
    }
    if !problems.is_empty() {
        bail!(ToolError::ReadonlyExports { problems });
    }
    Ok(verified)
}

/// 組み立ての入力。
pub struct ComposeOptions {
    /// もとの rootfs のフォルダー（`rootfs.cpio` と付属のファイル）。
    pub base_dir: PathBuf,
    /// 出力のフォルダー（まだ無い場所）。
    pub out_dir: PathBuf,
    /// 出力の大きさの上限。
    pub max_bytes: u64,
    /// まだ行えない生成を明示的に飛ばす。
    pub skip: Vec<Generator>,
    /// `prefix` のパッケージの置き方。
    pub prefix: PrefixPlacement,
    /// 組む世代の番号（`None` は今の世代）。
    pub system_generation: Option<u64>,
    pub user_generation: Option<u64>,
    /// もとの rootfs の中身を使わず、置き場の世代だけから組む（付属のファイルの書式は使う）。
    pub store_only: bool,
    /// 組んだ rootfs から外すパス（そのパスと、その下。土台とパッケージの両方から）。
    pub omit: Vec<String>,
}

/// 世代から rootfs を組む。
pub fn compose_rootfs(store: &Store, options: &ComposeOptions) -> Result<Value> {
    let mut omissions = Omissions::parse(&options.omit)?;
    fsx::ensure_absent(&options.out_dir)?;
    let mut source = base::Base::open(options, &mut omissions)?;

    // 組む世代とパッケージ。
    let _reader = store.read_lock()?;
    let base = &source.by_name;
    let base_cpio = &source.archive;
    let mut selected = packages::Packages::load(store, options)?;
    let objects = store.objects();
    let mut plan = Plan::default();
    let mut setup = setup::apply(
        &mut plan,
        &selected.merged,
        &source,
        &objects,
        &options.skip,
        &omissions,
    )?;
    selected.place(&mut plan, options.prefix, &omissions)?;
    let (system, user) = (selected.system, selected.user);

    // 外すパスを、置くものからも外す。
    let before = plan.entries.len();
    plan.entries.retain(|path, _| omissions.keep(path));
    let omitted_planned = before - plan.entries.len();
    plan.desktop.retain(|path| !omissions.contains(path));
    setup.generated.retain(|path| !omissions.contains(path));

    // 同じ中身の大きなファイル（Debian では多くがハードリンク。Mesa の dri の 43 個など）は、
    // 最初の 1 つだけを通常のファイルにし、ほかはそこへのリンクにする。ゲストの cpio の読み手
    // （boot_archive::compile）は newc のハードリンクを解かないので、ハードリンクには
    // しない。Dawn の `run` が探すフォルダーのファイルは、記録に載るよう通常のファイルのまま置く。
    let mut problems = Vec::new();
    let rows = readonly_export_rows(&plan, base, base_cpio, &objects, &mut problems)?;
    let exported = rows.iter().map(|(_, path)| path.clone()).collect();
    let deduplicated = deduplicate_large_files(&mut plan, &exported)?;
    let readonly_exports = check_readonly_exports(&plan, base, base_cpio, rows, problems)?;

    let changes = source.changes(&plan, &omissions)?;
    let (record, record_rows) = source.digest_record(&plan, &changes, &omissions, &exported)?;
    let base_sha = source.archive.sha;
    let archive = ArchivePlan {
        original: &source.archive,
        entries: &source.entries,
        base: &source.by_name,
        replaced: &changes.replaced,
        opened_dirs: &changes.opened_dirs,
        plan: &plan,
        record: &record,
        mtime: source.mtime,
    };
    let total = archive.size();
    if total > options.max_bytes {
        let list: Vec<String> = selected
            .infos
            .iter()
            .filter(|info| info.placement == "rootfs")
            .take(10)
            .map(|info| format!("{} {}", info.name, info.file_bytes))
            .collect();
        bail!(ToolError::RootfsTooLarge {
            bytes: total,
            limit: options.max_bytes,
            largest: list,
        });
    }

    // 書く。
    let stage = fsx::TempDir::new_in(fsx::output_parent(&options.out_dir), "rootfs")?;
    let cpio_path = stage.path().join("rootfs.cpio");
    archive.write(&cpio_path, &objects)?;
    let (size, sha) = hash_file(&cpio_path)?;
    if size != total {
        bail!(ToolError::ContentChanged {
            path: cpio_path.display().to_string(),
        });
    }
    fsx::write_new_file(
        &stage.path().join("rootfs.cpio.sha256"),
        format!("{}  rootfs.cpio\n", sha.to_hex()).as_bytes(),
        0o644,
    )?;
    source
        .inputs
        .insert("rootfs_sha256".into(), Value::String(sha.to_hex()));
    fsx::write_new_file(
        &stage.path().join("rootfs.cpio.inputs.json"),
        serde_json::to_vec_pretty(&source.inputs)?.as_slice(),
        0o644,
    )?;
    let mut packages = source.packages_txt;
    if !packages.ends_with('\n') {
        packages.push('\n');
    }
    if !packages.contains("\n[extra]\n") {
        packages.push_str("\n[extra]\n");
    }
    let store_disk: Vec<&str> = selected
        .infos
        .iter()
        .filter(|info| info.placement == "store-disk")
        .map(|info| info.name.as_str())
        .collect();
    let list_or_none = |items: &[&str]| {
        if items.is_empty() {
            "none".to_string()
        } else {
            items.join(",")
        }
    };
    packages.push_str(&format!(
        "kagiroi_pkg_compose_mode={}\nkagiroi_pkg_system_generation={} {}\nkagiroi_pkg_user_generation={} {}\nkagiroi_pkg_compose_base_rootfs_sha256={}\nkagiroi_pkg_prefix_placement={}\nkagiroi_pkg_store_disk_packages={}\nkagiroi_pkg_generators_skipped={}\nkagiroi_pkg_accounts_kept_from_base={}\nkagiroi_pkg_omitted={}\nkagiroi_pkg_readonly_exports_checked={}\nkagiroi_pkg_release_proof=false\n",
        if options.store_only { "store-only" } else { "overlay-on-base" },
        system.number,
        system.id.to_text(),
        user.number,
        user.id.to_text(),
        base_sha.to_hex(),
        options.prefix.as_str(),
        list_or_none(&store_disk),
        list_or_none(&setup.skipped),
        list_or_none(&setup.kept_accounts.iter().map(String::as_str).collect::<Vec<_>>()),
        list_or_none(&options.omit.iter().map(String::as_str).collect::<Vec<_>>()),
        readonly_exports.len(),
    ));
    fsx::write_new_file(
        &stage.path().join("rootfs.packages.txt"),
        packages.as_bytes(),
        0o644,
    )?;
    fsx::sync_dir(stage.path())?;
    fsx::publish_dir(stage.path(), &options.out_dir)?;

    let added = plan
        .entries
        .keys()
        .filter(|p| !source.by_name.contains_key(*p))
        .count();
    Ok(json!({
        "schema": "kagiroi.pkg.rootfs_compose.v1",
        "out": options.out_dir.display().to_string(),
        "rootfs_sha256": sha.to_text(),
        "rootfs_bytes": size,
        "limit_bytes": options.max_bytes,
        "base_rootfs_sha256": base_sha.to_text(),
        "system_generation": {"number": system.number, "id": system.id.to_text()},
        "user_generation": {"number": user.number, "id": user.id.to_text()},
        "fhs_packages": selected.merged.packages,
        "prefix_packages": selected.prefix_packages.iter().map(|(m, _)| m.name.clone()).collect::<Vec<_>>(),
        "commands": plan.commands.iter().map(|(c, p)| json!({"command": c, "path": p})).collect::<Vec<_>>(),
        "desktop_files": plan.desktop,
        "added_paths": added,
        "replaced_paths": changes.replaced.len() - 1,
        "replaced_sample": changes.replaced.iter().filter(|p| p.as_str() != RECORD).take(20).collect::<Vec<_>>(),
        "opened_dirs": changes.opened_dirs.iter().map(|(p, (from, to))| json!({"path": p, "from": format!("{from:04o}"), "to": format!("{to:04o}")})).collect::<Vec<_>>(),
        "setuid": selected.merged.setuid,
        "readonly": selected.merged.readonly.len(),
        "readonly_exports_checked": readonly_exports,
        "generated": setup.generated,
        "generators_run": setup.ran,
        "generators_skipped": setup.skipped,
        "digest_record_rows": record_rows,
        "accounts_kept_from_base": setup.kept_accounts,
        "omitted": {"paths": options.omit, "base_entries": source.omitted_base, "package_entries": omitted_planned},
        "deduplicated_as_links": {"files": deduplicated.0, "bytes_saved": deduplicated.1, "min_bytes": DEDUP_MIN_BYTES},
        "prefix_placement": options.prefix.as_str(),
        "mode": if options.store_only { "store-only" } else { "overlay-on-base" },
        "package_sizes": selected.infos.iter().map(|info| json!({
            "name": info.name,
            "layout": info.layout.as_str(),
            "placement": info.placement,
            "files": info.files,
            "file_bytes": info.file_bytes,
        })).collect::<Vec<_>>(),
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
    }))
}
