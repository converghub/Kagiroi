//! Debian の公式のミラーから、署名された索引（InRelease と、それが指す Packages）と、固定した
//! 一覧の `.deb` を取りに行き、確かめる（`kagiroi-pkg fetch index`・`fetch debs`・
//! `deb-list from-index`）。
//!
//! 決まり:
//!
//! - 接続するのは、計画に挙げた URL だけ。計画は、ミラーの URL・suite・component・arch（索引）
//!   か、署名を確かめた一覧（`.deb`）からだけ作る。https だけを使う。転送（リダイレクト）は、
//!   その URL と同じホストの中だけ、5 回まで追う。
//! - 索引の署名は、ホストの `gpgv` で確かめる。Debian 12 の archive key の主鍵の全体の指紋
//!   （[`ARCHIVE_KEY_FINGERPRINT`]）で、正しい署名（`GOODSIG` と `VALIDSIG` の組）があることを
//!   求める（同じ InRelease のほかの署名者の鍵は無くてよい）。読むのは署名された本文だけ。
//! - Packages は、InRelease の `SHA256:` の欄の大きさと SHA-256 を、`.deb` は一覧の大きさと
//!   SHA-256 を確かめる。合わないファイルは消す。`.deb` は control の名前と版も一覧と比べる。
//! - 書くのは出力のフォルダーの中だけ。取得中のファイルは `.partial…` に置き、確かめてから決まった
//!   名前にする。取得のたびに、URL・大きさ・SHA-256・結果を `record.jsonl` に 1 行ずつ足す。
//! - 取得したものは実行しない（`.deb` は control を読むだけで、maintainer script は実行しない）。
//! - `--dry-run` は何にも接続せず、接続する URL と、期待する大きさ・SHA-256 を並べる。
//!
//! ネットワークに出るのは [`Curl::fetch`] だけ（ホストの `curl`）。署名の確認は [`Gpgv::verify`]
//! （ホストの `gpgv`）。試験では、この 2 つを手元のファイルを返す代わりのものに替える。
use crate::deb::read_control;
use crate::deb_lists::{
    RESOLVE_SCHEMA, missing_dependencies, read_packages_txt, resolution_entries,
};
use crate::error::ToolError;
use crate::fsx;
use crate::objects::hash_file;
use anyhow::{Context, Result, bail};
use kagiroi_pkg_format::Sha256Digest;
use kagiroi_pkg_format::deb_list::{DebEntry, DebList};
use serde_json::{Value, json};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

/// 公式のミラー（`build_compat_rootfs.py` の `DEBIAN_BASE` と同じ）。
pub const DEBIAN_MIRROR: &str = "https://deb.debian.org/debian";
/// Debian 12 の archive key の取得元（`kagiroi_debian_browser.py` と同じ）。
pub const ARCHIVE_KEY_URL: &str = "https://ftp-master.debian.org/keys/archive-key-12.asc";
/// Debian 12 の archive key の主鍵の全体の指紋（`kagiroi_debian_browser.py` と同じ）。
pub const ARCHIVE_KEY_FINGERPRINT: &str = "B8B80B5B623EAB6AD8775C45B7C5D7D6350947F8";
/// 出力のフォルダーの中の置き場所。
pub const ARCHIVE_KEY_FILE: &str = "keys/archive-key-12.asc";
pub const RECORD_FILE: &str = "record.jsonl";
pub const DEBS_DIR: &str = "debs";
/// 一覧のフォルダーに添える、依存を調べた結果（署名の外の参考）。
pub use crate::deb_lists::RESOLVE_FILE;
const MAX_KEY_BYTES: u64 = 1 << 20;
const MAX_INRELEASE_BYTES: u64 = 16 << 20;
const MAX_REDIRECTS: usize = 5;
/// このファイル（ネットワークに出る処理の場所。`--dry-run` の出力に載せる）。
const SOURCE_FILE: &str = "tools/kagiroi_pkg_tool/src/debian.rs";

// ---------------------------------------------------------------------------
// URL

/// `https://<host>[:port]/<path>` のホスト（小文字）。決まりに合わない URL は `None`。
pub fn url_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    if url
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '?' | '#' | '\\'))
    {
        return None;
    }
    let (authority, path) = rest.split_once('/')?;
    if authority.is_empty() || authority.contains('@') || authority.starts_with('[') {
        return None;
    }
    if path.split('/').any(|part| part == ".." || part == ".") {
        return None;
    }
    let host = match authority.split_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => host,
        Some(_) => return None,
        None => authority,
    };
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

/// 接続してよい URL か（https で、ホストが `allowed_hosts` の中）。
pub fn check_url(url: &str, allowed_hosts: &[String]) -> Result<()> {
    match url_host(url) {
        Some(host) if allowed_hosts.contains(&host) => Ok(()),
        Some(host) => bail!(ToolError::FetchRefused {
            url: url.to_string(),
            reason: format!("ホスト {host} は計画の外（{}）", allowed_hosts.join(", ")),
        }),
        None => bail!(ToolError::FetchRefused {
            url: url.to_string(),
            reason: "https://<ホスト>/<パス> の形でない".into(),
        }),
    }
}

fn mirror_base(mirror: &str) -> Result<(String, String)> {
    let base = mirror.trim_end_matches('/').to_string();
    let host = url_host(&format!("{base}/")).ok_or_else(|| ToolError::FetchRefused {
        url: mirror.to_string(),
        reason: "ミラーは https://<ホスト>/<パス> の形".into(),
    })?;
    Ok((base, host))
}

fn word_ok(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

// ---------------------------------------------------------------------------
// 取得（ネットワーク）

/// URL をファイルに取りに行くもの。
pub trait Fetcher {
    /// `url` を `dest`（まだ無いファイル）に書く。`max_bytes` を超えたら失敗する。転送は
    /// `allowed_hosts` の中だけ追う。
    fn fetch(&self, url: &str, dest: &Path, max_bytes: u64, allowed_hosts: &[String])
    -> Result<()>;
}

fn find_program(name: &str, fixed: &[&str]) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = fixed.iter().map(PathBuf::from).collect();
    if let Some(paths) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&paths).map(|p| p.join(name)));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// ホストの `curl` で取りに行く。転送を自分では追わせず（`--max-redirs 0`）、転送先のホストを
/// 確かめてから次を頼む。
pub struct Curl {
    program: PathBuf,
}

impl Curl {
    pub fn find() -> Result<Self> {
        let program =
            find_program("curl", &["/usr/bin/curl"]).ok_or_else(|| ToolError::ExternalTool {
                tool: "curl".into(),
                reason: "見つからない".into(),
            })?;
        Ok(Self { program })
    }
}

