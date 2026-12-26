//! 世代 `kagiroi-generation-v1` と、今の世代を指す記録 `kagiroi-generation-pointer-v1`。
//!
//! 世代は、入っているパッケージの ID の一覧に番号を付けたもの。世代の種類（profile）は
//! `system`（libos・server・kernel と最初から入る一式）と `user`（利用者が入れるアプリとデータ）の
//! 2 つで、番号と「今」はそれぞれ別に持つ。`user` には libos・server・kernel を入れない。
//!
//! もう 1 つの種類 `shelf` は棚: 選べば入れられるパッケージの一覧で、ここからは何も動かない。
//! 「今」は持たず、いちばん新しい番号のものが棚になる。
//!
//! 世代は前の世代を番号と ID（正規の書き方の SHA-256）で指す。番号は前より大きい。戻すときは
//! 新しい世代を作らず、今を指す記録を前の世代に書き換えるだけにする。
use crate::digest::Sha256Digest;
use crate::error::Error;
use crate::manifest::{Manifest, PackageKind, Runtime};
use crate::names;
use crate::toml_subset::{self, TableReader, Writer};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// `format` に書く版の名前。
pub const GENERATION_FORMAT_V1: &str = "kagiroi-generation-v1";
/// 今の世代を指す記録の版の名前。
pub const POINTER_FORMAT_V1: &str = "kagiroi-generation-pointer-v1";
/// 1 つの世代に入れられるパッケージの数の上限。
pub const MAX_GENERATION_PACKAGES: usize = 4096;

/// 世代の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Profile {
    System,
    User,
    /// 棚。
    Shelf,
}

impl Profile {
    /// 「今」を持ち、動くものが入る種類。
    pub const ALL: [Profile; 2] = [Profile::System, Profile::User];
    /// 置き場と像が記録を持つ種類。
    pub const STORED: [Profile; 3] = [Profile::System, Profile::User, Profile::Shelf];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Shelf => "shelf",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "system" => Some(Self::System),
            "user" => Some(Self::User),
            "shelf" => Some(Self::Shelf),
            _ => None,
        }
    }

    /// この世代に入れられる kind か。
    pub fn admits(self, kind: PackageKind) -> bool {
        match self {
            Self::System => true,
            Self::User => kind.is_app() || kind == PackageKind::Data,
            Self::Shelf => !matches!(kind, PackageKind::Kernel | PackageKind::Libos),
        }
    }

    /// 棚から選んだ `kind` のパッケージが入る種類。
    pub fn home_of(kind: PackageKind) -> Self {
        match Self::User.admits(kind) {
            true => Self::User,
            false => Self::System,
        }
    }
}

/// 世代の中の 1 つのパッケージ。名前・版・kind は説明書きの写しで、一覧を説明書きを読まずに
/// 出すためにある。置き場の検証で説明書きと照らし合わせる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationPackage {
    pub name: String,
    pub version: String,
    pub kind: PackageKind,
    pub id: Sha256Digest,
}

/// 前の世代への参照。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviousGeneration {
    pub number: u64,
    pub id: Sha256Digest,
}

/// 世代。パッケージは名前の順に並ぶ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Generation {
    pub profile: Profile,
    pub number: u64,
    pub previous: Option<PreviousGeneration>,
    pub packages: Vec<GenerationPackage>,
}

impl Generation {
    /// 世代を作る。パッケージを名前の順に並べて検証する。
    pub fn new(
        profile: Profile,
        number: u64,
        previous: Option<PreviousGeneration>,
        mut packages: Vec<GenerationPackage>,
    ) -> Result<Self, Error> {
        packages.sort_by(|a, b| a.name.cmp(&b.name));
        let generation = Self {
            profile,
            number,
            previous,
            packages,
        };
        generation.validate()?;
        Ok(generation)
    }

    /// 説明書きを見なくてよい決まり。
    pub fn validate(&self) -> Result<(), Error> {
        if self.number == 0 || self.number > toml_subset::MAX_INTEGER {
            return Err(Error::InvalidValue {
                table: String::new(),
                key: "number".to_string(),
                reason: "1 以上で TOML の整数の範囲内",
            });
        }
        self.check_previous_number()?;
        if self.packages.len() > MAX_GENERATION_PACKAGES {
            return Err(Error::InvalidValue {
                table: "package".to_string(),
                key: "id".to_string(),
                reason: "パッケージが多すぎる",
            });
        }
        for (index, package) in self.packages.iter().enumerate() {
            if !names::package_name_ok(&package.name) || !names::version_ok(&package.version) {
                return Err(Error::InvalidValue {
                    table: "package".to_string(),
                    key: "name".to_string(),
                    reason: "説明書きと同じ名前と版の決まり",
                });
            }
            if index > 0 && self.packages[index - 1].name >= package.name {
                return Err(if self.packages[index - 1].name == package.name {
                    Error::Duplicate {
                        what: "世代の中のパッケージの名前",
                        value: package.name.clone(),
                    }
                } else {
                    Error::NonCanonical {
                        what: "世代のパッケージの並び",
                    }
                });
            }
            if self.packages[..index].iter().any(|p| p.id == package.id) {
                return Err(Error::Duplicate {
                    what: "世代の中のパッケージの ID",
                    value: package.id.to_text(),
                });
            }
            if !self.profile.admits(package.kind) {
                return Err(Error::GenerationProfileKind {
                    profile: self.profile.as_str(),
                    package: package.name.clone(),
                    kind: package.kind.as_str(),
                });
            }
        }
        Ok(())
    }

