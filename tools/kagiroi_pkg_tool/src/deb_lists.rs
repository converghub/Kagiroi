//! Debian のパッケージの固定した一覧を作る・読む。
//!
//! 一覧のフォルダーは `list.toml`（正規の書き方）と `signature.toml`（Kagiroi の鍵の署名）を持つ。
//!
//! 署名を確かめた索引を使う `from-index` は依存の調査結果も同時に置く。
//! もう一つの入力は、互換用の rootfs を作るときの記録 `dist/compat/rootfs.packages.txt`
//! （`build_compat_rootfs.py` が依存を解いた結果の `名前<TAB>版<TAB>配布元の中のパス`）と、
//! 手元の `.deb` の置き場（`dist/compat/deb-cache`）から作る。`.deb` の SHA-256 と大きさを
//! 計算し、`control` の名前と版が一覧と合うことを確かめる。Debian の署名（Release と Packages）は、
//! この作り方では確かめていない（`origin = "rootfs-packages-txt"` として記録する）。
use crate::deb::read_control;
use crate::dev_key::{DEV_SIGNING_SEED, KeyChoice};
use crate::error::ToolError;
use crate::fsx;
use crate::objects::hash_file;
use anyhow::{Context, Result, bail};
use kagiroi_pkg_format::deb_list::{DebEntry, DebList};
use kagiroi_pkg_format::{Signature, SignedKind};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

pub const LIST_FILE: &str = "list.toml";
pub const SIGNATURE_FILE: &str = "signature.toml";
pub const RESOLVE_FILE: &str = "resolve.json";
pub(crate) const RESOLVE_SCHEMA: &str = "kagiroi.pkg.deb_resolve.v1";

pub(crate) fn resolution_entries(list: &DebList) -> Value {
    Value::Array(
        list.debs
            .iter()
            .map(|d| {
                json!({
                    "package": d.package,
                    "version": d.version,
                    "size": d.size,
                    "sha256": d.sha256.to_text(),
                    "filename": d.filename,
                })
            })
            .collect(),
    )
}

/// resolve.json は補足情報。取得対象は必ず署名済みの一覧から決める。
pub(crate) fn missing_dependencies<'a>(list: &DebList, report: &'a Value) -> Result<&'a Value> {
    let entries_match = report["schema"] == RESOLVE_SCHEMA
        && report["list"] == list.name
        && report["index"]["arch"] == list.arch
        && report["index"]["suite"] == list.suite
        && list
            .index_sha256
            .is_some_and(|hash| report["index"]["packages_sha256"] == hash.to_text())
        && report["debs"] == resolution_entries(list);
    let missing = &report["missing_dependencies"];
    if !entries_match
        || !missing.as_array().is_some_and(|rows| {
            rows.iter().all(|row| {
                row["needed_by"]
                    .as_str()
                    .is_some_and(|name| list.get(name).is_some())
                    && row["requirement"].is_string()
                    && row["candidates"].is_array()
            })
        })
    {
        bail!(ToolError::IndexFormat {
            reason: format!("{RESOLVE_FILE} の形式または対象の一覧が違う"),
        });
    }
    Ok(missing)
}

/// 従来の一覧には依存の調査結果がない。読めない記録を「未解決なし」と解釈しない。
pub fn read_resolution(dir: &Path) -> Result<Option<Value>> {
    let path = dir.join(RESOLVE_FILE);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound && !path.is_symlink() => {
            return Ok(None);
        }
        Err(err) => return Err(err).with_context(|| format!("read {}", path.display())),
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|err| {
        ToolError::IndexFormat {
            reason: format!("{}: {err}", path.display()),
        }
        .into()
    })
}

/// `rootfs.packages.txt` の 1 行。
#[derive(Debug, Clone)]
pub struct PackagesRow {
    pub package: String,
    pub version: String,
    pub filename: String,
}

/// `rootfs.packages.txt` を読む（`release=`・`arch=` と行。`[extra]` から後は読まない）。
pub fn read_packages_txt(path: &Path) -> Result<(String, String, Vec<PackagesRow>)> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let mut release = None;
    let mut arch = None;
    let mut rows = Vec::new();
    for line in text.lines() {
        if line == "[extra]" {
            break;
        }
        if let Some(value) = line.strip_prefix("release=") {
            release = Some(value.to_string());
        } else if let Some(value) = line.strip_prefix("arch=") {
            arch = Some(value.to_string());
        } else if !line.is_empty() {
            let mut parts = line.split('\t');
            match (parts.next(), parts.next(), parts.next(), parts.next()) {
                (Some(package), Some(version), Some(filename), None) => rows.push(PackagesRow {
                    package: package.to_string(),
                    version: version.to_string(),
                    filename: filename.to_string(),
                }),
                _ => bail!(ToolError::DebFormat {
                    path: path.display().to_string(),
                    reason: "rootfs.packages.txt の行が 名前<TAB>版<TAB>パス でない",
                }),
            }
        }
    }
    let release = release.ok_or_else(|| ToolError::DebFormat {
        path: path.display().to_string(),
        reason: "release= が無い",
    })?;
    let arch = arch.ok_or_else(|| ToolError::DebFormat {
        path: path.display().to_string(),
        reason: "arch= が無い",
    })?;
    Ok((release, arch, rows))
}