impl Fetcher for Curl {
    fn fetch(
        &self,
        url: &str,
        dest: &Path,
        max_bytes: u64,
        allowed_hosts: &[String],
    ) -> Result<()> {
        let mut current = url.to_string();
        for _ in 0..=MAX_REDIRECTS {
            check_url(&current, allowed_hosts)?;
            let _ = fs::remove_file(dest);
            let output = Command::new(&self.program)
                .arg("-q")
                .args(["--silent", "--show-error", "--globoff"])
                .args(["--proto", "=https", "--max-redirs", "0"])
                .args(["--connect-timeout", "30", "--max-time", "3600"])
                .arg("--max-filesize")
                .arg(max_bytes.to_string())
                .arg("--output")
                .arg(dest)
                .args(["--write-out", "%{http_code} %{redirect_url}"])
                .arg(&current)
                .output()
                .with_context(|| format!("run {}", self.program.display()))?;
            if !output.status.success() {
                let _ = fs::remove_file(dest);
                bail!(ToolError::FetchFailed {
                    url: current,
                    reason: format!(
                        "curl {}: {}",
                        output.status,
                        String::from_utf8_lossy(&output.stderr).trim()
                    ),
                });
            }
            let out = String::from_utf8_lossy(&output.stdout).to_string();
            let (code, redirect) = out.split_once(' ').unwrap_or((out.as_str(), ""));
            match code {
                "200" => {
                    let size = fs::metadata(dest).map(|m| m.len()).unwrap_or(u64::MAX);
                    if size > max_bytes {
                        let _ = fs::remove_file(dest);
                        bail!(ToolError::FetchFailed {
                            url: current,
                            reason: format!("{size} バイトで、上限 {max_bytes} を超える"),
                        });
                    }
                    return Ok(());
                }
                "301" | "302" | "303" | "307" | "308" => {
                    let _ = fs::remove_file(dest);
                    let next = redirect.trim().to_string();
                    // 転送先も同じ決まりで確かめる（ホストの外なら断る）。
                    check_url(&next, allowed_hosts).with_context(|| {
                        format!("{current} から {next} への転送（HTTP {code}）")
                    })?;
                    current = next;
                }
                other => {
                    let _ = fs::remove_file(dest);
                    bail!(ToolError::FetchFailed {
                        url: current,
                        reason: format!("HTTP {other}"),
                    });
                }
            }
        }
        let _ = fs::remove_file(dest);
        bail!(ToolError::FetchFailed {
            url: url.to_string(),
            reason: format!("転送が {MAX_REDIRECTS} 回を超えた"),
        })
    }
}

// ---------------------------------------------------------------------------
// 署名の確認

/// InRelease の署名を確かめ、署名された本文を返すもの。
pub trait ReleaseCheck {
    /// `key` は鍵（ASCII armor か binary）。`work` は書いてよい一時のフォルダー。
    fn verify(&self, key: &[u8], inrelease: &Path, work: &Path) -> Result<Vec<u8>>;
    /// 求める主鍵の指紋（報告用）。
    fn fingerprint(&self) -> &str;
}

/// ホストの `gpgv` で確かめる。
pub struct Gpgv {
    program: PathBuf,
    fingerprint: String,
}

impl Gpgv {
    pub fn find(fingerprint: &str) -> Result<Self> {
        let program = find_program(
            "gpgv",
            &[
                "/opt/homebrew/bin/gpgv",
                "/usr/local/bin/gpgv",
                "/usr/bin/gpgv",
            ],
        )
        .ok_or_else(|| ToolError::ExternalTool {
            tool: "gpgv".into(),
            reason: "見つからない".into(),
        })?;
        Ok(Self {
            program,
            fingerprint: fingerprint.to_ascii_uppercase(),
        })
    }
}

impl ReleaseCheck for Gpgv {
    fn verify(&self, key: &[u8], inrelease: &Path, work: &Path) -> Result<Vec<u8>> {
        let keyring = work.join("archive-key.gpg");
        fsx::write_new_file(&keyring, &dearmor(key)?, 0o600)?;
        let home = work.join("gnupg");
        fs::create_dir(&home)?;
        fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        // 署名された本文は標準出力に出させる（gpgv 2.5.24 は `--output <ファイル>` に何も
        // 書かなかった）。状態の行は標準エラーに出させ、`[GNUPG:]` の行だけを読む。
        let output = Command::new(&self.program)
            .arg("--homedir")
            .arg(&home)
            .arg("--keyring")
            .arg(&keyring)
            .args(["--status-fd", "2", "--output", "-"])
            .arg(inrelease)
            .output()
            .with_context(|| format!("run {}", self.program.display()))?;
        // 同じ InRelease のほかの署名者の鍵が無いと gpgv は 0 以外で終わる。決めた鍵の正しい
        // 署名があるかだけを、状態の行で判定する。
        let status = String::from_utf8_lossy(&output.stderr);
        if !trusted_signature(&status, &self.fingerprint) {
            bail!(ToolError::IndexSignature {
                reason: format!(
                    "主鍵 {} の正しい署名が無い（gpgv {}）",
                    self.fingerprint, output.status
                ),
            });
        }
        let text = output.stdout;
        if text.is_empty() {
            bail!(ToolError::IndexSignature {
                reason: "署名された本文が空".into(),
            });
        }
        Ok(text)
    }

    fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
}

