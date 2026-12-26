//! `.deb` を読む。
//!
//! `.deb` は ar の書庫で、`debian-binary`（`2.0`）、`control.tar.*`、`data.tar.*` を持つ。
//! maintainer script（`preinst` `postinst` `prerm` `postrm` `config` `triggers`）は実行しない。
//! どれがあったかを報告に出し、要るものは説明書きの準備の宣言で表す。
//!
//! 縮め方は、なし・gzip をこの道具の中で、xz をホストの `xz` で解く（`Cargo.lock` に xz を解く
//! crate が無いため）。zstd・bzip2・lzma は今は断る。
use crate::collect::Collector;
use crate::error::ToolError;
use crate::fsx;
use anyhow::{Context, Result, bail};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// ar の中の 1 つ。
#[derive(Debug, Clone)]
pub struct ArMember {
    pub name: String,
    pub offset: u64,
    pub size: u64,
}

/// `control` の読んだ値。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebControl {
    pub package: String,
    pub version: String,
    pub architecture: String,
    /// 実行しなかった maintainer script の名前。
    pub scripts: Vec<String>,
    /// `conffiles` に挙がっていたパス。
    pub conffiles: Vec<String>,
}

const SCRIPTS: [&str; 6] = [
    "preinst", "postinst", "prerm", "postrm", "config", "triggers",
];

fn deb_error(path: &Path, reason: &'static str) -> anyhow::Error {
    ToolError::DebFormat {
        path: path.display().to_string(),
        reason,
    }
    .into()
}

/// ar の目次を読む。
pub fn read_ar(path: &Path) -> Result<Vec<ArMember>> {
    let mut file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut magic = [0u8; 8];
    file.read_exact(&mut magic)
        .map_err(|_| deb_error(path, "ar の先頭が無い"))?;
    if &magic != b"!<arch>\n" {
        return Err(deb_error(path, "ar の書庫でない"));
    }
    let len = file.metadata()?.len();
    let mut offset = 8u64;
    let mut members = Vec::new();
    while offset < len {
        let mut header = [0u8; 60];
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(&mut header)
            .map_err(|_| deb_error(path, "ar の見出しが途中で切れている"))?;
        if &header[58..60] != b"`\n" {
            return Err(deb_error(path, "ar の見出しの終わりが違う"));
        }
        let name = std::str::from_utf8(&header[..16])
            .map_err(|_| deb_error(path, "ar の名前が読めない"))?
            .trim_end()
            .trim_end_matches('/')
            .to_string();
        let size: u64 = std::str::from_utf8(&header[48..58])
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .ok_or_else(|| deb_error(path, "ar の大きさが読めない"))?;
        let data = offset + 60;
        if data + size > len {
            return Err(deb_error(path, "ar の中身が途中で切れている"));
        }
        members.push(ArMember {
            name,
            offset: data,
            size,
        });
        offset = data + size + (size & 1);
    }
    Ok(members)
}

fn read_member(path: &Path, member: &ArMember) -> Result<Vec<u8>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(member.offset))?;
    let mut out = vec![0u8; member.size as usize];
    file.read_exact(&mut out)?;
    Ok(out)
}

