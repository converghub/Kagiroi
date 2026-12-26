//! 土台と付属ファイルの照合、世代を重ねたときの変更点、ダイジェスト台帳。
use super::{
    BaseArchive, BaseEntry, ComposeOptions, Content, Omissions, PREFIX_ROOT, Plan, Planned, RECORD,
    S_IFDIR, S_IFLNK, S_IFREG, STORE_MIRROR, archive, component_order, conflict, parents,
};
use crate::error::ToolError;
use anyhow::{Context, Result, bail};
use kagiroi_pkg_format::Sha256Digest;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

pub(super) struct Base {
    pub(super) archive: BaseArchive,
    pub(super) entries: Vec<BaseEntry>,
    pub(super) by_name: BTreeMap<String, BaseEntry>,
    pub(super) inputs: serde_json::Map<String, Value>,
    pub(super) packages_txt: String,
    pub(super) mtime: u32,
    pub(super) omitted_base: usize,
    record_text: String,
}

pub(super) struct Changes {
    pub(super) replaced: BTreeSet<String>,
    pub(super) opened_dirs: BTreeMap<String, (u32, u32)>,
}

impl Base {
    pub(super) fn open(options: &ComposeOptions, omissions: &mut Omissions) -> Result<Self> {
        let base_path = options.base_dir.join("rootfs.cpio");
        let base_sha_file = options.base_dir.join("rootfs.cpio.sha256");
        let base_packages = options.base_dir.join("rootfs.packages.txt");
        let base_inputs = options.base_dir.join("rootfs.cpio.inputs.json");
        let archive = BaseArchive::open(&base_path)?;
        let base_sha = archive.sha;
        let recorded = fs::read_to_string(&base_sha_file)
            .with_context(|| format!("read {}", base_sha_file.display()))?;
        if recorded.split_whitespace().next() != Some(base_sha.to_hex().as_str()) {
            bail!(kagiroi_pkg_format::Error::DigestMismatch {
                what: "もとの rootfs.cpio（rootfs.cpio.sha256 の記録）",
                expected: Sha256Digest::parse_hex(recorded.split_whitespace().next().unwrap_or(""))
                    .unwrap_or(Sha256Digest([0; 32])),
                actual: base_sha,
            });
        }
        let inputs: serde_json::Map<String, Value> = serde_json::from_slice(
            &fs::read(&base_inputs).with_context(|| format!("read {}", base_inputs.display()))?,
        )
        .context("rootfs.cpio.inputs.json が JSON の表でない")?;
        if inputs.get("rootfs_sha256").and_then(Value::as_str) != Some(base_sha.to_hex().as_str()) {
            bail!(ToolError::StoreLayout {
                path: base_inputs.display().to_string(),
                reason: "inputs.json の rootfs_sha256 がもとの rootfs.cpio と違う",
            });
        }
        let packages_txt = fs::read_to_string(&base_packages)
            .with_context(|| format!("read {}", base_packages.display()))?;

        let scanned = archive.entries()?;
        let mut records = scanned.iter().filter(|e| e.name == RECORD);
        let record_entry = records
            .next()
            .cloned()
            .ok_or_else(|| ToolError::StoreLayout {
                path: base_path.display().to_string(),
                reason: "ダイジェストの記録が無い",
            })?;
        if record_entry.kind() != S_IFREG || records.next().is_some() {
            bail!(ToolError::StoreLayout {
                path: RECORD.into(),
                reason: "ダイジェストの記録は通常のファイル一つでなければならない",
            });
        }
        let mtime = record_entry.mtime;
        // 置き場だけから組むときは、もとの rootfs の中身を使わない（付属のファイルの書式と時刻だけ）。
        // 外すパス（そのパスと、その下）。土台からも、パッケージの置くものからも外す。
        let mut omitted_base = 0usize;
        let entries = if options.store_only {
            Vec::new()
        } else {
            scanned
                .into_iter()
                .filter(|e| {
                    let keep = omissions.keep(&e.name);
                    if !keep {
                        omitted_base += 1;
                    }
                    keep
                })
                .collect()
        };
        let mut by_name = BTreeMap::new();
        for entry in &entries {
            if let Some(first) = by_name.insert(entry.name.clone(), entry.clone())
                && (first.kind() != S_IFDIR || entry.kind() != S_IFDIR)
            {
                bail!(ToolError::StoreLayout {
                    path: entry.name.clone(),
                    reason: "同じゲストのパスに複数の項目がある",
                });
            }
        }
        let record_text = if options.store_only {
            String::new()
        } else {
            String::from_utf8(archive.read(&record_entry)?)
                .context("ダイジェストの記録が UTF-8 でない")?
        };

        Ok(Self {
            archive,
            entries,
            by_name,
            inputs,
            packages_txt,
            mtime,
            omitted_base,
            record_text,
        })
    }

    fn check_omitted_targets(&self, plan: &Plan, omissions: &Omissions) -> Result<()> {
        if omissions.removed.is_empty() {
            return Ok(());
        }
        for (name, entry) in &self.by_name {
            if entry.kind() != S_IFLNK || plan.entries.contains_key(name) {
                continue;
            }
            if entry.size > abi::boot_view::MAX_VIEW_BYTES as u64 {
                bail!(ToolError::StoreLayout {
                    path: name.clone(),
                    reason: "リンク先がゲストの索引の上限を超える",
                });
            }
            let target = self.archive.read(entry)?;
            if let Ok(target) = std::str::from_utf8(&target) {
                omissions.check_link(name, target)?;
            }
        }
        for (name, entry) in &plan.entries {
            // StoreCommand の実体は別ディスクにあり、生成時にパッケージの
            // 木で解決済み。書庫内の旧コピーを外しても参照先は残る。
            match entry {
                Planned::Symlink(target) => omissions.check_link(name, target)?,
                Planned::StoreCommand(_) => omissions.check_target(name, PREFIX_ROOT)?,
                Planned::Dir(_) | Planned::File { .. } => {}
            }
        }
        Ok(())
    }

