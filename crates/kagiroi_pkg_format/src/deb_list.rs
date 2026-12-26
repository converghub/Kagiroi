//! Debian のパッケージの固定した一覧 `kagiroi-deb-list-v1`。
//!
//! パッケージの名前、版、配布元の中のパス、`.deb` の SHA-256 と大きさを並べたもの。依存の解決と
//! Debian の署名（Release と Packages）の確認は、ホストで一覧を作るときに行う。一覧そのものは
//! Kagiroi の鍵で署名し（[`crate::signature::SignedKind::DebList`]）、入れる側は一覧の署名と
//! `.deb` の SHA-256 だけを確かめる。
//!
//! ```toml
//! format = "kagiroi-deb-list-v1"
//! name = "chromium-bookworm-arm64"
//! distribution = "debian"
//! suite = "bookworm"
//! arch = "arm64"
//! origin = "rootfs-packages-txt"
//! index_sha256 = "sha256:…"        # 省略可。確かめた Packages の索引
//!
//! [[deb]]
//! package = "chromium-common"
//! version = "156.0.8078.114-1~deb12u1"
//! filename = "pool/main/c/chromium/chromium-common_156.0.8078.114-1~deb12u1_arm64.deb"
//! sha256 = "sha256:…"
//! size = 12345
//! ```
//!
//! 一覧の ID は正規の書き方の SHA-256。`[[deb]]` は名前の順で、名前の重複は断る。
use crate::digest::Sha256Digest;
use crate::error::Error;
use crate::manifest::deb_name_ok;
use crate::names;
use crate::toml_subset::{self, TableReader, Writer};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// `format` に書く版の名前。
pub const DEB_LIST_FORMAT_V1: &str = "kagiroi-deb-list-v1";

/// 一覧の 1 項目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebEntry {
    pub package: String,
    pub version: String,
    /// 配布元の中のパス（`pool/main/…/<名前>_<版>_<arch>.deb`）。
    pub filename: String,
    pub sha256: Sha256Digest,
    pub size: u64,
}

impl DebEntry {
    /// `filename` の最後の区切り（`.deb` のファイル名）。
    pub fn basename(&self) -> &str {
        self.filename
            .rsplit_once('/')
            .map(|(_, name)| name)
            .unwrap_or(&self.filename)
    }
}

/// 一覧。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebList {
    pub name: String,
    pub distribution: String,
    pub suite: String,
    pub arch: String,
    /// 一覧の作り方の短い記録（`rootfs-packages-txt`、`packages-index` など）。
    pub origin: String,
    /// 確かめた Packages の索引の SHA-256（あれば）。
    pub index_sha256: Option<Sha256Digest>,
    /// 名前の順。
    pub debs: Vec<DebEntry>,
}

fn word_ok(text: &str) -> bool {
    let bytes = text.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.')
        })
}

impl DebList {
    /// 項目を名前の順に並べて検証する。
    pub fn new(
        name: String,
        distribution: String,
        suite: String,
        arch: String,
        origin: String,
        index_sha256: Option<Sha256Digest>,
        mut debs: Vec<DebEntry>,
    ) -> Result<Self, Error> {
        debs.sort_by(|a, b| a.package.cmp(&b.package));
        let list = Self {
            name,
            distribution,
            suite,
            arch,
            origin,
            index_sha256,
            debs,
        };
        list.validate()?;
        Ok(list)
    }

    pub fn validate(&self) -> Result<(), Error> {
        let invalid = |table: &str, key: &str, reason| Error::InvalidValue {
            table: table.to_string(),
            key: key.to_string(),
            reason,
        };
        if !names::package_name_ok(&self.name) {
            return Err(invalid("", "name", "パッケージの名前と同じ決まり"));
        }
        for (key, value) in [
            ("distribution", &self.distribution),
            ("suite", &self.suite),
            ("arch", &self.arch),
            ("origin", &self.origin),
        ] {
            if !word_ok(value) {
                return Err(invalid("", key, "小文字で始まる短い語"));
            }
        }
        if self.debs.is_empty() {
            return Err(invalid("deb", "package", "1 つ以上要る"));
        }
        for (index, deb) in self.debs.iter().enumerate() {
            if deb.size > toml_subset::MAX_INTEGER {
                return Err(invalid("deb", "size", "TOML の整数の上限を超えている"));
            }
            if !deb_name_ok(&deb.package) {
                return Err(invalid("deb", "package", "Debian のパッケージの名前"));
            }
            if !names::version_ok(&deb.version) {
                return Err(invalid("deb", "version", "Debian の版"));
            }
            if names::tree_path_problem(&deb.filename).is_some() || !deb.filename.ends_with(".deb")
            {
                return Err(invalid(
                    "deb",
                    "filename",
                    "配布元の中の相対パスで .deb で終わる",
                ));
            }
            if index > 0 && self.debs[index - 1].package >= deb.package {
                return Err(if self.debs[index - 1].package == deb.package {
                    Error::Duplicate {
                        what: "一覧の中のパッケージの名前",
                        value: deb.package.clone(),
                    }
                } else {
                    Error::NonCanonical {
                        what: "一覧の並び"
                    }
                });
            }
        }
        Ok(())
    }