    fn check_previous_number(&self) -> Result<(), Error> {
        if let Some(previous) = self.previous
            && previous.number >= self.number
        {
            return Err(Error::GenerationOrder {
                number: self.number,
                previous: previous.number,
            });
        }
        Ok(())
    }

    /// 記録された前の世代を、同じ profile の番号と ID で照合する。
    /// 戻してから新しく進めると、直前の番号とは限らない。
    pub fn check_previous(
        &self,
        lookup: impl FnOnce(Profile, u64) -> Option<Sha256Digest>,
    ) -> Result<(), Error> {
        let Some(link) = self.previous else {
            return Ok(());
        };
        self.check_previous_number()?;
        let id = lookup(self.profile, link.number).ok_or_else(|| Error::GenerationChain {
            reason: "前の世代が無い",
            detail: format!("世代 {} が {} を指す", self.number, link.number),
        })?;
        if link.id != id {
            return Err(Error::GenerationChain {
                reason: "前の世代の ID が記録と違う",
                detail: format!("世代 {} が {} を指す", self.number, link.number),
            });
        }
        Ok(())
    }

    /// 説明書きと照らし合わせる。`lookup` は ID から説明書きを引く。
    ///
    /// 確かめるもの: どの ID も説明書きがあり、名前・版・kind が同じ。コマンドとアプリの名前が
    /// パッケージをまたいで重ならない。kernel は 1 つまで。同じランタイムを差し出す libos は
    /// 1 つまで（パッケージごとに libOS の版を選ぶのは P6）。
    pub fn check_manifests<'a>(
        &self,
        lookup: impl Fn(&Sha256Digest) -> Option<&'a Manifest>,
    ) -> Result<(), Error> {
        let mut commands: Vec<(&str, &str)> = Vec::new();
        let mut apps: Vec<(&str, &str)> = Vec::new();
        let mut kernels = 0usize;
        let mut provided: Vec<Runtime> = Vec::new();
        for package in &self.packages {
            let manifest =
                lookup(&package.id).ok_or(Error::GenerationUnknownPackage { id: package.id })?;
            for (field, same) in [
                ("name", manifest.name == package.name),
                ("version", manifest.version == package.version),
                ("kind", manifest.kind == package.kind),
            ] {
                if !same {
                    return Err(Error::GenerationPackageMismatch {
                        package: package.name.clone(),
                        field,
                    });
                }
            }
            for entry in &manifest.entries {
                if let Some(command) = &entry.command {
                    if let Some((_, owner)) = commands.iter().find(|(c, _)| *c == command) {
                        return Err(Error::Duplicate {
                            what: "世代の中のコマンド",
                            value: format!("{command}（{owner} と {}）", package.name),
                        });
                    }
                    commands.push((command, &package.name));
                }
                if let Some(app) = &entry.app {
                    if let Some((_, owner)) = apps.iter().find(|(a, _)| *a == app) {
                        return Err(Error::Duplicate {
                            what: "世代の中のアプリの名前",
                            value: format!("{app}（{owner} と {}）", package.name),
                        });
                    }
                    apps.push((app, &package.name));
                }
            }
            if manifest.kind == PackageKind::Kernel {
                kernels += 1;
                if kernels > 1 {
                    return Err(Error::Duplicate {
                        what: "世代の中の kernel",
                        value: package.name.clone(),
                    });
                }
            }
            if let Some(runtime) = manifest.provides {
                if provided.contains(&runtime) {
                    return Err(Error::Duplicate {
                        what: "同じランタイムを差し出す libos",
                        value: runtime.as_str().to_string(),
                    });
                }
                provided.push(runtime);
            }
        }
        Ok(())
    }

    /// 正規の書き方。
    pub fn to_canonical(&self) -> String {
        let mut w = Writer::new();
        w.str("format", GENERATION_FORMAT_V1);
        w.str("profile", self.profile.as_str());
        w.u64("number", self.number);
        if let Some(previous) = self.previous {
            w.u64("previous", previous.number);
            w.str("previous_id", &previous.id.to_text());
        }
        for package in &self.packages {
            w.array_table("package");
            w.str("name", &package.name);
            w.str("version", &package.version);
            w.str("kind", package.kind.as_str());
            w.str("id", &package.id.to_text());
        }
        w.finish()
    }

    /// 世代の ID（正規の書き方の SHA-256）。
    pub fn id(&self) -> Sha256Digest {
        Sha256Digest::of(self.to_canonical().as_bytes())
    }

    /// 置き場の世代の記録を読む。正規の書き方と同じバイト列であることを確かめる。
    pub fn parse_canonical(bytes: &[u8]) -> Result<Self, Error> {
        let text = utf8(bytes)?;
        let doc = toml_subset::parse(text)?;
        doc.expect_tables(&[], &["package"])?;
        let mut root = TableReader::new("", &doc.root);
        expect_format(&mut root, GENERATION_FORMAT_V1)?;
        let profile = parse_profile(&mut root)?;
        let number = root.u64("number")?;
        let previous = match (root.opt_u64("previous")?, root.opt_str("previous_id")?) {
            (Some(number), Some(id)) => Some(PreviousGeneration {
                number,
                id: parse_digest(&root, "previous_id", id)?,
            }),
            (None, None) => None,
            (Some(_), None) => return Err(root.missing("previous_id")),
            (None, Some(_)) => return Err(root.missing("previous")),
        };
        root.finish()?;
        let mut packages = Vec::new();
        for table in doc.array_table("package") {
            let mut reader = TableReader::new("package", table);
            let name = reader.str("name")?.to_string();
            let version = reader.str("version")?.to_string();
            let kind_text = reader.str("kind")?;
            let kind = PackageKind::parse(kind_text)
                .ok_or_else(|| reader.invalid("kind", "知らない値"))?;
            let id_text = reader.str("id")?;
            let id = parse_digest(&reader, "id", id_text)?;
            reader.finish()?;
            packages.push(GenerationPackage {
                name,
                version,
                kind,
                id,
            });
        }
        let generation = Self {
            profile,
            number,
            previous,
            packages,
        };
        generation.validate()?;
        if generation.to_canonical().as_bytes() != bytes {
            return Err(Error::NonCanonical {
                what: "世代の記録"
            });
        }
        Ok(generation)
    }
}