    pub(super) fn changes(&self, plan: &Plan, omissions: &Omissions) -> Result<Changes> {
        if plan.entries.contains_key(RECORD) {
            bail!(conflict(
                RECORD,
                "ダイジェストの記録",
                plan.owners.get(RECORD).map(String::as_str).unwrap_or("?"),
                "台帳のパスにはパッケージの項目を置けない",
            ));
        }
        self.check_omitted_targets(plan, omissions)?;
        let base = &self.by_name;
        // もとの rootfs と照らし合わせる。
        let mut replaced: BTreeSet<String> = BTreeSet::new();
        let mut opened_dirs: BTreeMap<String, (u32, u32)> = BTreeMap::new();
        for (path, planned) in &plan.entries {
            if let Some(existing) = base.get(path) {
                let base_is_dir = existing.kind() == S_IFDIR;
                let new_is_dir = matches!(planned, Planned::Dir(_));
                if base_is_dir != new_is_dir {
                    bail!(conflict(
                        path,
                        "もとの rootfs",
                        plan.owners.get(path).map(String::as_str).unwrap_or("?"),
                        "フォルダーとフォルダーでないものが重なる",
                    ));
                }
                if !base_is_dir {
                    replaced.insert(path.clone());
                }
            }
            for dir in parents(path) {
                if let Some(existing) = base.get(&dir) {
                    if existing.kind() != S_IFDIR {
                        bail!(conflict(
                            &dir,
                            "もとの rootfs",
                            plan.owners.get(path).map(String::as_str).unwrap_or("?"),
                            "置くパスの途中が、もとの rootfs ではフォルダーでない",
                        ));
                    }
                    let mode = existing.mode & 0o7777;
                    let declared = matches!(plan.entries.get(&dir), Some(Planned::Dir(Some(_))));
                    // 世代の写しと、置き場のディスクを見せる空のフォルダーは、DisplayOS が読む
                    // （カーネルを通す読み取り）ので、途中のフォルダーを他人に開かない。
                    let private = path == STORE_MIRROR
                        || path.starts_with(&format!("{STORE_MIRROR}/"))
                        || path == PREFIX_ROOT
                        || STORE_MIRROR.starts_with(&format!("{path}/"))
                        || PREFIX_ROOT.starts_with(&format!("{path}/"));
                    if mode & 0o005 != 0o005 && !declared && !private {
                        opened_dirs.insert(dir.clone(), (mode, mode | 0o055));
                    }
                }
            }
        }
        replaced.insert(RECORD.to_string());

        Ok(Changes {
            replaced,
            opened_dirs,
        })
    }

    /// 残す通常ファイルの内容から台帳を作る。元の行がないファイルも記録し、
    /// 行があれば内容・サイズ・名前が一致することを確かめる。
    fn retained_rows(
        &self,
        changes: &Changes,
        omissions: &Omissions,
    ) -> Result<BTreeMap<String, String>> {
        let mut rows = BTreeMap::new();
        for entry in &self.entries {
            let path = &entry.name;
            if entry.kind() != S_IFREG || changes.replaced.contains(path) {
                continue;
            }
            if path.is_empty() || path.contains(['\r', '\n']) {
                bail!(ToolError::StoreLayout {
                    path: path.clone(),
                    reason: "通常ファイルの名前を台帳の一行に記録できない",
                });
            }
            let digest = self.archive.digest(entry)?;
            rows.insert(
                path.clone(),
                format!("{} {} /{path}", digest.to_hex(), entry.size),
            );
        }
        let mut seen = BTreeSet::new();
        for (index, line) in self.record_text.lines().enumerate() {
            if line.is_empty() {
                continue;
            }
            let path = line
                .splitn(3, ' ')
                .nth(2)
                .and_then(|value| value.strip_prefix('/'))
                .ok_or_else(|| ToolError::StoreLayout {
                    path: format!("{RECORD} ({} 行目)", index + 1),
                    reason: "ハッシュ・大きさ・絶対パスがそろっていない",
                })?;
            if path != RECORD && (changes.replaced.contains(path) || omissions.contains(path)) {
                continue;
            }
            if !seen.insert(path) || rows.get(path).map(String::as_str) != Some(line) {
                bail!(ToolError::StoreLayout {
                    path: path.to_string(),
                    reason: "台帳の行が重複しているか通常ファイルと一致しない",
                });
            }
        }
        Ok(rows)
    }

    pub(super) fn digest_record(
        &mut self,
        plan: &Plan,
        changes: &Changes,
        omissions: &Omissions,
        exported: &BTreeSet<String>,
    ) -> Result<(String, usize)> {
        let mut rows = self.retained_rows(changes, omissions)?;
        archive::plan_links(&mut self.entries, &changes.replaced, exported, &mut rows);
        for (path, planned) in &plan.entries {
            if let Planned::File { size, content, .. } = planned {
                let sha = match content {
                    Content::Object(sha) => *sha,
                    Content::Bytes(bytes) => Sha256Digest::of(bytes),
                };
                rows.insert(path.clone(), format!("{} {size} /{path}", sha.to_hex()));
            }
        }
        let mut row_paths: Vec<&String> = rows.keys().collect();
        row_paths.sort_by(|a, b| component_order(a, b));
        let mut record = String::new();
        for path in &row_paths {
            record.push_str(&rows[*path]);
            record.push('\n');
        }

        Ok((record, rows.len()))
    }
}