/// `gpgv --status-fd` の行から、決めた主鍵の完全な署名（`GOODSIG` のあとの `VALIDSIG`）が
/// あるかを見る（`kagiroi_debian_browser.py` の `trusted_archive_signature` と同じ判定）。
pub fn trusted_signature(status: &str, fingerprint: &str) -> bool {
    let mut signer: Option<&str> = None;
    for record in status.lines() {
        let fields: Vec<&str> = record.split_whitespace().collect();
        if fields.len() < 2 || fields[0] != "[GNUPG:]" {
            continue;
        }
        match fields[1] {
            "NEWSIG" => signer = None,
            "GOODSIG" if fields.len() >= 3 => signer = Some(fields[2]),
            "VALIDSIG" if fields.len() >= 12 => {
                if let Some(key) = signer
                    && fields[2].ends_with(key)
                    && fields[11].eq_ignore_ascii_case(fingerprint)
                {
                    return true;
                }
                signer = None;
            }
            _ => {}
        }
    }
    false
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// ASCII armor の公開鍵を binary にする（binary ならそのまま返す）。
pub fn dearmor(key: &[u8]) -> Result<Vec<u8>> {
    const BEGIN: &str = "-----BEGIN PGP PUBLIC KEY BLOCK-----";
    let Ok(text) = std::str::from_utf8(key) else {
        return Ok(key.to_vec());
    };
    let Some(start) = text.find(BEGIN) else {
        return Ok(key.to_vec());
    };
    let mut lines = text[start + BEGIN.len()..].lines().skip(1);
    let mut body = String::new();
    let mut in_headers = true;
    for line in lines.by_ref() {
        let line = line.trim_end();
        if in_headers {
            if line.is_empty() {
                in_headers = false;
                continue;
            }
            if line.contains(": ") {
                continue;
            }
            in_headers = false;
        }
        if line.starts_with('=') || line.starts_with("-----END") {
            break;
        }
        body.push_str(line);
    }
    match base64_decode(&body) {
        Some(bytes) if !bytes.is_empty() => Ok(bytes),
        _ => bail!(ToolError::IndexSignature {
            reason: "鍵の ASCII armor が読めない".into(),
        }),
    }
}

// ---------------------------------------------------------------------------
// Release（InRelease の署名された本文）

/// Release の必要な欄。
#[derive(Debug, Clone, Default)]
pub struct Release {
    pub fields: BTreeMap<String, String>,
    /// `SHA256:` の欄（SHA-256、大きさ、パス）。
    pub sha256: Vec<(Sha256Digest, u64, String)>,
}

impl Release {
    pub fn parse(text: &str) -> Result<Self> {
        let mut release = Release::default();
        let mut section: Option<String> = None;
        for line in text.lines() {
            if let Some(item) = line.strip_prefix(' ') {
                if section.as_deref() == Some("SHA256") {
                    let parts: Vec<&str> = item.split_whitespace().collect();
                    let [hex, size, path] = parts[..] else {
                        bail!(ToolError::IndexFormat {
                            reason: format!("SHA256 の行が読めない: {item}"),
                        });
                    };
                    let digest =
                        Sha256Digest::parse_hex(hex).ok_or_else(|| ToolError::IndexFormat {
                            reason: format!("SHA256 の値が読めない: {hex}"),
                        })?;
                    let size: u64 = size.parse().map_err(|_| ToolError::IndexFormat {
                        reason: format!("大きさが読めない: {size}"),
                    })?;
                    release.sha256.push((digest, size, path.to_string()));
                }
                continue;
            }
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            section = Some(key.to_string());
            release
                .fields
                .insert(key.to_string(), value.trim().to_string());
        }
        Ok(release)
    }

    pub fn field(&self, key: &str) -> Option<&str> {
        self.fields.get(key).map(String::as_str)
    }

    /// `path` の大きさと SHA-256（ちょうど 1 つ）。
    pub fn entry(&self, path: &str) -> Result<(Sha256Digest, u64)> {
        let found: Vec<_> = self.sha256.iter().filter(|(_, _, p)| p == path).collect();
        match found[..] {
            [(digest, size, _)] => Ok((*digest, *size)),
            _ => bail!(ToolError::IndexFormat {
                reason: format!("署名された索引に {path} がちょうど 1 つ無い"),
            }),
        }
    }
}

/// RFC 2822 の日時（`Sat, 09 Aug 2025 09:48:47 UTC`）を UNIX 秒にする。
pub fn parse_release_date(text: &str) -> Option<i64> {
    let text = text.split_once(", ").map(|(_, rest)| rest).unwrap_or(text);
    let parts: Vec<&str> = text.split_whitespace().collect();
    let [day, month, year, time, zone] = parts[..] else {
        return None;
    };
    if !matches!(zone, "UTC" | "GMT" | "+0000" | "Z") {
        return None;
    }
    let day: i64 = day.parse().ok()?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|m| *m == month)? as i64
        + 1;
    let year: i64 = year.parse().ok()?;
    let hms: Vec<i64> = time
        .split(':')
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let [h, m, s] = hms[..] else {
        return None;
    };
    // 暦の日から UNIX の日へ（Howard Hinnant の days_from_civil）。
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + m * 60 + s)
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn check_release(release: &Release, suite: &str) -> Result<()> {
    if release.field("Codename") != Some(suite) && release.field("Suite") != Some(suite) {
        bail!(ToolError::IndexFormat {
            reason: format!(
                "署名された Codename・Suite が {suite} でない（{:?}・{:?}）",
                release.field("Codename"),
                release.field("Suite")
            ),
        });
    }
    if let Some(valid) = release.field("Valid-Until") {
        let until = parse_release_date(valid).ok_or_else(|| ToolError::IndexFormat {
            reason: format!("Valid-Until が読めない: {valid}"),
        })?;
        if until <= now_unix() {
            bail!(ToolError::IndexFormat {
                reason: format!("索引の期限（Valid-Until: {valid}）が過ぎている"),
            });
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 記録と置き方

/// `record.jsonl` の 1 行。
fn record_line(
    url: &str,
    out: &str,
    expected: Option<(u64, Sha256Digest)>,
    actual: Option<(u64, Sha256Digest)>,
    result: &str,
    reason: &str,
) -> Value {
    json!({
        "schema": "kagiroi.pkg.fetch_record.v1",
        "fetched_at_unix": now_unix(),
        "url": url,
        "out": out,
        "expected_size": expected.map(|(size, _)| size),
        "expected_sha256": expected.map(|(_, sha)| sha.to_text()),
        "size": actual.map(|(size, _)| size),
        "sha256": actual.map(|(_, sha)| sha.to_text()),
        "result": result,
        "reason": reason,
    })
}

fn append_record(out: &Path, lines: &[Value]) -> Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    let path = out.join(RECORD_FILE);
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("open {}", path.display()))?;
    for line in lines {
        writeln!(file, "{line}")?;
    }
    file.sync_all()?;
    Ok(())
}

/// 確かめたファイルを決まった場所に置く。同じ中身がもうあればそのまま、違えば断る。
fn place(staged: &Path, out: &Path, rel: &str) -> Result<&'static str> {
    let dest = out.join(rel);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::File::open(staged)?.sync_all()?;
    if fsx::rename_if_absent(staged, &dest)? {
        fsx::sync_dir(fsx::output_parent(&dest))?;
        return Ok("fetched");
    }
    if !dest.symlink_metadata()?.is_file() || hash_file(staged)? != hash_file(&dest)? {
        bail!(ToolError::OutputExists {
            path: dest.display().to_string(),
        });
    }
    fs::remove_file(staged)?;
    Ok("present")
}

fn check_expected(
    url: &str,
    path: &Path,
    expected: (u64, Sha256Digest),
) -> Result<(u64, Sha256Digest)> {
    let actual = hash_file(path)?;
    if actual != expected {
        let _ = fs::remove_file(path);
        bail!(ToolError::FetchMismatch {
            url: url.to_string(),
            expected: format!("{} バイト {}", expected.0, expected.1.to_text()),
            actual: format!("{} バイト {}", actual.0, actual.1.to_text()),
        });
    }
    Ok(actual)
}

fn source_note(functions: &[&str]) -> Value {
    json!({"file": SOURCE_FILE, "functions": functions})
}

// ---------------------------------------------------------------------------
// 索引

/// 索引を取りに行くときの入力。
pub struct IndexOptions {
    pub mirror: String,
    pub suite: String,
    pub component: String,
    pub arch: String,
    /// 出力のフォルダー（無ければ作る）。
    pub out: PathBuf,
    /// 手元の archive key（あれば取りに行かない）。
    pub archive_key: Option<PathBuf>,
    pub dry_run: bool,
}

fn index_rel(suite: &str, component: &str, arch: &str) -> (String, String, String) {
    (
        format!("dists/{suite}/InRelease"),
        format!("{component}/binary-{arch}/Packages.gz"),
        format!("dists/{suite}/{component}/binary-{arch}/Packages.gz"),
    )
}

