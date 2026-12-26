//! FHS の重ね合わせ、既存アカウントの照合、宣言されたファイルの生成。
use super::{
    BaseArchive, BaseEntry, Content, Omissions, Plan, Planned, S_IFREG, component_order, conflict,
};
use crate::error::ToolError;
use crate::objects::Objects;
use anyhow::{Context, Result, bail};
use kagiroi_pkg_format::overlay::Overlay;
use kagiroi_pkg_format::setup::{Generator, group_text, passwd_text};
use kagiroi_pkg_format::{Tree, TreeEntryKind};
use std::collections::BTreeMap;

const CA_SOURCE: &str = "usr/share/ca-certificates/";
const CA_BUNDLE: &str = "etc/ssl/certs/ca-certificates.crt";
const MIME_PACKAGES: &str = "usr/share/mime/packages/";
const MIME_ROOT: &str = "usr/share/mime";

#[derive(Default)]
pub(super) struct Setup {
    pub(super) generated: Vec<String>,
    pub(super) kept_accounts: Vec<String>,
    pub(super) ran: Vec<&'static str>,
    pub(super) skipped: Vec<&'static str>,
}

fn place_overlay(plan: &mut Plan, merged: &Overlay) -> Result<Tree> {
    // fhs の重ね合わせ。準備の宣言の許可、setuid、空のファイル。
    let overlay_tree = merged.tree()?;
    let dir_modes: BTreeMap<String, u32> = merged
        .dirs
        .iter()
        .map(|d| (d.path.clone(), d.mode))
        .collect();
    let empty_modes: BTreeMap<String, u32> = merged
        .empty_files
        .iter()
        .map(|d| (d.path.clone(), d.mode))
        .collect();
    for entry in overlay_tree.entries() {
        let owner = merged.owner(&entry.path).unwrap_or("fhs").to_string();
        let planned = match &entry.kind {
            TreeEntryKind::Directory => Planned::Dir(dir_modes.get(&entry.path).copied()),
            TreeEntryKind::File {
                size,
                sha256,
                executable,
            } => {
                let mut mode = empty_modes.get(&entry.path).copied().unwrap_or_else(|| {
                    kagiroi_pkg_format::setup::file_mode(
                        *executable,
                        merged.readonly.binary_search(&entry.path).is_ok(),
                        false,
                        false,
                    )
                });
                if merged.setuid.binary_search(&entry.path).is_ok() {
                    mode |= 0o4000;
                }
                if merged.setgid.binary_search(&entry.path).is_ok() {
                    mode |= 0o2000;
                }
                Planned::File {
                    mode,
                    size: *size,
                    content: if *size == 0 {
                        Content::Bytes(Vec::new())
                    } else {
                        Content::Object(*sha256)
                    },
                }
            }
            TreeEntryKind::Symlink { target } => Planned::Symlink(target.clone()),
        };
        plan.put(entry.path.clone(), planned, &owner)?;
    }

    Ok(overlay_tree)
}

/// 宣言した利用者・グループの行を、もとの `etc/passwd`・`etc/group` の行のあとに足す。
///
/// もとに同じ名前の行があり、パスワードの欄（2 つ目）のほかがすべて同じなら、同じ利用者とみなして
/// もとの行を残す（`!` と `x` の違いは、どちらもパスワードでは入れないので同じとみなす）。名前は
/// 同じでほかの欄が違う、または番号（3 つ目）がもとで別の名前に使われている、は断る。返すのは
/// 新しい中身と、もとの行を残した名前。
fn merge_accounts(base: &str, lines: &str, what: &'static str) -> Result<(String, Vec<String>)> {
    let mut out = String::from(base);
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    let fields = |line: &str| line.split(':').map(str::to_string).collect::<Vec<_>>();
    let without_password = |f: &[String]| {
        f.iter()
            .enumerate()
            .filter(|(i, _)| *i != 1)
            .map(|(_, v)| v.clone())
            .collect::<Vec<_>>()
    };
    let mut kept = Vec::new();
    for line in lines.lines() {
        let new = fields(line);
        let name = new[0].clone();
        let id = new.get(2).cloned().unwrap_or_default();
        let same_name = base.lines().map(fields).find(|f| f[0] == name);
        let same_id = base
            .lines()
            .map(fields)
            .find(|f| f.get(2) == Some(&id) && f[0] != name);
        if same_id.is_some() {
            bail!(conflict(
                what,
                "もとの rootfs",
                &name,
                "番号がもとの rootfs で別の名前に使われている"
            ));
        }
        match same_name {
            Some(existing) if without_password(&existing) == without_password(&new) => {
                kept.push(name);
            }
            Some(_) => bail!(conflict(
                what,
                "もとの rootfs",
                &name,
                "同じ名前が違う内容でもとの rootfs にある"
            )),
            None => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    Ok((out, kept))
}

fn accounts(
    plan: &mut Plan,
    merged: &Overlay,
    base: &BTreeMap<String, BaseEntry>,
    base_cpio: &BaseArchive,
    report: &mut Setup,
) -> Result<()> {
    let base_text = |name: &str| -> Result<String> {
        match base.get(name) {
            Some(entry) if entry.kind() == S_IFREG => String::from_utf8(base_cpio.read(entry)?)
                .with_context(|| format!("もとの {name} が UTF-8 でない")),
            Some(_) => bail!(ToolError::StoreLayout {
                path: name.to_string(),
                reason: "もとのアカウント一覧が通常のファイルでない",
            }),
            None => Ok(String::new()),
        }
    };

    for (path, owner, kind, lines) in [
        ("etc/passwd", "passwd", "user", passwd_text(&merged.users)),
        ("etc/group", "group", "group", group_text(&merged.groups)),
    ] {
        if lines.is_empty() {
            continue;
        }
        let (text, kept) = merge_accounts(&base_text(path)?, &lines, path)?;
        report
            .kept_accounts
            .extend(kept.into_iter().map(|name| format!("{kind}:{name}")));
        plan.put_bytes(path.into(), text.into_bytes(), owner)?;
        report.generated.push(path.to_string());
    }
    Ok(())
}

struct Sources<'a> {
    base: &'a BTreeMap<String, BaseEntry>,
    archive: &'a BaseArchive,
    overlay: &'a Tree,
    objects: &'a Objects,
    omissions: &'a Omissions,
}

impl Sources<'_> {
    fn collect(&self, dir: &str, suffix: &str) -> Result<BTreeMap<String, Vec<u8>>> {
        let included = |path: &str| {
            path.starts_with(dir) && path.ends_with(suffix) && !self.omissions.contains(path)
        };
        let mut sources = BTreeMap::new();
        for entry in self.base.values() {
            if entry.kind() == S_IFREG
                && included(&entry.name)
                && self.overlay.get(&entry.name).is_none()
            {
                sources.insert(entry.name.clone(), self.archive.read(entry)?);
            }
        }
        for entry in self.overlay.entries() {
            if let TreeEntryKind::File { sha256, .. } = &entry.kind
                && included(&entry.path)
            {
                sources.insert(entry.path.clone(), self.objects.read(sha256)?);
            }
        }
        Ok(sources)
    }

    fn ca_bundle(&self) -> Result<Vec<u8>> {
        let sources = self.collect(CA_SOURCE, ".crt")?;
        let mut names: Vec<&String> = sources.keys().collect();
        names.sort_by(|a, b| component_order(a, b));
        let mut bundle = Vec::new();
        for name in &names {
            let data = &sources[*name];
            bundle.extend_from_slice(data);
            if !data.ends_with(b"\n") {
                bundle.push(b'\n');
            }
            bundle.push(b'\n');
        }
        if names.is_empty() {
            bail!(ToolError::GeneratorFailed {
                name: Generator::CaBundle.as_str().to_string(),
                reason: "usr/share/ca-certificates の下に .crt が無い".into(),
            });
        }
        Ok(bundle)
    }
}