/// `xz` を探す。
fn find_xz() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths)
                .map(|p| p.join("xz"))
                .collect()
        })
        .unwrap_or_default();
    for fixed in ["/opt/homebrew/bin/xz", "/usr/local/bin/xz", "/usr/bin/xz"] {
        candidates.push(PathBuf::from(fixed));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// ar の中の `<stem>.tar*` を、縮めていない tar として読めるようにする。
fn open_member_tar(
    path: &Path,
    members: &[ArMember],
    stem: &str,
    scratch: &Path,
) -> Result<Box<dyn Read>> {
    let candidates: Vec<&ArMember> = members
        .iter()
        .filter(|m| m.name == stem || m.name.starts_with(&format!("{stem}.")))
        .collect();
    let [member] = candidates[..] else {
        return Err(deb_error(
            path,
            "control.tar か data.tar がちょうど 1 つでない",
        ));
    };
    let bytes = read_member(path, member)?;
    match member.name.strip_prefix(stem) {
        Some("") => Ok(Box::new(std::io::Cursor::new(bytes))),
        Some(".gz") => Ok(Box::new(flate2::read::GzDecoder::new(
            std::io::Cursor::new(bytes),
        ))),
        Some(".xz") => {
            let xz = find_xz().ok_or_else(|| ToolError::ExternalTool {
                tool: "xz".into(),
                reason: "見つからない（.deb の data.tar.xz を解くのに使う）".into(),
            })?;
            let packed = scratch.join(format!("{stem}.xz"));
            let unpacked = scratch.join(stem);
            fsx::write_new_file(&packed, &bytes, 0o600)?;
            let output = File::create(&unpacked)?;
            let status = Command::new(&xz)
                .arg("-dc")
                .arg("--")
                .arg(&packed)
                .stdin(Stdio::null())
                .stdout(output)
                .status()
                .with_context(|| format!("run {}", xz.display()))?;
            std::fs::remove_file(&packed)?;
            if !status.success() {
                bail!(ToolError::ExternalTool {
                    tool: xz.display().to_string(),
                    reason: format!("{} を解けなかった（{status}）", member.name),
                });
            }
            Ok(Box::new(BufReader::new(File::open(&unpacked)?)))
        }
        _ => bail!(ToolError::DebCompression {
            path: path.display().to_string(),
            member: member.name.clone(),
        }),
    }
}

fn control_field(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        (k == key).then(|| v.trim().to_string())
    })
}

/// `control.tar` を読む。
pub fn read_control(path: &Path) -> Result<DebControl> {
    let members = read_ar(path)?;
    check_binary(path, &members)?;
    let scratch = fsx::TempDir::new_in(&std::env::temp_dir(), "deb-control")?;
    let mut archive = tar::Archive::new(open_member_tar(
        path,
        &members,
        "control.tar",
        scratch.path(),
    )?);
    let mut control = None;
    let mut scripts = Vec::new();
    let mut conffiles = Vec::new();
    for member in archive.entries()? {
        let mut member = member?;
        let name = member
            .path()?
            .to_string_lossy()
            .trim_start_matches("./")
            .to_string();
        if name == "control" {
            let mut text = String::new();
            member.read_to_string(&mut text)?;
            control = Some(text);
        } else if name == "conffiles" {
            let mut text = String::new();
            member.read_to_string(&mut text)?;
            conffiles = text
                .lines()
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect();
        } else if SCRIPTS.contains(&name.as_str()) {
            scripts.push(name);
        }
    }
    let control = control.ok_or_else(|| deb_error(path, "control.tar に control が無い"))?;
    scripts.sort();
    let field = |key: &'static str| {
        control_field(&control, key).ok_or_else(|| deb_error(path, "control に要る項目が無い"))
    };
    Ok(DebControl {
        package: field("Package")?,
        version: field("Version")?,
        architecture: field("Architecture")?,
        scripts,
        conffiles,
    })
}

fn check_binary(path: &Path, members: &[ArMember]) -> Result<()> {
    let first = members
        .first()
        .filter(|m| m.name == "debian-binary")
        .ok_or_else(|| deb_error(path, "先頭が debian-binary でない"))?;
    let version = read_member(path, first)?;
    if !version.starts_with(b"2.") {
        return Err(deb_error(path, "debian-binary の版が 2.x でない"));
    }
    Ok(())
}

/// `.deb` の `data.tar` を木に取り込み、`control` を返す。
pub fn collect_deb(collector: &mut Collector<'_>, path: &Path) -> Result<DebControl> {
    let control = read_control(path)?;
    let members = read_ar(path)?;
    let scratch = fsx::TempDir::new_in(&std::env::temp_dir(), "deb-data")?;
    let reader = open_member_tar(path, &members, "data.tar", scratch.path())?;
    collector.add_tar(reader, None)?;
    Ok(control)
}