/// 新しい世代が前の世代に正しくつながるかを確かめる。
pub fn check_successor(
    previous: &Generation,
    previous_id: &Sha256Digest,
    next: &Generation,
) -> Result<(), Error> {
    if previous.profile != next.profile {
        return Err(Error::GenerationChain {
            reason: "前の世代と種類が違う",
            detail: format!("{} と {}", previous.profile.as_str(), next.profile.as_str()),
        });
    }
    let Some(link) = next.previous else {
        return Err(Error::GenerationChain {
            reason: "前の世代への参照が無い",
            detail: format!("世代 {}", next.number),
        });
    };
    if link.number != previous.number {
        return Err(Error::GenerationChain {
            reason: "前の世代への参照が合わない",
            detail: format!(
                "世代 {} は {} を指すが、実際は {}",
                next.number, link.number, previous.number
            ),
        });
    }
    next.check_previous(|_, _| Some(*previous_id))
}

/// 今の世代を指す記録。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GenerationPointer {
    pub profile: Profile,
    pub number: u64,
    pub id: Sha256Digest,
}

impl GenerationPointer {
    pub fn to_canonical(&self) -> String {
        let mut w = Writer::new();
        w.str("format", POINTER_FORMAT_V1);
        w.str("profile", self.profile.as_str());
        w.u64("number", self.number);
        w.str("id", &self.id.to_text());
        w.finish()
    }

    pub fn parse_canonical(bytes: &[u8]) -> Result<Self, Error> {
        let doc = toml_subset::parse(utf8(bytes)?)?;
        doc.expect_tables(&[], &[])?;
        let mut root = TableReader::new("", &doc.root);
        expect_format(&mut root, POINTER_FORMAT_V1)?;
        let profile = parse_profile(&mut root)?;
        let number = root.u64("number")?;
        let id_text = root.str("id")?;
        let id = parse_digest(&root, "id", id_text)?;
        root.finish()?;
        let pointer = Self {
            profile,
            number,
            id,
        };
        if pointer.to_canonical().as_bytes() != bytes {
            return Err(Error::NonCanonical {
                what: "今の世代を指す記録",
            });
        }
        Ok(pointer)
    }
}

fn utf8(bytes: &[u8]) -> Result<&str, Error> {
    core::str::from_utf8(bytes).map_err(|_| Error::TomlSyntax {
        line: 0,
        reason: "UTF-8 でない",
    })
}

fn expect_format(root: &mut TableReader<'_>, expected: &'static str) -> Result<(), Error> {
    let format = root.str("format")?;
    if format != expected {
        return Err(Error::UnsupportedFormat {
            expected,
            found: format.to_string(),
        });
    }
    Ok(())
}

fn parse_profile(root: &mut TableReader<'_>) -> Result<Profile, Error> {
    let text = root.str("profile")?;
    Profile::parse(text).ok_or_else(|| root.invalid("profile", "system か user"))
}

fn parse_digest(reader: &TableReader<'_>, key: &str, text: &str) -> Result<Sha256Digest, Error> {
    Sha256Digest::parse_text(text)
        .ok_or_else(|| reader.invalid(key, "`sha256:` と小文字の 16 進 64 文字"))
}
