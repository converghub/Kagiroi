//! 道具だけの誤り。形式の誤りは `kagiroi_pkg_format::Error` をそのまま使う。
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolError {
    /// 今の道具で扱わない出どころ（nix、oci）。
    SourceNotInP0 { source: &'static str },
    /// static の出どころは、取得したファイル（tar か単体）から作る。
    StaticNeedsArtifact,
    /// deb の出どころは、固定した一覧と `.deb` のフォルダーから作る（逆も同じ）。
    DebInputMismatch,
    /// フォルダー、ファイル、シンボリックリンク以外のもの。
    SpecialFile { path: String },
    /// tar の中のハードリンクの先が、それより前に無い。
    HardLink { path: String },
    /// UTF-8 でないパスやリンク先。
    NonUtf8Path { path: String },
    /// `--strip-prefix` で外す先頭のフォルダーが無いもの。
    StripPrefix { path: String },
    /// 出力先がもうある。
    OutputExists { path: String },
    /// 置き場の arch と違う。
    ArchMismatch { store: String, package: String },
    /// ディスクの空きに、更新が入りきらない。
    DiskFull { missing: u64 },
    /// 新しい世代が今の世代と同じになる。
    NoChange,
    /// 前の世代が無い。
    NoPrevious { number: u64 },
    /// 置き場に無い世代。
    UnknownGeneration { number: u64 },
    /// 今の世代に無いパッケージ。
    NotInGeneration { name: String },
    /// `/` に重ねるパッケージは、動いているデスクトップには入らない。
    ShelfLayout { package: String },
    /// ほかの処理が置き場に書き込んでいる。
    StoreLocked,
    /// 置き場の作りが決まりに合わない。
    StoreLayout { path: String, reason: &'static str },
    /// 2 回読むあいだにファイルの中身が変わった。
    ContentChanged { path: String },
    /// 中身のファイルが置き場に無い。
    ObjectMissing { sha256: String },
    /// 木の索引が示すバイト数と中身が合わない。
    ObjectSizeMismatch {
        sha256: String,
        expected: u64,
        actual: u64,
    },
    /// setuid・setgid のファイルが、説明書きの `[caps]` に書かれていない。
    UndeclaredSpecialMode { path: String, mode: String },
    /// `.deb` の作りが読めない。
    DebFormat { path: String, reason: &'static str },
    /// `.deb` の中の tar の縮め方を扱えない。
    DebCompression { path: String, member: String },
    /// 一覧にある `.deb` が手元に無い。
    DebMissing { names: Vec<String> },
    /// `.deb` の control が一覧と合わない。
    DebControlMismatch { path: String, field: &'static str },
    /// 外の道具（`xz` など）が使えない、または失敗した。
    ExternalTool { tool: String, reason: String },
    /// 宣言された生成を、この道具ではまだ行えない。
    GeneratorUnavailable { name: String },
    /// 宣言された生成ができなかった。
    GeneratorFailed { name: String, reason: String },
    /// 組んだ rootfs が上限を超える。
    RootfsTooLarge {
        bytes: u64,
        limit: u64,
        largest: Vec<String>,
    },
    /// 置き場に、同じパッケージの違う関門の記録の要約がもうある。
    GateExists { package: String },
    /// 関門の記録が、置き場や索引にあるパッケージの ID または名前と合わない。
    GateSubjectMismatch { package: String },
    /// デスクトップのディスクに置き場の範囲が無い（`/home` の見出しが無い）、またはもう像がある・まだ無い。
    DiskRegion { path: String, reason: &'static str },
    /// 組んだ rootfs が、読み取り専用で渡すファイルの記録（`opt/kagiroi/readonly-exports-v1`）と合わない。
    ReadonlyExports { problems: Vec<String> },
    /// 取得の計画に無い接続（https でない、決めたホストの外への転送など）。
    FetchRefused { url: String, reason: String },
    /// 取得に失敗した（接続、HTTP の状態、大きさの上限）。
    FetchFailed { url: String, reason: String },
    /// 取得したファイルの大きさか SHA-256 が、期待と違う。
    FetchMismatch {
        url: String,
        expected: String,
        actual: String,
    },
    /// 索引（InRelease）の署名を確かめられない。
    IndexSignature { reason: String },
    /// 索引の作りが読めない、または決まりに合わない。
    IndexFormat { reason: String },
    /// 頼んだパッケージが索引に無い。
    DebNotInIndex { names: Vec<String> },
}

impl ToolError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::SourceNotInP0 { .. } => "PKG_TOOL_SOURCE_NOT_IN_P0",
            Self::StaticNeedsArtifact => "PKG_TOOL_STATIC_NEEDS_ARTIFACT",
            Self::DebInputMismatch => "PKG_TOOL_DEB_INPUT_MISMATCH",
            Self::SpecialFile { .. } => "PKG_TOOL_SPECIAL_FILE",
            Self::HardLink { .. } => "PKG_TOOL_HARDLINK",
            Self::NonUtf8Path { .. } => "PKG_TOOL_NON_UTF8_PATH",
            Self::StripPrefix { .. } => "PKG_TOOL_STRIP_PREFIX",
            Self::OutputExists { .. } => "PKG_TOOL_OUTPUT_EXISTS",
            Self::ArchMismatch { .. } => "PKG_TOOL_ARCH_MISMATCH",
            Self::DiskFull { .. } => "PKG_TOOL_DISK_FULL",
            Self::NoChange => "PKG_TOOL_NO_CHANGE",
            Self::NoPrevious { .. } => "PKG_TOOL_NO_PREVIOUS",
            Self::UnknownGeneration { .. } => "PKG_TOOL_UNKNOWN_GENERATION",
            Self::NotInGeneration { .. } => "PKG_TOOL_NOT_IN_GENERATION",
            Self::ShelfLayout { .. } => "PKG_TOOL_SHELF_LAYOUT",
            Self::StoreLocked => "PKG_TOOL_STORE_LOCKED",
            Self::StoreLayout { .. } => "PKG_TOOL_STORE_LAYOUT",
            Self::ContentChanged { .. } => "PKG_TOOL_CONTENT_CHANGED",
            Self::ObjectMissing { .. } => "PKG_TOOL_OBJECT_MISSING",
            Self::ObjectSizeMismatch { .. } => "PKG_TOOL_OBJECT_SIZE_MISMATCH",
            Self::UndeclaredSpecialMode { .. } => "PKG_TOOL_UNDECLARED_SPECIAL_MODE",
            Self::DebFormat { .. } => "PKG_TOOL_DEB_FORMAT",
            Self::DebCompression { .. } => "PKG_TOOL_DEB_COMPRESSION",
            Self::DebMissing { .. } => "PKG_TOOL_DEB_MISSING",
            Self::DebControlMismatch { .. } => "PKG_TOOL_DEB_CONTROL_MISMATCH",
            Self::ExternalTool { .. } => "PKG_TOOL_EXTERNAL_TOOL",
            Self::GeneratorUnavailable { .. } => "PKG_TOOL_GENERATOR_UNAVAILABLE",
            Self::GeneratorFailed { .. } => "PKG_TOOL_GENERATOR_FAILED",
            Self::RootfsTooLarge { .. } => "PKG_TOOL_ROOTFS_TOO_LARGE",
            Self::ReadonlyExports { .. } => "PKG_TOOL_READONLY_EXPORTS",
            Self::DiskRegion { .. } => "PKG_TOOL_DISK_REGION",
            Self::GateExists { .. } => "PKG_TOOL_GATE_EXISTS",
            Self::GateSubjectMismatch { .. } => "PKG_TOOL_GATE_SUBJECT_MISMATCH",
            Self::FetchRefused { .. } => "PKG_TOOL_FETCH_REFUSED",
            Self::FetchFailed { .. } => "PKG_TOOL_FETCH_FAILED",
            Self::FetchMismatch { .. } => "PKG_TOOL_FETCH_MISMATCH",
            Self::IndexSignature { .. } => "PKG_TOOL_INDEX_SIGNATURE",
            Self::IndexFormat { .. } => "PKG_TOOL_INDEX_FORMAT",
            Self::DebNotInIndex { .. } => "PKG_TOOL_DEB_NOT_IN_INDEX",
        }
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.code())?;
        match self {
            Self::SourceNotInP0 { source } => {
                write!(f, "出どころ {source} はこの道具では扱わない（P4）")
            }
            Self::StaticNeedsArtifact => f.write_str(
                "source.type=static は、取得したファイル（--from-tar か --from-file）から作る",
            ),
            Self::DebInputMismatch => f.write_str(
                "source.type=deb は --deb-list と --deb-dir から作り、それ以外の出どころには使わない",
            ),
            Self::SpecialFile { path } => {
                write!(f, "`{path}` はフォルダー・ファイル・シンボリックリンクのどれでもない")
            }
            Self::HardLink { path } => {
                write!(f, "ハードリンク `{path}` の先が、それより前の項目に無い")
            }
            Self::NonUtf8Path { path } => write!(f, "UTF-8 でないパス `{path}`"),
            Self::StripPrefix { path } => write!(f, "`{path}` に外す先頭のフォルダーが無い"),
            Self::OutputExists { path } => write!(f, "出力先 `{path}` がもうある"),
            Self::ArchMismatch { store, package } => {
                write!(f, "置き場は arch={store}、パッケージは arch={package}")
            }
            Self::DiskFull { missing } => write!(
                f,
                "ディスクの空きが {} MiB 足りない",
                missing.div_ceil(1 << 20)
            ),
            Self::NoChange => f.write_str("新しい世代が今の世代と同じになる"),
            Self::NoPrevious { number } => write!(f, "世代 {number} には前の世代が無い"),
            Self::UnknownGeneration { number } => write!(f, "世代 {number} は置き場に無い"),
            Self::NotInGeneration { name } => write!(f, "`{name}` は今の世代に無い"),
            Self::ShelfLayout { package } => {
                write!(f, "`{package}` は layout = \"fhs\" なので棚に置けない")
            }
            Self::StoreLocked => f.write_str("ほかの処理が置き場に書き込んでいる"),
            Self::ObjectSizeMismatch { sha256, expected, actual } => {
                write!(f, "中身 {sha256} の大きさが異なる（期待 {expected} バイト、実際 {actual} バイト）")
            }
            Self::StoreLayout { path, reason } => write!(f, "置き場の `{path}`: {reason}"),
            Self::ContentChanged { path } => {
                write!(f, "`{path}` の中身が読むあいだに変わった")
            }
            Self::ObjectMissing { sha256 } => write!(f, "中身のファイル {sha256} が無い"),
            Self::UndeclaredSpecialMode { path, mode } => write!(
                f,
                "`{path}` は許可 {mode}（setuid・setgid）を持つが、説明書きの [caps] に書かれていない"
            ),
            Self::DebFormat { path, reason } => write!(f, "`{path}`: {reason}"),
            Self::DebCompression { path, member } => {
                write!(f, "`{path}` の `{member}` の縮め方を扱えない")
            }
            Self::DebMissing { names } => {
                write!(f, "手元に無い .deb: {}", names.join(", "))
            }
            Self::DebControlMismatch { path, field } => {
                write!(f, "`{path}` の control の {field} が一覧と違う")
            }
            Self::ExternalTool { tool, reason } => write!(f, "`{tool}`: {reason}"),
            Self::GeneratorUnavailable { name } => write!(
                f,
                "生成 {name} はこの道具ではまだ行えない（--skip-generator {name} で明示的に飛ばせる）"
            ),
            Self::GeneratorFailed { name, reason } => write!(f, "生成 {name}: {reason}"),
            Self::RootfsTooLarge {
                bytes,
                limit,
                largest,
            } => write!(
                f,
                "組んだ rootfs は {bytes} バイトで、上限 {limit} バイトを超える。大きいパッケージ（バイト）: {}",
                largest.join(", ")
            ),
            Self::GateExists { package } => {
                write!(f, "パッケージ {package} の違う関門の記録の要約が置き場にもうある")
            }
            Self::GateSubjectMismatch { package } => {
                write!(f, "関門の記録がパッケージ {package} の ID または名前と合わない")
            }
            Self::DiskRegion { path, reason } => {
                write!(f, "デスクトップのディスク `{path}` の置き場の範囲: {reason}")
            }
            Self::ReadonlyExports { problems } => write!(
                f,
                "読み取り専用で渡すファイルの記録と、組んだ rootfs が合わない（ゲストは 1 つでも合わないと何も渡さない）: {}",
                problems.join("; ")
            ),
            Self::FetchRefused { url, reason } => write!(f, "`{url}` には接続しない: {reason}"),
            Self::FetchFailed { url, reason } => write!(f, "`{url}` の取得に失敗: {reason}"),
            Self::FetchMismatch {
                url,
                expected,
                actual,
            } => write!(
                f,
                "`{url}` は期待（{expected}）と違う（{actual}）。ファイルは消した"
            ),
            Self::IndexSignature { reason } => write!(f, "索引の署名: {reason}"),
            Self::IndexFormat { reason } => write!(f, "索引: {reason}"),
            Self::DebNotInIndex { names } => {
                write!(f, "索引に無いパッケージ: {}", names.join(", "))
            }
        }
    }
}

impl std::error::Error for ToolError {}

/// 誤りの鎖から、形式か道具の符号を探す。
pub fn error_code(error: &anyhow::Error) -> Option<&'static str> {
    error.chain().find_map(|cause| {
        cause
            .downcast_ref::<kagiroi_pkg_format::Error>()
            .map(kagiroi_pkg_format::Error::code)
            .or_else(|| cause.downcast_ref::<ToolError>().map(ToolError::code))
            .or_else(|| {
                cause
                    .downcast_ref::<kagiroi_pkg_format::image_read::ImageReadError>()
                    .map(kagiroi_pkg_format::image_read::ImageReadError::code)
            })
    })
}