fn check_words(suite: &str, component: &str, arch: &str) -> Result<()> {
    for (what, value) in [("suite", suite), ("component", component), ("arch", arch)] {
        if !word_ok(value) {
            bail!(ToolError::IndexFormat {
                reason: format!("{what} は小文字・数字・- の短い語: {value}"),
            });
        }
    }
    Ok(())
}

/// 署名された索引（archive key、InRelease、Packages.gz）を取りに行き、確かめて置く。
pub fn fetch_index(
    options: &IndexOptions,
    fetcher: &dyn Fetcher,
    check: &dyn ReleaseCheck,
) -> Result<Value> {
    let (base, host) = mirror_base(&options.mirror)?;
    check_words(&options.suite, &options.component, &options.arch)?;
    let key_host = url_host(ARCHIVE_KEY_URL).expect("fixed url");
    let (inrelease_rel, packages_name, packages_rel) =
        index_rel(&options.suite, &options.component, &options.arch);
    let inrelease_url = format!("{base}/{inrelease_rel}");
    let by_hash_dir = format!(
        "{base}/dists/{}/{}/binary-{}/by-hash/SHA256",
        options.suite, options.component, options.arch
    );

    if options.dry_run {
        let mut connections = Vec::new();
        if options.archive_key.is_none() {
            connections.push(json!({
                "purpose": "archive-key",
                "url": ARCHIVE_KEY_URL,
                "out": ARCHIVE_KEY_FILE,
                "expected_size": null,
                "expected_sha256": null,
                "max_bytes": MAX_KEY_BYTES,
                "check": format!("InRelease の確認で、gpgv の VALIDSIG の主鍵の指紋が {} であること", check.fingerprint()),
                "redirects_followed_within": [key_host],
                "note": "索引でも .deb でもない接続。--archive-key で手元の鍵を渡せば接続しない",
            }));
        }
        connections.push(json!({
            "purpose": "inrelease",
            "url": inrelease_url,
            "out": inrelease_rel,
            "expected_size": null,
            "expected_sha256": null,
            "max_bytes": MAX_INRELEASE_BYTES,
            "check": format!("gpgv で主鍵 {} の正しい署名、署名された Codename が {}、Valid-Until（あれば）", check.fingerprint(), options.suite),
            "redirects_followed_within": [host],
        }));
        connections.push(json!({
            "purpose": "packages-index",
            "url": format!("{by_hash_dir}/<InRelease の SHA256 の欄の {packages_name} の値>"),
            "out": packages_rel,
            "expected_size": format!("InRelease の SHA256 の欄の {packages_name} の大きさ"),
            "expected_sha256": format!("InRelease の SHA256 の欄の {packages_name} の値"),
            "check": "大きさと SHA-256 が署名された InRelease と一致",
            "redirects_followed_within": [host],
            "note": "InRelease が Acquire-By-Hash: yes でなければ、by-hash でなく Packages.gz の名前で取る",
        }));
        return Ok(json!({
            "schema": "kagiroi.pkg.fetch_plan.v1",
            "phase": "index",
            "dry_run": true,
            "writes_under": options.out.display().to_string(),
            "connections": connections,
            "archive_key": options.archive_key.as_ref().map(|p| p.display().to_string()),
            "failed_files": "消す（.partial… に置いたものを含む）",
            "record": RECORD_FILE,
            "source": source_note(&["fetch_index", "Curl::fetch", "Gpgv::verify", "trusted_signature", "check_url"]),
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
        }));
    }

    fs::create_dir_all(&options.out).with_context(|| format!("mkdir {}", options.out.display()))?;
    let stage = fsx::TempDir::new_in(&options.out, "partial")?;
    let mut records = Vec::new();
    let result = (|| -> Result<Value> {
        // 鍵。
        let key_staged = stage.path().join("archive-key.asc");
        let key_from = match &options.archive_key {
            Some(path) => {
                fs::copy(path, &key_staged).with_context(|| format!("read {}", path.display()))?;
                path.display().to_string()
            }
            None => {
                if let Err(err) = fetcher.fetch(
                    ARCHIVE_KEY_URL,
                    &key_staged,
                    MAX_KEY_BYTES,
                    std::slice::from_ref(&key_host),
                ) {
                    records.push(record_line(
                        ARCHIVE_KEY_URL,
                        ARCHIVE_KEY_FILE,
                        None,
                        None,
                        "failed",
                        &format!("{err:#}"),
                    ));
                    return Err(err);
                }
                ARCHIVE_KEY_URL.to_string()
            }
        };
        let key = fs::read(&key_staged)?;
        let key_actual = hash_file(&key_staged)?;

        // InRelease。
        let inrelease_staged = stage.path().join("InRelease");
        if let Err(err) = fetcher.fetch(
            &inrelease_url,
            &inrelease_staged,
            MAX_INRELEASE_BYTES,
            std::slice::from_ref(&host),
        ) {
            records.push(record_line(
                &inrelease_url,
                &inrelease_rel,
                None,
                None,
                "failed",
                &format!("{err:#}"),
            ));
            return Err(err);
        }
        let inrelease_actual = hash_file(&inrelease_staged)?;
        let work = stage.path().join("work");
        fs::create_dir(&work)?;
        let signed = match check
            .verify(&key, &inrelease_staged, &work)
            .and_then(|text| {
                let text = String::from_utf8(text).context("署名された本文が UTF-8 でない")?;
                let release = Release::parse(&text)?;
                check_release(&release, &options.suite)?;
                Ok(release)
            }) {
            Ok(release) => release,
            Err(err) => {
                let reason = format!("{err:#}");
                if options.archive_key.is_none() {
                    records.push(record_line(
                        ARCHIVE_KEY_URL,
                        ARCHIVE_KEY_FILE,
                        None,
                        Some(key_actual),
                        "discarded",
                        "InRelease を確かめられなかった",
                    ));
                }
                records.push(record_line(
                    &inrelease_url,
                    &inrelease_rel,
                    None,
                    Some(inrelease_actual),
                    "failed",
                    &reason,
                ));
                return Err(err);
            }
        };
        let (packages_sha, packages_size) = signed.entry(&packages_name)?;
        let by_hash = signed.field("Acquire-By-Hash") == Some("yes");
        let packages_url = if by_hash {
            format!("{by_hash_dir}/{}", packages_sha.to_hex())
        } else {
            format!("{base}/{packages_rel}")
        };

        // Packages.gz。
        let packages_staged = stage.path().join("Packages.gz");
        let fetched = fetcher
            .fetch(
                &packages_url,
                &packages_staged,
                packages_size,
                std::slice::from_ref(&host),
            )
            .and_then(|()| {
                check_expected(
                    &packages_url,
                    &packages_staged,
                    (packages_size, packages_sha),
                )
            });
        let packages_actual = match fetched {
            Ok(actual) => actual,
            Err(err) => {
                let _ = fs::remove_file(&packages_staged);
                records.push(record_line(
                    &packages_url,
                    &packages_rel,
                    Some((packages_size, packages_sha)),
                    None,
                    "failed",
                    &format!("{err:#}"),
                ));
                return Err(err);
            }
        };

        // 3 つとも確かめたので置く。
        let mut placed = Vec::new();
        if options.archive_key.is_none() {
            let how = place(&key_staged, &options.out, ARCHIVE_KEY_FILE)?;
            records.push(record_line(
                ARCHIVE_KEY_URL,
                ARCHIVE_KEY_FILE,
                None,
                Some(key_actual),
                "ok",
                &format!(
                    "{how}; InRelease の署名の確認に使えた（主鍵 {}）",
                    check.fingerprint()
                ),
            ));
            placed.push(ARCHIVE_KEY_FILE.to_string());
        } else {
            place(&key_staged, &options.out, ARCHIVE_KEY_FILE)?;
            placed.push(ARCHIVE_KEY_FILE.to_string());
        }
        let how = place(&inrelease_staged, &options.out, &inrelease_rel)?;
        records.push(record_line(
            &inrelease_url,
            &inrelease_rel,
            None,
            Some(inrelease_actual),
            "ok",
            &format!(
                "{how}; gpgv で主鍵 {} の署名を確かめた",
                check.fingerprint()
            ),
        ));
        let how = place(&packages_staged, &options.out, &packages_rel)?;
        records.push(record_line(
            &packages_url,
            &packages_rel,
            Some((packages_size, packages_sha)),
            Some(packages_actual),
            "ok",
            &format!("{how}; 署名された InRelease の大きさと SHA-256 に一致"),
        ));
        Ok(json!({
            "schema": "kagiroi.pkg.fetch_index.v1",
            "out": options.out.display().to_string(),
            "archive_key_from": key_from,
            "archive_key_fingerprint": check.fingerprint(),
            "inrelease": {"url": inrelease_url, "out": inrelease_rel, "size": inrelease_actual.0, "sha256": inrelease_actual.1.to_text()},
            "release_date": signed.field("Date"),
            "codename": signed.field("Codename"),
            "suite": signed.field("Suite"),
            "packages": {"url": packages_url, "out": packages_rel, "size": packages_actual.0, "sha256": packages_actual.1.to_text()},
            "placed": placed,
            "record": RECORD_FILE,
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
        }))
    })();
    append_record(&options.out, &records)?;
    result
}

