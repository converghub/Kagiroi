//! パッケージを作る（`kagiroi-pkg pack`）。
//!
//! 出力はパッケージのフォルダー:
//!
//! ```text
//! <out>/manifest.toml    正規の説明書き（SHA-256 がパッケージの ID）
//! <out>/signature.toml   署名（--key none のときは無い）
//! <out>/tree             木の索引（kagiroi-pkg-tree-v1 の符号化そのもの。SHA-256 が木のハッシュ）
//! <out>/objects/         中身のファイル（sha256-<16 進>）
//! ```
use crate::collect::{Collected, Collector, open_tar_file};
use crate::deb::{DebControl, collect_deb};
use crate::deb_lists::read_list_dir;
use crate::dev_key::{DEV_SIGNING_SEED, KeyChoice};
use crate::error::ToolError;
use crate::fsx;
use crate::objects::{Objects, hash_file};
use anyhow::{Context, Result, bail};
use kagiroi_pkg_format::abi_map::{ENTRY_HEAD_BYTES, check_entry_head};
use kagiroi_pkg_format::{
    DEFAULT_TRUSTED_KEYS, Manifest, Sha256Digest, Signature, SignedKind, Signer, Source, Tree,
    TreeEntryKind,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const MANIFEST_FILE: &str = "manifest.toml";
pub const SIGNATURE_FILE: &str = "signature.toml";
pub const TREE_FILE: &str = "tree";
pub const OBJECTS_DIR: &str = "objects";

/// 入力の種類。
#[derive(Debug, Clone)]
pub enum Input {
    /// 手元のフォルダー。
    Dir(PathBuf),
    /// tar（gzip で縮めたものも可）。`strip_prefix` は全部の項目から外す先頭のフォルダー
    /// （npm の tar の `package` など）。
    Tar {
        path: PathBuf,
        strip_prefix: Option<String>,
    },
    /// 単体のファイルを木の `as_path` に置く。`executable` なら実行の印を付ける。
    File {
        path: PathBuf,
        as_path: String,
        executable: bool,
    },
    /// 署名した固定の一覧のフォルダーと、`.deb` を置いたフォルダー（`source.type = "deb"`）。
    Deb { list: PathBuf, deb_dir: PathBuf },
}

impl Input {
    /// 取得したファイルそのもの（static の出どころのハッシュと照らし合わせるもの）。
    pub fn artifact(&self) -> Option<&Path> {
        match self {
            Self::Tar { path, .. } | Self::File { path, .. } => Some(path),
            Self::Dir(_) | Self::Deb { .. } => None,
        }
    }
}

/// 作った・読んだパッケージ。
#[derive(Debug, Clone)]
pub struct Packed {
    pub id: Sha256Digest,
    pub manifest: Manifest,
    pub signer: Signer,
    pub tree: Tree,
    /// 取り込みで木に入らなかったことの記録（作ったときだけ）。
    pub notes: Value,
    /// 取り込んだ `.deb` の control（deb のときだけ）。
    pub debs: Vec<DebControl>,
}

impl Packed {
    pub fn report(&self, out: &Path) -> Value {
        let stats = self.tree.stats();
        json!({
            "schema": "kagiroi.pkg.pack.v1",
            "package": self.manifest.name,
            "version": self.manifest.version,
            "kind": self.manifest.kind.as_str(),
            "layout": self.manifest.layout.as_str(),
            "id": self.id.to_text(),
            "tree": self.tree.digest().to_text(),
            "files": stats.files,
            "file_bytes": stats.file_bytes,
            "symlinks": stats.symlinks,
            "signed": self.signer != Signer::None,
            "signer": self.signer.as_str(),
            "setuid": self.manifest.caps.setuid,
            "setgid": self.manifest.caps.setgid,
            "debs": self.debs.iter().map(|d| json!({
                "package": d.package,
                "version": d.version,
                "architecture": d.architecture,
                "maintainer_scripts_not_run": d.scripts,
                "conffiles": d.conffiles.len(),
            })).collect::<Vec<_>>(),
            "notes": self.notes,
            "out": out.display().to_string(),
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
        })
    }
}

/// 出どころと入力の組み合わせを確かめる。static は取得したファイルのハッシュが合うこと。
fn check_source(manifest: &Manifest, input: &Input) -> Result<()> {
    match (&manifest.source, input) {
        (Source::Deb { .. }, Input::Deb { .. }) => Ok(()),
        (Source::Deb { .. }, _) | (_, Input::Deb { .. }) => bail!(ToolError::DebInputMismatch),
        (Source::Static { digest, .. }, _) => {
            let artifact = input.artifact().ok_or(ToolError::StaticNeedsArtifact)?;
            let (_, actual) = hash_file(artifact)?;
            if actual != *digest {
                bail!(kagiroi_pkg_format::Error::DigestMismatch {
                    what: "取得したファイル",
                    expected: *digest,
                    actual,
                });
            }
            Ok(())
        }
        (Source::LocalDev { .. }, _) => Ok(()),
        (Source::Nix { .. }, _) => bail!(ToolError::SourceNotInP0 { source: "nix" }),
        (Source::Oci { .. }, _) => bail!(ToolError::SourceNotInP0 { source: "oci" }),
    }
}

/// 入力から木を作る。中身は `objects` に置く。
pub fn collect_input(
    manifest: &Manifest,
    input: &Input,
    objects: &Objects,
    trusted: &[kagiroi_pkg_format::PackagePublicKey],
) -> Result<(Collected, Vec<DebControl>)> {
    let exclude: &[String] = match &manifest.source {
        Source::Deb { exclude, .. } => exclude,
        _ => &[],
    };
    let mut collector = Collector::new(objects, manifest.layout, exclude);
    let mut debs = Vec::new();
    match input {
        Input::Dir(path) => collector.add_dir(path)?,
        Input::Tar { path, strip_prefix } => {
            collector.add_tar(open_tar_file(path)?, strip_prefix.as_deref())?
        }
        Input::File {
            path,
            as_path,
            executable,
        } => collector.add_file(path, as_path, *executable)?,
        Input::Deb { list, deb_dir } => {
            let Source::Deb {
                list: list_id,
                debs: names,
                ..
            } = &manifest.source
            else {
                bail!(ToolError::DebInputMismatch);
            };
            let list = read_list_dir(list, trusted)?;
            if list.id() != *list_id {
                bail!(kagiroi_pkg_format::Error::DigestMismatch {
                    what: "Debian のパッケージの一覧",
                    expected: *list_id,
                    actual: list.id(),
                });
            }
            let mut missing = Vec::new();
            for name in names {
                let Some(entry) = list.get(name) else {
                    missing.push(name.clone());
                    continue;
                };
                let file = deb_dir.join(entry.basename());
                if !file.is_file() {
                    missing.push(name.clone());
                    continue;
                }
                let (size, sha256) = hash_file(&file)?;
                if sha256 != entry.sha256 || size != entry.size {
                    bail!(kagiroi_pkg_format::Error::DigestMismatch {
                        what: "取得した .deb",
                        expected: entry.sha256,
                        actual: sha256,
                    });
                }
                let control = collect_deb(&mut collector, &file)
                    .with_context(|| format!("deb {}", file.display()))?;
                if control.package != entry.package {
                    bail!(ToolError::DebControlMismatch {
                        path: file.display().to_string(),
                        field: "Package",
                    });
                }
                if control.version != entry.version {
                    bail!(ToolError::DebControlMismatch {
                        path: file.display().to_string(),
                        field: "Version",
                    });
                }
                debs.push(control);
            }
            if !missing.is_empty() {
                bail!(ToolError::DebMissing { names: missing });
            }
        }
    }
    Ok((collector.finish()?, debs))
}

/// setuid・setgid の印のあるファイルが、説明書きに書かれていることを確かめる。deb の出どころで
/// `clear_special_modes = true` なら、書かれていない印は落とし、落としたものを返す。
fn check_special_modes(
    manifest: &Manifest,
    collected: &Collected,
) -> Result<BTreeMap<String, String>> {
    let clear = matches!(
        manifest.source,
        Source::Deb {
            clear_special_modes: true,
            ..
        }
    );
    let mut cleared = BTreeMap::new();
    for (path, bits) in &collected.special_modes {
        let setuid_ok = bits & 0o4000 == 0 || manifest.caps.setuid.contains(path);
        let setgid_ok = bits & 0o2000 == 0 || manifest.caps.setgid.contains(path);
        if !setuid_ok || !setgid_ok {
            if clear {
                let mut dropped = 0;
                if !setuid_ok {
                    dropped |= 0o4000;
                }
                if !setgid_ok {
                    dropped |= 0o2000;
                }
                cleared.insert(path.clone(), format!("{dropped:04o}"));
                continue;
            }
            bail!(ToolError::UndeclaredSpecialMode {
                path: path.clone(),
                mode: format!("{bits:04o}"),
            });
        }
    }
    Ok(cleared)
}

/// 取り込んだもののうち書き込みの印の無いファイルを、説明書きの `[setup] readonly` に足す
/// （木のハッシュは許可を持たないので、もとの 0444・0555 はここで残す）。新しく足したものを返す。
fn merge_readonly(manifest: &mut Manifest, collected: &Collected) -> Vec<String> {
    let declared: BTreeSet<String> = manifest.setup.readonly.iter().cloned().collect();
    let added: Vec<String> = collected.readonly.difference(&declared).cloned().collect();
    if !added.is_empty() {
        manifest.setup.readonly = declared.union(&collected.readonly).cloned().collect();
    }
    added
}

/// 説明書きと木を照らし合わせ、入口の先頭を確かめる。
pub fn check_manifest_against_tree(
    manifest: &Manifest,
    tree: &Tree,
    objects: &Objects,
) -> Result<()> {
    check_entries(manifest, tree, |sha| {
        objects.read_head(sha, ENTRY_HEAD_BYTES)
    })
}

/// 入口の読み出し方法だけを切り替え、置き場とディスク像で同じ形式を要求する。
pub(crate) fn check_entries(
    manifest: &Manifest,
    tree: &Tree,
    mut read_head: impl FnMut(&Sha256Digest) -> Result<Vec<u8>>,
) -> Result<()> {
    manifest.validate_with_tree(tree)?;
    for entry in &manifest.entries {
        let file = tree.resolve_file(&entry.path)?;
        let TreeEntryKind::File { sha256, .. } = &file.kind else {
            unreachable!("resolve_file returns a file");
        };
        let head = read_head(sha256)?;
        check_entry_head(
            manifest.kind,
            manifest.runtime,
            manifest.arch,
            &entry.path,
            &head,
        )?;
    }
    Ok(())
}

/// パッケージを作る。
pub fn pack(manifest_path: &Path, input: &Input, out: &Path, key: KeyChoice) -> Result<Packed> {
    let text = fs::read_to_string(manifest_path)
        .with_context(|| format!("read {}", manifest_path.display()))?;
    let mut manifest = Manifest::parse_authoring(&text)?;
    fsx::ensure_absent(out)?;
    if manifest.requires_signature() && key == KeyChoice::None {
        bail!(kagiroi_pkg_format::Error::SignatureMissing {
            package: manifest.name.clone(),
        });
    }
    check_source(&manifest, input)?;

    let stage = fsx::TempDir::new_in(fsx::output_parent(out), "pack")?;
    let objects = Objects::create(&stage.path().join(OBJECTS_DIR))?;
    let (collected, debs) = collect_input(&manifest, input, &objects, DEFAULT_TRUSTED_KEYS)?;
    let cleared = check_special_modes(&manifest, &collected)?;
    let readonly_from_input = merge_readonly(&mut manifest, &collected);
    check_manifest_against_tree(&manifest, &collected.tree, &objects)?;

    let tree = collected.tree.clone();
    manifest.tree = Some(tree.digest());
    let canonical = manifest.to_canonical()?;
    let id = Sha256Digest::of(canonical.as_bytes());
    fsx::write_new_file(&stage.path().join(TREE_FILE), &tree.encode(), 0o444)?;
    fsx::write_new_file(
        &stage.path().join(MANIFEST_FILE),
        canonical.as_bytes(),
        0o444,
    )?;
    let signer = match key {
        KeyChoice::Dev => {
            let signature = Signature::sign(SignedKind::Package, id, &DEV_SIGNING_SEED);
            signature.verify(SignedKind::Package, &id, DEFAULT_TRUSTED_KEYS)?;
            fsx::write_new_file(
                &stage.path().join(SIGNATURE_FILE),
                signature.to_canonical().as_bytes(),
                0o444,
            )?;
            signature.signer()
        }
        KeyChoice::None => Signer::None,
    };
    fsx::sync_dir(objects.dir())?;
    fsx::sync_dir(stage.path())?;
    fsx::publish_dir(stage.path(), out)?;
    let mut notes = collected.notes.to_json();
    notes["special_modes_cleared"] = serde_json::to_value(&cleared)?;
    notes["readonly_from_input"] = serde_json::to_value(&readonly_from_input)?;
    Ok(Packed {
        id,
        manifest,
        signer,
        tree,
        notes,
        debs,
    })
}

/// 木の全部のファイルの中身があって、計算し直したハッシュと大きさが合うことを確かめる。
pub fn verify_tree_objects(
    tree: &Tree,
    objects: &Objects,
    verified: &mut BTreeSet<Sha256Digest>,
) -> Result<()> {
    for entry in tree.entries() {
        if let TreeEntryKind::File { size, sha256, .. } = &entry.kind {
            if verified.contains(sha256) {
                // 既に照合した中身でも、今回の索引のサイズはまだ確かめていない。
                let actual = fs::metadata(objects.path(sha256))?.len();
                crate::objects::check_size(sha256, *size, actual)?;
            } else {
                objects.verify(sha256, *size)?;
                verified.insert(*sha256);
            }
        }
    }
    Ok(())
}

/// パッケージのフォルダーを読んで確かめる（説明書き、署名、木の索引、全部の中身）。
pub fn read_package(
    dir: &Path,
    trusted: &[kagiroi_pkg_format::PackagePublicKey],
) -> Result<Packed> {
    let bytes = fs::read(dir.join(MANIFEST_FILE))
        .with_context(|| format!("read {}", dir.join(MANIFEST_FILE).display()))?;
    let manifest = Manifest::parse_canonical(&bytes)?;
    let id = Sha256Digest::of(&bytes);
    let signature_path = dir.join(SIGNATURE_FILE);
    let signer = match fs::read(&signature_path) {
        Ok(sig) => {
            let signature = Signature::parse_canonical(SignedKind::Package, &sig)?;
            signature.verify(SignedKind::Package, &id, trusted)?;
            signature.signer()
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if manifest.requires_signature() {
                bail!(kagiroi_pkg_format::Error::SignatureMissing {
                    package: manifest.name.clone(),
                });
            }
            Signer::None
        }
        Err(err) => return Err(err).context(format!("read {}", signature_path.display())),
    };
    let tree = Tree::decode(&fs::read(dir.join(TREE_FILE))?)?;
    let objects = Objects::open(&dir.join(OBJECTS_DIR));
    verify_tree_objects(&tree, &objects, &mut BTreeSet::new())?;
    check_manifest_against_tree(&manifest, &tree, &objects)?;
    Ok(Packed {
        id,
        manifest,
        signer,
        tree,
        notes: Value::Null,
        debs: Vec::new(),
    })
}
