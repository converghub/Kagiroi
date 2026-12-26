//! 今の世代の `fhs` のパッケージを重ねて、Linux の根を tar に書き出す（`kagiroi-pkg store root`）。
//!
//! 重ね合わせ（[`kagiroi_pkg_format::overlay`]）に、準備の宣言から作るファイルを足してから書く。
//!
//! - `[[user]]` `[[group]]` → `etc/passwd` `etc/group`（番号、名前の順）
//! - `generate = ["ca-bundle"]` → `etc/ssl/certs/ca-certificates.crt`（`usr/share/ca-certificates/`
//!   の下の `.crt` をパスの順につなぐ。今の rootfs の作り方と同じ決まり）
//! - `mime-database` → `usr/share/mime/packages/` の定義から生成する。
//! - `--skip-generator` で飛ばした生成処理を報告に残す。
//!
//! tar は、項目をパスのバイト順に並べ、持ち主を root（0）、時刻を 0 にする。許可は、フォルダーが
//! `0755`（宣言があればその許可）、ファイルが `0644`・`0755`、setuid・setgid の宣言があれば
//! その印を足す、空のファイルは宣言の許可、リンクは `0777`。同じ世代からはいつも同じバイト列になる。
use crate::error::ToolError;
use crate::fsx;
use crate::objects::{HashingReader, hash_reader};
use crate::store::Store;
use anyhow::{Result, bail};
use kagiroi_pkg_format::setup::{Generator, group_text, passwd_text};
use kagiroi_pkg_format::{Profile, Sha256Digest, TreeEntryKind};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Seek, Write};
use std::path::Path;

const CA_SOURCE: &str = "usr/share/ca-certificates/";
const CA_BUNDLE: &str = "etc/ssl/certs/ca-certificates.crt";