    pub fn get(&self, package: &str) -> Option<&DebEntry> {
        self.debs
            .binary_search_by(|d| d.package.as_str().cmp(package))
            .ok()
            .map(|index| &self.debs[index])
    }

    /// 正規の書き方。
    pub fn to_canonical(&self) -> String {
        let mut w = Writer::new();
        w.str("format", DEB_LIST_FORMAT_V1);
        w.str("name", &self.name);
        w.str("distribution", &self.distribution);
        w.str("suite", &self.suite);
        w.str("arch", &self.arch);
        w.str("origin", &self.origin);
        if let Some(index) = self.index_sha256 {
            w.str("index_sha256", &index.to_text());
        }
        for deb in &self.debs {
            w.array_table("deb");
            w.str("package", &deb.package);
            w.str("version", &deb.version);
            w.str("filename", &deb.filename);
            w.str("sha256", &deb.sha256.to_text());
            w.u64("size", deb.size);
        }
        w.finish()
    }

    /// 一覧の ID（正規の書き方の SHA-256）。
    pub fn id(&self) -> Sha256Digest {
        Sha256Digest::of(self.to_canonical().as_bytes())
    }

    /// 正規の書き方の一覧を読む。
    pub fn parse_canonical(bytes: &[u8]) -> Result<Self, Error> {
        let text = core::str::from_utf8(bytes).map_err(|_| Error::TomlSyntax {
            line: 0,
            reason: "UTF-8 でない",
        })?;
        let doc = toml_subset::parse(text)?;
        doc.expect_tables(&[], &["deb"])?;
        let mut root = TableReader::new("", &doc.root);
        let format = root.str("format")?;
        if format != DEB_LIST_FORMAT_V1 {
            return Err(Error::UnsupportedFormat {
                expected: DEB_LIST_FORMAT_V1,
                found: format.to_string(),
            });
        }
        let name = root.str("name")?.to_string();
        let distribution = root.str("distribution")?.to_string();
        let suite = root.str("suite")?.to_string();
        let arch = root.str("arch")?.to_string();
        let origin = root.str("origin")?.to_string();
        let index_sha256 = match root.opt_str("index_sha256")? {
            Some(text) => Some(Sha256Digest::parse_text(text).ok_or_else(|| {
                root.invalid("index_sha256", "`sha256:` と小文字の 16 進 64 文字")
            })?),
            None => None,
        };
        root.finish()?;
        let mut debs = Vec::new();
        for table in doc.array_table("deb") {
            let mut reader = TableReader::new("deb", table);
            let package = reader.str("package")?.to_string();
            let version = reader.str("version")?.to_string();
            let filename = reader.str("filename")?.to_string();
            let sha_text = reader.str("sha256")?;
            let sha256 = Sha256Digest::parse_text(sha_text)
                .ok_or_else(|| reader.invalid("sha256", "`sha256:` と小文字の 16 進 64 文字"))?;
            let size = reader.u64("size")?;
            reader.finish()?;
            debs.push(DebEntry {
                package,
                version,
                filename,
                sha256,
                size,
            });
        }
        let list = Self {
            name,
            distribution,
            suite,
            arch,
            origin,
            index_sha256,
            debs,
        };
        list.validate()?;
        if list.to_canonical().as_bytes() != bytes {
            return Err(Error::NonCanonical {
                what: "Debian のパッケージの一覧",
            });
        }
        Ok(list)
    }
}