/// 確かめた索引。
pub struct VerifiedIndex {
    pub suite: String,
    pub component: String,
    pub arch: String,
    pub inrelease_sha256: Sha256Digest,
    pub packages_sha256: Sha256Digest,
    pub packages_size: u64,
    pub date: Option<String>,
    pub text: String,
}

/// 取りに行った索引を、手元でもう一度確かめて読む（署名、Packages.gz の大きさと SHA-256）。
pub fn read_verified_index(
    dir: &Path,
    suite: &str,
    component: &str,
    arch: &str,
    archive_key: Option<&Path>,
    check: &dyn ReleaseCheck,
) -> Result<VerifiedIndex> {
    check_words(suite, component, arch)?;
    let (inrelease_rel, packages_name, packages_rel) = index_rel(suite, component, arch);
    let key_path = archive_key
        .map(Path::to_path_buf)
        .unwrap_or_else(|| dir.join(ARCHIVE_KEY_FILE));
    let key = fs::read(&key_path).with_context(|| format!("read {}", key_path.display()))?;
    let inrelease = dir.join(&inrelease_rel);
    let work = fsx::TempDir::new_in(dir, "verify")?;
    let text = String::from_utf8(check.verify(&key, &inrelease, work.path())?)
        .context("署名された本文が UTF-8 でない")?;
    let release = Release::parse(&text)?;
    check_release(&release, suite)?;
    let (sha, size) = release.entry(&packages_name)?;
    let packages = dir.join(&packages_rel);
    let actual = hash_file(&packages)?;
    if actual != (size, sha) {
        bail!(ToolError::FetchMismatch {
            url: packages.display().to_string(),
            expected: format!("{size} バイト {}", sha.to_text()),
            actual: format!("{} バイト {}", actual.0, actual.1.to_text()),
        });
    }
    let mut text = String::new();
    flate2::read::GzDecoder::new(fs::File::open(&packages)?)
        .read_to_string(&mut text)
        .context("Packages.gz が読めない")?;
    Ok(VerifiedIndex {
        suite: suite.to_string(),
        component: component.to_string(),
        arch: arch.to_string(),
        inrelease_sha256: hash_file(&inrelease)?.1,
        packages_sha256: sha,
        packages_size: size,
        date: release.field("Date").map(str::to_string),
        text,
    })
}

// ---------------------------------------------------------------------------
// Packages と依存

/// Packages の 1 項目（使う欄だけ）。
#[derive(Debug, Clone, Default)]
pub struct IndexEntry {
    pub package: String,
    pub version: String,
    pub architecture: String,
    pub filename: String,
    pub size: u64,
    pub sha256: Option<Sha256Digest>,
    pub depends: String,
    pub pre_depends: String,
    pub provides: String,
}

/// Packages を読む。同じ名前が複数あれば、版の新しいものを使う。
pub fn parse_packages(text: &str) -> Result<BTreeMap<String, IndexEntry>> {
    let mut out: BTreeMap<String, IndexEntry> = BTreeMap::new();
    let mut flush = |entry: &mut IndexEntry| -> Result<()> {
        if entry.package.is_empty() {
            return Ok(());
        }
        let taken = std::mem::take(entry);
        match out.get(&taken.package) {
            Some(existing)
                if compare_versions(&existing.version, &taken.version) != Ordering::Less => {}
            _ => {
                out.insert(taken.package.clone(), taken);
            }
        }
        Ok(())
    };
    let mut entry = IndexEntry::default();
    for line in text.lines() {
        if line.is_empty() {
            flush(&mut entry)?;
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim().to_string();
        match key {
            "Package" => entry.package = value,
            "Version" => entry.version = value,
            "Architecture" => entry.architecture = value,
            "Filename" => entry.filename = value,
            "Size" => {
                entry.size = value.parse().map_err(|_| ToolError::IndexFormat {
                    reason: format!("Size が読めない: {value}"),
                })?
            }
            "SHA256" => {
                entry.sha256 =
                    Some(
                        Sha256Digest::parse_hex(&value).ok_or_else(|| ToolError::IndexFormat {
                            reason: format!("SHA256 が読めない: {value}"),
                        })?,
                    )
            }
            "Depends" => entry.depends = value,
            "Pre-Depends" => entry.pre_depends = value,
            "Provides" => entry.provides = value,
            _ => {}
        }
    }
    flush(&mut entry)?;
    Ok(out)
}

/// 依存の 1 つ（`name[:arch] [(op version)]`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relation {
    pub name: String,
    pub constraint: Option<(String, String)>,
}

impl Relation {
    fn text(&self) -> String {
        match &self.constraint {
            Some((op, version)) => format!("{} ({op} {version})", self.name),
            None => self.name.clone(),
        }
    }
}