/// 根を tar に書き出す。`out` はまだ無い場所。
pub fn export_root(store: &Store, out: &Path, skip: &[Generator]) -> Result<Value> {
    let _reader = store.read_lock()?;
    let (system, system_id) = store.export_generation(Profile::System, None)?;
    let (user, user_id) = store.export_generation(Profile::User, None)?;
    let mut merged = store.overlay_of(&system, &user)?;
    let objects = store.objects();
    let mut generated: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut add = |merged: &mut kagiroi_pkg_format::overlay::Overlay,
                   path: &str,
                   bytes: Vec<u8>,
                   generator: &str|
     -> Result<()> {
        merged.add_generated_file(
            path,
            bytes.len() as u64,
            Sha256Digest::of(&bytes),
            false,
            generator,
        )?;
        generated.insert(path.to_string(), bytes);
        Ok(())
    };
    if !merged.users.is_empty() {
        let text = passwd_text(&merged.users);
        add(&mut merged, "etc/passwd", text.into_bytes(), "passwd")?;
    }
    if !merged.groups.is_empty() {
        let text = group_text(&merged.groups);
        add(&mut merged, "etc/group", text.into_bytes(), "group")?;
    }
    let mut ran = Vec::new();
    let mut skipped = Vec::new();
    for generator in merged.generate.clone() {
        match generator {
            Generator::CaBundle => {
                let mut bundle = Vec::new();
                let mut count = 0usize;
                let tree = merged.tree()?;
                for entry in tree.entries() {
                    let TreeEntryKind::File { sha256, .. } = &entry.kind else {
                        continue;
                    };
                    if entry.path.starts_with(CA_SOURCE) && entry.path.ends_with(".crt") {
                        let data = objects.read(sha256)?;
                        bundle.extend_from_slice(&data);
                        if !data.ends_with(b"\n") {
                            bundle.push(b'\n');
                        }
                        bundle.push(b'\n');
                        count += 1;
                    }
                }
                if count == 0 {
                    bail!(ToolError::GeneratorFailed {
                        name: generator.as_str().to_string(),
                        reason: "usr/share/ca-certificates の下に .crt が無い".into(),
                    });
                }
                add(&mut merged, CA_BUNDLE, bundle, generator.as_str())?;
                ran.push(generator.as_str());
            }
            Generator::MimeDatabase if !skip.contains(&Generator::MimeDatabase) => {
                let tree = merged.tree()?;
                let mut sources = Vec::new();
                for entry in tree.entries() {
                    if let TreeEntryKind::File { sha256, .. } = &entry.kind
                        && entry.path.starts_with("usr/share/mime/packages/")
                        && entry.path.ends_with(".xml")
                    {
                        sources.push((entry.path.clone(), objects.read(sha256)?));
                    }
                }
                for (name, bytes) in crate::mime::generate(&sources)? {
                    add(
                        &mut merged,
                        &format!("usr/share/mime/{name}"),
                        bytes,
                        generator.as_str(),
                    )?;
                }
                ran.push(generator.as_str());
            }
            other if skip.contains(&other) => skipped.push(other.as_str()),
            other => bail!(ToolError::GeneratorUnavailable {
                name: other.as_str().to_string(),
            }),
        }
    }

    let tree = merged.tree()?;
    let dir_modes: BTreeMap<&str, u32> = merged
        .dirs
        .iter()
        .map(|d| (d.path.as_str(), d.mode))
        .collect();
    let empty_modes: BTreeMap<&str, u32> = merged
        .empty_files
        .iter()
        .map(|d| (d.path.as_str(), d.mode))
        .collect();
    let (tar_size, tar_sha256) = fsx::write_output(out, 0o644, |file, _| {
        let mut builder = tar::Builder::new(file);
        builder.mode(tar::HeaderMode::Deterministic);
        for entry in tree.entries() {
            let mut header = tar::Header::new_gnu();
            header.set_mtime(0);
            header.set_uid(0);
            header.set_gid(0);
            header.set_username("root")?;
            header.set_groupname("root")?;
            match &entry.kind {
                TreeEntryKind::Directory => {
                    header.set_entry_type(tar::EntryType::Directory);
                    header.set_size(0);
                    header.set_mode(dir_modes.get(entry.path.as_str()).copied().unwrap_or(0o755));
                    builder.append_data(
                        &mut header,
                        format!("{}/", entry.path),
                        std::io::empty(),
                    )?;
                }
                TreeEntryKind::File {
                    size,
                    sha256,
                    executable,
                } => {
                    let mut mode = if let Some(mode) = empty_modes.get(entry.path.as_str()) {
                        *mode
                    } else {
                        kagiroi_pkg_format::setup::file_mode(
                            *executable,
                            merged.readonly.binary_search(&entry.path).is_ok(),
                            false,
                            false,
                        )
                    };
                    if merged.setuid.contains(&entry.path) {
                        mode |= 0o4000;
                    }
                    if merged.setgid.contains(&entry.path) {
                        mode |= 0o2000;
                    }
                    header.set_entry_type(tar::EntryType::Regular);
                    header.set_size(*size);
                    header.set_mode(mode);
                    if let Some(bytes) = generated.get(&entry.path) {
                        builder.append_data(&mut header, &entry.path, bytes.as_slice())?;
                    } else if empty_modes.contains_key(entry.path.as_str()) {
                        builder.append_data(&mut header, &entry.path, std::io::empty())?;
                    } else {
                        let source = objects.open_object(sha256)?.take(size.saturating_add(1));
                        let mut reader = HashingReader::new(source);
                        builder.append_data(&mut header, &entry.path, &mut reader)?;
                        let (written, actual) = reader.finish();
                        if written != *size || actual != *sha256 {
                            bail!(kagiroi_pkg_format::Error::DigestMismatch {
                                what: "書庫に書いた中身",
                                expected: *sha256,
                                actual,
                            });
                        }
                    }
                }
                TreeEntryKind::Symlink { target } => {
                    header.set_entry_type(tar::EntryType::Symlink);
                    header.set_size(0);
                    header.set_mode(0o777);
                    builder.append_link(&mut header, &entry.path, target)?;
                }
            }
        }
        let file = builder.into_inner()?;
        file.flush()?;
        file.rewind()?;
        hash_reader(file)
    })?;
    let stats = tree.stats();
    Ok(json!({
        "schema": "kagiroi.pkg.store_root.v1",
        "out": out.display().to_string(),
        "tar_sha256": tar_sha256.to_text(),
        "tar_bytes": tar_size,
        "root_tree": tree.digest().to_text(),
        "system_generation": {"number": system.number, "id": system_id.to_text()},
        "user_generation": {"number": user.number, "id": user_id.to_text()},
        "packages": merged.packages,
        "directories": stats.directories,
        "files": stats.files,
        "symlinks": stats.symlinks,
        "file_bytes": stats.file_bytes,
        "setuid": merged.setuid,
        "setgid": merged.setgid,
        "generated": generated.keys().collect::<Vec<_>>(),
        "generators_run": ran,
        "generators_skipped": skipped,
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
    }))
}