/// `rootfs.packages.txt` と手元の `.deb` から一覧を作る。`only` が空でなければ、その名前だけ。
/// 手元に無い `.deb` があれば、名前を全部並べて断る。
pub fn make_from_packages_txt(
    packages_txt: &Path,
    deb_cache: &Path,
    name: &str,
    only: &[String],
) -> Result<DebList> {
    let (release, arch, rows) = read_packages_txt(packages_txt)?;
    let mut debs = Vec::new();
    let mut missing = Vec::new();
    for row in rows {
        if !only.is_empty() && !only.contains(&row.package) {
            continue;
        }
        let basename = row.filename.rsplit('/').next().unwrap_or(&row.filename);
        let file = deb_cache.join(basename);
        if !file.is_file() {
            missing.push(row.package.clone());
            continue;
        }
        let control = read_control(&file)?;
        if control.package != row.package {
            bail!(ToolError::DebControlMismatch {
                path: file.display().to_string(),
                field: "Package",
            });
        }
        if control.version != row.version {
            bail!(ToolError::DebControlMismatch {
                path: file.display().to_string(),
                field: "Version",
            });
        }
        let (size, sha256) = hash_file(&file)?;
        debs.push(DebEntry {
            package: row.package,
            version: row.version,
            filename: row.filename,
            sha256,
            size,
        });
    }
    for wanted in only {
        if !debs.iter().any(|d| &d.package == wanted) && !missing.contains(wanted) {
            missing.push(wanted.clone());
        }
    }
    if !missing.is_empty() {
        missing.sort();
        bail!(ToolError::DebMissing { names: missing });
    }
    Ok(DebList::new(
        name.to_string(),
        "debian".into(),
        release,
        arch,
        "rootfs-packages-txt".into(),
        None,
        debs,
    )?)
}

/// 一覧のフォルダーを書く（まだ無い場所）。
pub fn write_list_dir(list: &DebList, out: &Path, key: KeyChoice) -> Result<()> {
    write_list(list, out, key, None)
}

/// 一覧と、同じ索引から作った調査結果を一緒に公開する。
pub fn write_resolved_list_dir(
    list: &DebList,
    out: &Path,
    key: KeyChoice,
    report: &Value,
) -> Result<()> {
    missing_dependencies(list, report)?;
    write_list(list, out, key, Some(report))
}

fn write_list(list: &DebList, out: &Path, key: KeyChoice, report: Option<&Value>) -> Result<()> {
    fsx::ensure_absent(out)?;
    list.validate()?;
    let stage = fsx::TempDir::new_in(fsx::output_parent(out), "deb-list")?;
    let text = list.to_canonical();
    fsx::write_new_file(&stage.path().join(LIST_FILE), text.as_bytes(), 0o444)?;
    if key == KeyChoice::Dev {
        let signature = Signature::sign(SignedKind::DebList, list.id(), &DEV_SIGNING_SEED);
        signature.verify(SignedKind::DebList, &list.id(), crate::store::TRUSTED_KEYS)?;
        fsx::write_new_file(
            &stage.path().join(SIGNATURE_FILE),
            signature.to_canonical().as_bytes(),
            0o444,
        )?;
    }
    if let Some(report) = report {
        fsx::write_new_file(
            &stage.path().join(RESOLVE_FILE),
            &serde_json::to_vec_pretty(report)?,
            0o644,
        )?;
    }
    fsx::sync_dir(stage.path())?;
    fsx::publish_dir(stage.path(), out)
}

/// 一覧のフォルダーを読み、署名を確かめる（一覧には署名が要る）。
pub fn read_list_dir(
    dir: &Path,
    trusted: &[kagiroi_pkg_format::PackagePublicKey],
) -> Result<DebList> {
    let bytes = fs::read(dir.join(LIST_FILE))
        .with_context(|| format!("read {}", dir.join(LIST_FILE).display()))?;
    let list = DebList::parse_canonical(&bytes)?;
    let signature = match fs::read(dir.join(SIGNATURE_FILE)) {
        Ok(bytes) => Signature::parse_canonical(SignedKind::DebList, &bytes)?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            bail!(kagiroi_pkg_format::Error::SignatureMissing {
                package: list.name.clone(),
            })
        }
        Err(err) => return Err(err.into()),
    };
    signature.verify(SignedKind::DebList, &list.id(), trusted)?;
    Ok(list)
}