/// `a (>= 1) | b, c` を、選べるものの組の並びにする。
pub fn parse_relations(field: &str) -> Vec<Vec<Relation>> {
    field
        .split(',')
        .map(str::trim)
        .filter(|group| !group.is_empty())
        .map(|group| {
            group
                .split('|')
                .map(|alt| {
                    let alt = alt.trim();
                    // ビルドの profile（`<!nocheck>`）と arch の列（`[amd64]`）は Packages には無いはずだが外す。
                    let alt = alt.split(['<', '[']).next().unwrap_or(alt).trim();
                    let (name, rest) = match alt.split_once('(') {
                        Some((name, rest)) => (name.trim(), Some(rest)),
                        None => (alt, None),
                    };
                    let name = name.split(':').next().unwrap_or(name).trim().to_string();
                    let constraint = rest.and_then(|rest| {
                        let inner = rest.trim_end().trim_end_matches(')').trim();
                        let op_len = inner
                            .bytes()
                            .take_while(|b| matches!(b, b'<' | b'>' | b'='))
                            .count();
                        let (op, version) = inner.split_at(op_len);
                        if op.is_empty() {
                            None
                        } else {
                            Some((op.to_string(), version.trim().to_string()))
                        }
                    });
                    Relation { name, constraint }
                })
                .collect()
        })
        .collect()
}

fn version_order(c: Option<u8>) -> i32 {
    match c {
        None => 0,
        Some(b'~') => -1,
        Some(c) if c.is_ascii_digit() => 0,
        Some(c) if c.is_ascii_alphabetic() => i32::from(c),
        Some(c) => i32::from(c) + 256,
    }
}

fn compare_part(a: &[u8], b: &[u8]) -> Ordering {
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        while (i < a.len() && !a[i].is_ascii_digit()) || (j < b.len() && !b[j].is_ascii_digit()) {
            let (ac, bc) = (
                version_order(a.get(i).copied()),
                version_order(b.get(j).copied()),
            );
            if ac != bc {
                return ac.cmp(&bc);
            }
            i += 1;
            j += 1;
        }
        while i < a.len() && a[i] == b'0' {
            i += 1;
        }
        while j < b.len() && b[j] == b'0' {
            j += 1;
        }
        let mut first_diff = Ordering::Equal;
        while i < a.len() && j < b.len() && a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            if first_diff == Ordering::Equal {
                first_diff = a[i].cmp(&b[j]);
            }
            i += 1;
            j += 1;
        }
        if i < a.len() && a[i].is_ascii_digit() {
            return Ordering::Greater;
        }
        if j < b.len() && b[j].is_ascii_digit() {
            return Ordering::Less;
        }
        if first_diff != Ordering::Equal {
            return first_diff;
        }
    }
    Ordering::Equal
}

/// Debian の版を比べる（dpkg と同じ決まり）。
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    fn split(version: &str) -> (u64, &str, &str) {
        let (epoch, rest) = match version.split_once(':') {
            Some((epoch, rest)) => (epoch.parse().unwrap_or(0), rest),
            None => (0, version),
        };
        match rest.rsplit_once('-') {
            Some((upstream, revision)) => (epoch, upstream, revision),
            None => (epoch, rest, ""),
        }
    }
    let (ea, ua, ra) = split(a);
    let (eb, ub, rb) = split(b);
    ea.cmp(&eb)
        .then_with(|| compare_part(ua.as_bytes(), ub.as_bytes()))
        .then_with(|| compare_part(ra.as_bytes(), rb.as_bytes()))
}

fn satisfies(version: &str, constraint: &Option<(String, String)>) -> bool {
    let Some((op, want)) = constraint else {
        return true;
    };
    let order = compare_versions(version, want);
    match op.as_str() {
        "<<" => order == Ordering::Less,
        "<=" | "<" => order != Ordering::Greater,
        "=" => order == Ordering::Equal,
        ">=" | ">" => order != Ordering::Less,
        ">>" => order == Ordering::Greater,
        _ => false,
    }
}

/// 索引から一覧を作る。頼んだ名前だけを一覧に入れ、ほかに要るものは報告に分けて出す（足さない）。
pub fn list_from_index(
    index: &VerifiedIndex,
    present: &[PathBuf],
    only: &[String],
    name: &str,
) -> Result<(DebList, Value)> {
    let entries = parse_packages(&index.text)?;
    let mut present_versions: BTreeMap<String, String> = BTreeMap::new();
    for path in present {
        let (release, arch, rows) = read_packages_txt(path)?;
        if release != index.suite || arch != index.arch {
            bail!(ToolError::IndexFormat {
                reason: format!(
                    "{} は release={release} arch={arch} で、索引（{} {}）と違う",
                    path.display(),
                    index.suite,
                    index.arch
                ),
            });
        }
        for row in rows {
            present_versions.insert(row.package, row.version);
        }
    }
    let mut missing_names = Vec::new();
    let mut selected: BTreeMap<String, &IndexEntry> = BTreeMap::new();
    for wanted in only {
        match entries.get(wanted) {
            Some(entry) if entry.architecture == index.arch || entry.architecture == "all" => {
                selected.insert(wanted.clone(), entry);
            }
            _ => missing_names.push(wanted.clone()),
        }
    }
    if !missing_names.is_empty() {
        missing_names.sort();
        bail!(ToolError::DebNotInIndex {
            names: missing_names,
        });
    }

    // 名前 → 版（入っているもの、一覧に入れるもの）。Provides は索引の項目から。
    let installed = |pkg: &str| -> Option<(String, &'static str)> {
        if let Some(entry) = selected.get(pkg) {
            return Some((entry.version.clone(), "list"));
        }
        present_versions
            .get(pkg)
            .map(|version| (version.clone(), "present"))
    };
    let mut provided: BTreeMap<String, Vec<(String, Option<String>)>> = BTreeMap::new();
    for pkg in selected.keys().chain(present_versions.keys()) {
        if let Some(entry) = entries.get(pkg) {
            for group in parse_relations(&entry.provides) {
                for rel in group {
                    provided
                        .entry(rel.name.clone())
                        .or_default()
                        .push((pkg.clone(), rel.constraint.map(|(_, v)| v)));
                }
            }
        }
    }

    let mut satisfied = Vec::new();
    let mut missing = Vec::new();
    for (pkg, entry) in &selected {
        for (field, value) in [
            ("Pre-Depends", &entry.pre_depends),
            ("Depends", &entry.depends),
        ] {
            for group in parse_relations(value) {
                let mut by = None;
                for rel in &group {
                    if let Some((version, place)) = installed(&rel.name)
                        && satisfies(&version, &rel.constraint)
                    {
                        by = Some(format!("{place}:{} {version}", rel.name));
                        break;
                    }
                    if let Some(providers) = provided.get(&rel.name)
                        && let Some((provider, version)) =
                            providers
                                .iter()
                                .find(|(_, version)| match (&rel.constraint, version) {
                                    (None, _) => true,
                                    (Some(_), Some(version)) => satisfies(version, &rel.constraint),
                                    (Some(_), None) => false,
                                })
                    {
                        by = Some(format!(
                            "provides:{provider}（{}{}）",
                            rel.name,
                            version
                                .as_ref()
                                .map(|v| format!(" = {v}"))
                                .unwrap_or_default()
                        ));
                        break;
                    }
                }
                let requirement = group
                    .iter()
                    .map(Relation::text)
                    .collect::<Vec<_>>()
                    .join(" | ");
                match by {
                    Some(by) => satisfied.push(json!({"package": pkg, "field": field, "requirement": requirement, "by": by})),
                    None => missing.push(json!({
                        "needed_by": pkg,
                        "field": field,
                        "requirement": requirement,
                        "candidates": group.iter().filter_map(|rel| entries.get(&rel.name)).map(|c| json!({
                            "package": c.package,
                            "version": c.version,
                            "size": c.size,
                            "filename": c.filename,
                            "present_version": present_versions.get(&c.package),
                        })).collect::<Vec<_>>(),
                    })),
                }
            }
        }
    }

    let mut debs = Vec::new();
    let mut replaces_present = Vec::new();
    for (pkg, entry) in &selected {
        let sha256 = entry.sha256.ok_or_else(|| ToolError::IndexFormat {
            reason: format!("{pkg} に SHA256 が無い"),
        })?;
        if let Some(version) = present_versions.get(pkg) {
            replaces_present.push(
                json!({"package": pkg, "present_version": version, "list_version": entry.version}),
            );
        }
        debs.push(DebEntry {
            package: pkg.clone(),
            version: entry.version.clone(),
            filename: entry.filename.clone(),
            sha256,
            size: entry.size,
        });
    }
    let list = DebList::new(
        name.to_string(),
        "debian".into(),
        index.suite.clone(),
        index.arch.clone(),
        "debian-inrelease".into(),
        Some(index.packages_sha256),
        debs,
    )?;
    let report = json!({
        "schema": RESOLVE_SCHEMA,
        "list": name,
        "index": {
            "suite": index.suite,
            "component": index.component,
            "arch": index.arch,
            "date": index.date,
            "inrelease_sha256": index.inrelease_sha256.to_text(),
            "packages_sha256": index.packages_sha256.to_text(),
            "packages_size": index.packages_size,
        },
        "present_from": present.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "debs": resolution_entries(&list),
        "total_bytes": total_bytes(list.debs.iter())?,
        "dependencies_satisfied": satisfied,
        "missing_dependencies": missing,
        "replaces_present": replaces_present,
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
    });
    Ok((list, report))
}