pub(super) fn apply(
    plan: &mut Plan,
    merged: &Overlay,
    source: &super::base::Base,
    objects: &Objects,
    skip: &[Generator],
    omissions: &Omissions,
) -> Result<Setup> {
    let overlay = place_overlay(plan, merged)?;
    let mut report = Setup::default();
    accounts(plan, merged, &source.by_name, &source.archive, &mut report)?;
    let sources = Sources {
        base: &source.by_name,
        archive: &source.archive,
        objects,
        overlay: &overlay,
        omissions,
    };
    for &generator in &merged.generate {
        match generator {
            Generator::CaBundle => {
                plan.put_bytes(CA_BUNDLE.into(), sources.ca_bundle()?, "ca-bundle")?;
                report.generated.push(CA_BUNDLE.into());
            }
            Generator::MimeDatabase if !skip.contains(&generator) => {
                let inputs = sources.collect(MIME_PACKAGES, ".xml")?;
                for (name, bytes) in crate::mime::generate(&inputs.into_iter().collect::<Vec<_>>())?
                {
                    let path = format!("{MIME_ROOT}/{name}");
                    plan.put_bytes(path.clone(), bytes, "mime-database")?;
                    report.generated.push(path);
                }
            }
            other if skip.contains(&other) => {
                report.skipped.push(other.as_str());
                continue;
            }
            other => bail!(ToolError::GeneratorUnavailable {
                name: other.as_str().to_string()
            }),
        }
        report.ran.push(generator.as_str());
    }
    Ok(report)
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn declared_accounts_already_in_the_base_are_kept_unless_they_disagree() {
        let base = "root:x:0:0:root:/root:/bin/bash\ndawn:!:1000:1000:Dawn:/tmp/dawn:/bin/sh\n";
        // パスワードの欄だけが違う: もとの行を残す。
        let (text, kept) = merge_accounts(
            base,
            "dawn:x:1000:1000:Dawn:/tmp/dawn:/bin/sh\nnew:x:1001:1001::/home/new:/bin/sh\n",
            "etc/passwd",
        )
        .unwrap();
        assert_eq!(kept, vec!["dawn".to_string()]);
        assert_eq!(text, format!("{base}new:x:1001:1001::/home/new:/bin/sh\n"));
        // 名前は同じでホームが違う、番号が別の名前に使われている: 断る。
        for line in [
            "dawn:x:1000:1000:Dawn:/home/dawn:/bin/sh\n",
            "other:x:1000:1000::/tmp:/bin/sh\n",
        ] {
            let err = merge_accounts(base, line, "etc/passwd").unwrap_err();
            assert_eq!(crate::error::error_code(&err), Some("PKG_OVERLAY_CONFLICT"));
        }
        // グループも同じ決まり。
        let (_, kept) =
            merge_accounts("root:x:0:\ndawn:!:1000:\n", "dawn:x:1000:\n", "etc/group").unwrap();
        assert_eq!(kept, vec!["dawn".to_string()]);
    }
}
