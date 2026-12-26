//! 断る理由が分かる誤りの型。
//!
//! どの誤りにも変わらない符号（[`Error::code`]）がある。表示の文は人に読ませるもので、
//! 照合には符号を使う。
use crate::digest::Sha256Digest;
use alloc::string::String;
use core::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// TOML として読めない。
    TomlSyntax { line: u32, reason: &'static str },
    /// TOML としては正しいが、この形式が使わない書き方（複数行の文字列、小数、日付、
    /// インラインの表、点で区切った名前など）。
    TomlUnsupported { line: u32, feature: &'static str },
    /// 同じ表の中で同じ名前の項目が 2 回出た。
    DuplicateKey { table: String, key: String },
    /// 同じ表が 2 回出た。
    DuplicateTable { table: String },
    /// 知らない表。
    UnknownTable { table: String },
    /// 知らない項目。
    UnknownKey { table: String, key: String },
    /// 要る項目が無い。
    MissingKey { table: String, key: String },
    /// 項目の型が違う。
    WrongType {
        table: String,
        key: String,
        expected: &'static str,
    },
    /// 項目の値が決まりに合わない。
    InvalidValue {
        table: String,
        key: String,
        reason: &'static str,
    },
    /// `format` の版が違う。
    UnsupportedFormat {
        expected: &'static str,
        found: String,
    },
    /// 項目どうしが矛盾する。
    Conflict { rule: &'static str, detail: String },
    /// 1 つしか無いはずのものが重なった。
    Duplicate { what: &'static str, value: String },
    /// 置き場の記録が正規の書き方と 1 バイトでも違う。
    NonCanonical { what: &'static str },
    /// 木の中のパスが決まりに合わない。
    TreePath { path: String, reason: &'static str },
    /// 木の中で同じパスが 2 回出た。
    TreeDuplicate { path: String },
    /// 親のフォルダーが木に無い。
    TreeMissingParent { path: String },
    /// シンボリックリンクが木の外を指す、または決まりに合わない。
    TreeSymlink {
        path: String,
        target: String,
        reason: &'static str,
    },
    /// 入口やアイコンのパスが木に無い。
    TreeEntryMissing { path: String },
    /// 入口やアイコンのパスがファイルでない。
    TreeEntryNotFile { path: String },
    /// 実行の印が要るのに無い。
    TreeEntryNotExecutable { path: String },
    /// シンボリックリンクをたどり切れない。
    TreeSymlinkLoop { path: String },
    /// 入口のファイルの先頭が kind・arch と合わない。
    EntryMagic { path: String, reason: &'static str },
    /// ハッシュが合わない。
    DigestMismatch {
        what: &'static str,
        expected: Sha256Digest,
        actual: Sha256Digest,
    },
    /// 署名の値が合わない。
    SignatureInvalid,
    /// 署名の鍵が信頼する鍵の一覧に無い。
    SignatureKeyNotTrusted,
    /// 署名の記録が別のパッケージのもの。
    SignaturePackageMismatch,
    /// 署名が要るのに無い。
    SignatureMissing { package: String },
    /// 世代の番号が前の世代より大きくない。
    GenerationOrder { number: u64, previous: u64 },
    /// その世代の種類に入れられない kind。
    GenerationProfileKind {
        profile: &'static str,
        package: String,
        kind: &'static str,
    },
    /// 世代の記録と説明書きが食い違う。
    GenerationPackageMismatch {
        package: String,
        field: &'static str,
    },
    /// 世代が置き場に無いパッケージを指す。
    GenerationUnknownPackage { id: Sha256Digest },
    /// 世代のつながり（前の世代への参照）が正しくない。
    GenerationChain {
        reason: &'static str,
        detail: String,
    },
    /// `fhs` のパッケージを重ねるときに、同じパスに違うものが来た。
    OverlayConflict {
        path: String,
        first: String,
        second: String,
        reason: &'static str,
    },
    /// 置き場のディスクの像の作りが決まりに合わない。
    ImageFormat { reason: &'static str },
}

impl Error {
    /// 変わらない符号。
    pub fn code(&self) -> &'static str {
        match self {
            Self::TomlSyntax { .. } => "PKG_TOML_SYNTAX",
            Self::TomlUnsupported { .. } => "PKG_TOML_UNSUPPORTED",
            Self::DuplicateKey { .. } => "PKG_DUPLICATE_KEY",
            Self::DuplicateTable { .. } => "PKG_DUPLICATE_TABLE",
            Self::UnknownTable { .. } => "PKG_UNKNOWN_TABLE",
            Self::UnknownKey { .. } => "PKG_UNKNOWN_KEY",
            Self::MissingKey { .. } => "PKG_MISSING_KEY",
            Self::WrongType { .. } => "PKG_WRONG_TYPE",
            Self::InvalidValue { .. } => "PKG_INVALID_VALUE",
            Self::UnsupportedFormat { .. } => "PKG_UNSUPPORTED_FORMAT",
            Self::Conflict { .. } => "PKG_CONFLICT",
            Self::Duplicate { .. } => "PKG_DUPLICATE",
            Self::NonCanonical { .. } => "PKG_NON_CANONICAL",
            Self::TreePath { .. } => "PKG_TREE_PATH",
            Self::TreeDuplicate { .. } => "PKG_TREE_DUPLICATE",
            Self::TreeMissingParent { .. } => "PKG_TREE_MISSING_PARENT",
            Self::TreeSymlink { .. } => "PKG_TREE_SYMLINK",
            Self::TreeEntryMissing { .. } => "PKG_TREE_ENTRY_MISSING",
            Self::TreeEntryNotFile { .. } => "PKG_TREE_ENTRY_NOT_FILE",
            Self::TreeEntryNotExecutable { .. } => "PKG_TREE_ENTRY_NOT_EXECUTABLE",
            Self::TreeSymlinkLoop { .. } => "PKG_TREE_SYMLINK_LOOP",
            Self::EntryMagic { .. } => "PKG_ENTRY_MAGIC",
            Self::DigestMismatch { .. } => "PKG_DIGEST_MISMATCH",
            Self::SignatureInvalid => "PKG_SIGNATURE_INVALID",
            Self::SignatureKeyNotTrusted => "PKG_SIGNATURE_KEY_NOT_TRUSTED",
            Self::SignaturePackageMismatch => "PKG_SIGNATURE_PACKAGE_MISMATCH",
            Self::SignatureMissing { .. } => "PKG_SIGNATURE_MISSING",
            Self::GenerationOrder { .. } => "PKG_GENERATION_ORDER",
            Self::GenerationProfileKind { .. } => "PKG_GENERATION_PROFILE_KIND",
            Self::GenerationPackageMismatch { .. } => "PKG_GENERATION_PACKAGE_MISMATCH",
            Self::GenerationUnknownPackage { .. } => "PKG_GENERATION_UNKNOWN_PACKAGE",
            Self::GenerationChain { .. } => "PKG_GENERATION_CHAIN",
            Self::OverlayConflict { .. } => "PKG_OVERLAY_CONFLICT",
            Self::ImageFormat { .. } => "PKG_IMAGE_FORMAT",
        }
    }
}

impl core::error::Error for Error {}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.code())?;
        match self {
            Self::TomlSyntax { line, reason } => write!(f, "{line} 行目: {reason}"),
            Self::TomlUnsupported { line, feature } => {
                write!(f, "{line} 行目: この形式では使わない書き方（{feature}）")
            }
            Self::DuplicateKey { table, key } => write!(f, "[{table}] の `{key}` が 2 回ある"),
            Self::DuplicateTable { table } => write!(f, "表 [{table}] が 2 回ある"),
            Self::UnknownTable { table } => write!(f, "知らない表 [{table}]"),
            Self::UnknownKey { table, key } => write!(f, "[{table}] に知らない項目 `{key}`"),
            Self::MissingKey { table, key } => write!(f, "[{table}] に要る項目 `{key}` が無い"),
            Self::WrongType {
                table,
                key,
                expected,
            } => write!(f, "[{table}] の `{key}` は {expected} でなければならない"),
            Self::InvalidValue { table, key, reason } => {
                write!(f, "[{table}] の `{key}` が決まりに合わない: {reason}")
            }
            Self::UnsupportedFormat { expected, found } => {
                write!(f, "format は `{expected}` でなければならない（`{found}`）")
            }
            Self::Conflict { rule, detail } => write!(f, "{rule}（{detail}）"),
            Self::Duplicate { what, value } => write!(f, "{what} `{value}` が重なっている"),
            Self::NonCanonical { what } => write!(f, "{what} が正規の書き方と違う"),
            Self::TreePath { path, reason } => write!(f, "木のパス `{path}`: {reason}"),
            Self::TreeDuplicate { path } => write!(f, "木に `{path}` が 2 回ある"),
            Self::TreeMissingParent { path } => {
                write!(f, "`{path}` の親のフォルダーが木に無い")
            }
            Self::TreeSymlink {
                path,
                target,
                reason,
            } => write!(f, "シンボリックリンク `{path}` -> `{target}`: {reason}"),
            Self::TreeEntryMissing { path } => write!(f, "`{path}` が木に無い"),
            Self::TreeEntryNotFile { path } => write!(f, "`{path}` がファイルでない"),
            Self::TreeEntryNotExecutable { path } => {
                write!(f, "`{path}` に実行の印が無い")
            }
            Self::TreeSymlinkLoop { path } => {
                write!(f, "`{path}` のシンボリックリンクをたどり切れない")
            }
            Self::EntryMagic { path, reason } => write!(f, "入口 `{path}`: {reason}"),
            Self::DigestMismatch {
                what,
                expected,
                actual,
            } => write!(
                f,
                "{what} のハッシュが合わない（記録 {expected}、実際 {actual}）"
            ),
            Self::SignatureInvalid => f.write_str("署名が合わない"),
            Self::SignatureKeyNotTrusted => f.write_str("署名の鍵を信頼していない"),
            Self::SignaturePackageMismatch => f.write_str("署名が別のパッケージのもの"),
            Self::SignatureMissing { package } => {
                write!(f, "`{package}` には署名が要る（server・libos・kernel）")
            }
            Self::GenerationOrder { number, previous } => write!(
                f,
                "世代 {number} の前の世代が {previous} になっている（番号は前より大きくなければならない）"
            ),
            Self::GenerationProfileKind {
                profile,
                package,
                kind,
            } => write!(
                f,
                "{profile} の世代に kind={kind} の `{package}` は入れられない"
            ),
            Self::GenerationPackageMismatch { package, field } => {
                write!(f, "世代の `{package}` の {field} が説明書きと違う")
            }
            Self::GenerationUnknownPackage { id } => {
                write!(f, "世代が置き場に無いパッケージ {id} を指す")
            }
            Self::GenerationChain { reason, detail } => write!(f, "{reason}（{detail}）"),
            Self::OverlayConflict {
                path,
                first,
                second,
                reason,
            } => write!(f, "`{path}`: {reason}（{first} と {second}）"),
            Self::ImageFormat { reason } => write!(f, "置き場のディスクの像: {reason}"),
        }
    }
}