fn total_bytes<'a>(mut debs: impl Iterator<Item = &'a DebEntry>) -> Result<u64> {
    debs.try_fold(0u64, |total, deb| total.checked_add(deb.size))
        .ok_or_else(|| {
            ToolError::IndexFormat {
                reason: "パッケージの合計バイト数が大きすぎる".into(),
            }
            .into()
        })
}

// ---------------------------------------------------------------------------
// .deb

/// `.deb` を取りに行くときの入力。
pub struct DebFetchOptions {
    pub mirror: String,
    /// 出力のフォルダー（`.deb` は `debs/` の下）。
    pub out: PathBuf,
    pub dry_run: bool,
}

/// 一覧の `.deb` を取りに行き、大きさ・SHA-256・control を確かめて `debs/` に置く。
/// 確かめられなかったファイルは消し、全部を記録してから誤りを返す。
pub fn fetch_debs(
    list: &DebList,
    resolve: Option<&Value>,
    options: &DebFetchOptions,
    fetcher: &dyn Fetcher,
) -> Result<Value> {
    let (base, host) = mirror_base(&options.mirror)?;
    let mut plan = Vec::new();
    for deb in &list.debs {
        let url = format!("{base}/{}", deb.filename);
        check_url(&url, std::slice::from_ref(&host))?;
        let rel = format!("{DEBS_DIR}/{}", deb.basename());
        let dest = options.out.join(&rel);
        let present = if dest.is_file() {
            let actual = hash_file(&dest)?;
            if actual != (deb.size, deb.sha256) {
                bail!(ToolError::OutputExists {
                    path: format!("{}（中身が一覧と違う。消さずに止める）", dest.display()),
                });
            }
            true
        } else {
            false
        };
        plan.push((deb, url, rel, present));
    }
    let not_fetched = match resolve {
        Some(report) => missing_dependencies(list, report)?.clone(),
        None => Value::Array(Vec::new()),
    };
    if options.dry_run {
        return Ok(json!({
            "schema": "kagiroi.pkg.fetch_plan.v1",
            "phase": "debs",
            "dry_run": true,
            "list": list.name,
            "list_id": list.id().to_text(),
            "writes_under": options.out.display().to_string(),
            "connections": plan.iter().filter(|(_, _, _, present)| !present).map(|(deb, url, rel, _)| json!({
                "purpose": "deb",
                "package": deb.package,
                "version": deb.version,
                "url": url,
                "out": rel,
                "expected_size": deb.size,
                "expected_sha256": deb.sha256.to_text(),
                "check": "大きさ・SHA-256 が一覧と一致、control の Package と Version が一覧と一致",
                "redirects_followed_within": [host],
            })).collect::<Vec<_>>(),
            "already_present": plan.iter().filter(|(_, _, _, present)| *present).map(|(deb, _, rel, _)| json!({"package": deb.package, "out": rel})).collect::<Vec<_>>(),
            "total_bytes": total_bytes(plan.iter().filter(|(_, _, _, present)| !present).map(|(deb, ..)| *deb))?,
            "dependency_report_available": resolve.is_some(),
            "not_fetched_missing_dependencies": not_fetched,
            "failed_files": "消す（.partial… に置いたものを含む）",
            "record": RECORD_FILE,
            "source": source_note(&["fetch_debs", "Curl::fetch", "check_url", "check_expected"]),
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
        }));
    }

    fs::create_dir_all(options.out.join(DEBS_DIR))?;
    let stage = fsx::TempDir::new_in(&options.out, "partial")?;
    let mut records = Vec::new();
    let mut results = Vec::new();
    let mut failures = Vec::new();
    for (deb, url, rel, present) in &plan {
        if *present {
            results.push(json!({"package": deb.package, "out": rel, "result": "present"}));
            continue;
        }
        let staged = stage.path().join(deb.basename());
        let outcome = fetcher
            .fetch(url, &staged, deb.size, std::slice::from_ref(&host))
            .and_then(|()| check_expected(url, &staged, (deb.size, deb.sha256)))
            .and_then(|actual| {
                let control = read_control(&staged)?;
                if control.package != deb.package || control.version != deb.version {
                    bail!(ToolError::DebControlMismatch {
                        path: url.clone(),
                        field: if control.package != deb.package {
                            "Package"
                        } else {
                            "Version"
                        },
                    });
                }
                Ok((actual, control))
            })
            .and_then(|(actual, control)| {
                Ok((place(&staged, &options.out, rel)?, actual, control))
            });
        match outcome {
            Ok((how, actual, control)) => {
                records.push(record_line(
                    url,
                    rel,
                    Some((deb.size, deb.sha256)),
                    Some(actual),
                    "ok",
                    &format!("{how}; 大きさ・SHA-256・control が一覧と一致"),
                ));
                results.push(json!({
                    "package": deb.package,
                    "version": deb.version,
                    "out": rel,
                    "size": actual.0,
                    "sha256": actual.1.to_text(),
                    "result": how,
                    "maintainer_scripts_not_run": control.scripts,
                }));
            }
            Err(err) => {
                let _ = fs::remove_file(&staged);
                let reason = format!("{err:#}");
                records.push(record_line(
                    url,
                    rel,
                    Some((deb.size, deb.sha256)),
                    None,
                    "failed",
                    &reason,
                ));
                failures.push(format!("{} ({reason})", deb.package));
            }
        }
    }
    drop(stage);
    append_record(&options.out, &records)?;
    if !failures.is_empty() {
        bail!(ToolError::FetchFailed {
            url: format!("一覧 {} の .deb", list.name),
            reason: format!("確かめられず消したもの: {}", failures.join("; ")),
        });
    }
    Ok(json!({
        "schema": "kagiroi.pkg.fetch_debs.v1",
        "list": list.name,
        "list_id": list.id().to_text(),
        "out": options.out.display().to_string(),
        "debs": results,
        "dependency_report_available": resolve.is_some(),
        "not_fetched_missing_dependencies": not_fetched,
        "record": RECORD_FILE,
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
    }))
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn fetched_files_are_idempotent_only_for_an_identical_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("partial");
        let target = dir.path().join("pool/pkg.deb");
        let publish = || place(&staged, dir.path(), "pool/pkg.deb");

        for expected in ["fetched", "present"] {
            fs::write(&staged, b"package").unwrap();
            assert_eq!(publish().unwrap(), expected);
            assert!(!staged.exists());
        }
        fs::write(&staged, b"other").unwrap();
        assert!(matches!(
            publish().unwrap_err().downcast_ref::<ToolError>(),
            Some(ToolError::OutputExists { .. })
        ));
        assert_eq!(fs::read(&staged).unwrap(), b"other");
        assert_eq!(fs::read(&target).unwrap(), b"package");

        fs::remove_file(&target).unwrap();
        let original = dir.path().join("original");
        fs::write(&original, b"other").unwrap();
        std::os::unix::fs::symlink(&original, &target).unwrap();
        assert!(matches!(
            publish().unwrap_err().downcast_ref::<ToolError>(),
            Some(ToolError::OutputExists { .. })
        ));
        assert_eq!(fs::read_link(&target).unwrap(), original);
        assert_eq!(fs::read(&staged).unwrap(), b"other");
    }

    #[test]
    fn urls_must_be_https_on_the_planned_host() {
        let allowed = vec!["deb.debian.org".to_string()];
        assert!(
            check_url(
                "https://deb.debian.org/debian/dists/bookworm/InRelease",
                &allowed
            )
            .is_ok()
        );
        for bad in [
            "http://deb.debian.org/debian/x",
            "https://evil.example/debian/x",
            "https://deb.debian.org.evil.example/x",
            "https://user@deb.debian.org/x",
            "https://deb.debian.org/debian/../x",
            "https://deb.debian.org/x?y=1",
            "file:///etc/passwd",
            "https://deb.debian.org",
        ] {
            assert!(check_url(bad, &allowed).is_err(), "{bad}");
        }
        assert_eq!(
            url_host("https://Deb.Debian.org:443/a").as_deref(),
            Some("deb.debian.org")
        );
    }

    #[test]
    fn gpgv_status_needs_a_complete_signature_from_the_pinned_key() {
        let fpr = ARCHIVE_KEY_FINGERPRINT;
        let good = format!(
            "[GNUPG:] NEWSIG\n[GNUPG:] ERRSIG 6ED0E7B82643E131 1 8 01 1700000000 9 -\n[GNUPG:] NO_PUBKEY 6ED0E7B82643E131\n[GNUPG:] NEWSIG\n[GNUPG:] GOODSIG 0E98404D386FA1D9 Debian Archive Automatic Signing Key (12/bookworm)\n[GNUPG:] VALIDSIG 4CB50190207B4758A3F73A796ED0E7B82643E131 2023-06-10 1686390000 0 4 0 1 8 01 {fpr}\n"
        );
        // GOODSIG の鍵 ID が VALIDSIG の指紋の末尾と合わない例と、合う例。
        assert!(!trusted_signature(&good, fpr));
        let good = good.replace("0E98404D386FA1D9", "6ED0E7B82643E131");
        assert!(trusted_signature(&good, fpr));
        // 主鍵が違う。
        assert!(!trusted_signature(
            &good.replace(fpr, "0000000000000000000000000000000000000000"),
            fpr
        ));
        // VALIDSIG だけ（GOODSIG が無い）。
        let only_valid: String = good
            .lines()
            .filter(|l| !l.contains("GOODSIG"))
            .map(|l| format!("{l}\n"))
            .collect();
        assert!(!trusted_signature(&only_valid, fpr));
        // BADSIG。
        assert!(!trusted_signature(
            "[GNUPG:] NEWSIG\n[GNUPG:] BADSIG 6ED0E7B82643E131 x\n",
            fpr
        ));
    }

    #[test]
    fn versions_compare_like_dpkg() {
        let cases = [
            ("1.0", "1.0", Ordering::Equal),
            ("1.0~rc1", "1.0", Ordering::Less),
            ("1:0.1", "2.0", Ordering::Greater),
            ("1.2.3", "1.10", Ordering::Less),
            ("2.36-9+deb12u10", "2.34", Ordering::Greater),
            ("9.1-1", "9.1-1+b1", Ordering::Less),
            ("1.0a", "1.0", Ordering::Greater),
            ("1.0-1", "1.0-1~bpo", Ordering::Greater),
            ("10.2.1-6", "10.2.1-6", Ordering::Equal),
            ("0.001", "0.1", Ordering::Equal),
        ];
        for (a, b, want) in cases {
            assert_eq!(compare_versions(a, b), want, "{a} vs {b}");
            assert_eq!(compare_versions(b, a), want.reverse(), "{b} vs {a}");
        }
    }

    #[test]
    fn release_dates_and_armor_are_read() {
        assert_eq!(parse_release_date("Thu, 01 Jan 1970 00:00:00 UTC"), Some(0));
        assert_eq!(
            parse_release_date("Sat, 09 Aug 2025 09:48:47 UTC"),
            Some(1_754_732_927)
        );
        assert_eq!(parse_release_date("Sat, 09 Aug 2025 09:48:47 +0900"), None);
        let armored = "-----BEGIN PGP PUBLIC KEY BLOCK-----\nComment: x\n\nAQID\nBA==\n=abcd\n-----END PGP PUBLIC KEY BLOCK-----\n";
        assert_eq!(dearmor(armored.as_bytes()).unwrap(), vec![1, 2, 3, 4]);
        assert_eq!(dearmor(&[0x99, 1, 2]).unwrap(), vec![0x99, 1, 2]);
    }
}
