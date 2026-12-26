//! 説明書き（マニフェスト）`kagiroi-package-v1`。
//!
//! 2 つの読み方がある。
//!
//! - [`Manifest::parse_authoring`]: 人が書く `kagiroi-package.toml`。注釈や項目の順番は自由で、
//!   `tree` は書かなくてよい（道具が計算して入れる）。`layout` を省くと `prefix`。
//! - [`Manifest::parse_canonical`]: 置き場の `manifest.toml`。[`Manifest::to_canonical`] が出す
//!   バイト列と 1 バイトでも違えば断る。`tree` は必須。
//!
//! パッケージの名前（ID）は、正規の書き方のバイト列の SHA-256（[`Manifest::package_id`]）。
//! 中身の木は `tree` のハッシュで結び付くので、ID は説明書きと木の両方を決める。求める特別な
//! 権限（setuid など）と入れるときの準備の宣言、読み取り専用のファイル、動かしたまま入れ替える
//! サービスの決まり（`[service]`）も説明書きにあるので、ID と署名の対象に入る。
use crate::digest::Sha256Digest;
use crate::error::Error;
use crate::names;
use crate::service::{SERVICE_PROTOCOL_V1, SUPERVISOR_STATE_V1};
pub use crate::service::{Service, Supervisor};
pub use crate::setup::Generator;
use crate::setup::{
    GroupDecl, ModeDecl, Setup, UserDecl, account_name_ok, gecos_ok, mode_text, parse_mode,
    passwd_path_ok,
};
use crate::toml_subset::{self, Document, TableReader, Writer};
use crate::tree::{Tree, TreeEntryKind};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// `format` に書く版の名前。
pub const MANIFEST_FORMAT_V1: &str = "kagiroi-package-v1";
/// 決まった許可のフォルダーに書ける許可の上限（sticky まで。setuid・setgid は書けない）。
pub const MAX_DIR_MODE: u32 = 0o1777;
/// 空のファイルに書ける許可の上限。
pub const MAX_FILE_MODE: u32 = 0o777;

word_enum!(
    /// 中身の種類。
    PackageKind {
        Kex = "kex",
        Elf = "elf",
        Pe = "pe",
        Wasm = "wasm",
        Oci = "oci",
        Libos = "libos",
        Server = "server",
        Kernel = "kernel",
        Data = "data",
    }
);

word_enum!(
    /// 命令の種類。`any` は `data` だけ。
    Arch {
        Aarch64 = "aarch64",
        X86_64 = "x86_64",
        Wasm32 = "wasm32",
        Any = "any",
    }
);

word_enum!(
    /// 動かすランタイム（libOS）。`none` は動かさない `data` だけ。
    Runtime {
        Native = "native",
        Linux = "linux",
        Windows = "windows",
        Wasi = "wasi",
        Custom = "custom",
        NoRuntime = "none",
    }
);

word_enum!(
    /// 入れ替え方。
    Apply {
        NextLaunch = "next-launch",
        LiveSwap = "live-swap",
        Reboot = "reboot",
    }
);

word_enum!(
    /// 木の置き方。
    Layout {
        /// パッケージの木を、そのパッケージだけの場所に置く。
        Prefix = "prefix",
        /// 木の根が Linux の根（`/`）に当たる。世代の `fhs` のパッケージを重ねたものが根になる。
        Fhs = "fhs",
    }
);

word_enum!(
    /// ファイルの範囲。
    FsScope {
        Home = "home",
        Work = "work",
        Tmp = "tmp",
    }
);

word_enum!(
    /// ファイルの範囲への許し方。
    FsMode {
        Ro = "ro",
        Rw = "rw",
    }
);

impl PackageKind {
    /// 利用者が起動するアプリの種類か（`kex` `elf` `pe` `wasm` `oci`）。
    pub fn is_app(self) -> bool {
        matches!(
            self,
            Self::Kex | Self::Elf | Self::Pe | Self::Wasm | Self::Oci
        )
    }

    /// システムの一部か（`libos` `server` `kernel`）。署名が要り、システムの世代にだけ入る。
    pub fn is_system(self) -> bool {
        matches!(self, Self::Libos | Self::Server | Self::Kernel)
    }

    /// この kind が使える runtime か。`server` は `native` のほか、監督の下で動く Linux の協調サービス
    /// （`[service]` が要る）として `linux` も使える。`kex` は `native` のほか、Linux の libOS の上で
    /// 動く KEX（`linux_compat` の呼び出しを使う。`apps/` のアプリと同じ形）として `linux` も使える。
    /// 利用者の層の KEX はふつう `linux`（システムが自分のアプリを起動する形も RuntimeId::LINUX と
    /// EntryKind::LIBOS）。`native` で起動すると Linux の呼び出しが通らず、終わらないまま残る。
    pub fn runtime_allowed(self, runtime: Runtime) -> bool {
        runtime == self.expected_runtime()
            || (matches!(self, Self::Server | Self::Kex) && runtime == Runtime::Linux)
    }

    /// この kind の既定の runtime。
    pub fn expected_runtime(self) -> Runtime {
        match self {
            Self::Kex | Self::Libos | Self::Server | Self::Kernel => Runtime::Native,
            Self::Elf | Self::Oci => Runtime::Linux,
            Self::Pe => Runtime::Windows,
            Self::Wasm => Runtime::Wasi,
            Self::Data => Runtime::NoRuntime,
        }
    }

    /// この kind で使える arch。
    pub fn arch_allowed(self, arch: Arch) -> bool {
        match self {
            Self::Wasm => arch == Arch::Wasm32,
            Self::Data => arch != Arch::Wasm32,
            _ => matches!(arch, Arch::Aarch64 | Arch::X86_64),
        }
    }

    /// この kind で使える入れ替え方。`elf` の `live-swap` は `[service]` があるときだけ（[`crate::service`]）。
    pub fn apply_allowed(self, apply: Apply) -> bool {
        match self {
            Self::Elf => matches!(apply, Apply::NextLaunch | Apply::LiveSwap),
            Self::Kex | Self::Pe | Self::Wasm | Self::Oci | Self::Data => {
                apply == Apply::NextLaunch
            }
            Self::Libos | Self::Server | Self::Kernel => {
                matches!(apply, Apply::LiveSwap | Apply::Reboot)
            }
        }
    }

    /// この kind で使える置き方。`fhs` は Linux の根に置く `elf` と `data` だけ。
    pub fn layout_allowed(self, layout: Layout) -> bool {
        layout == Layout::Prefix || matches!(self, Self::Elf | Self::Data)
    }
}

/// ファイルの範囲の権限 `"<scope>:<mode>"`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct FsCap {
    pub scope: FsScope,
    pub mode: FsMode,
}

/// ネットワークの接続先 `"<host>:<port>"`。host は小文字の DNS 名か `*`（どこでも）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct NetCap {
    pub host: String,
    pub port: u16,
}

impl NetCap {
    fn to_text(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

/// 求める権限。入れるときに確認のカードで見せ、起動のときに名前空間と接続の許可に変える。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Caps {
    /// 画面（Wayland のセッション）を使う。
    pub display: bool,
    /// ファイルの範囲。scope ごとに 1 つ、scope の順に並ぶ。
    pub fs: Vec<FsCap>,
    /// ネットワークの接続先。並べ替えて重複なし。
    pub net: Vec<NetCap>,
    /// setuid（root）で置くファイル。木の中のパス。並べ替えて重複なし。
    pub setuid: Vec<String>,
    /// setgid（root のグループ）で置くファイル。木の中のパス。並べ替えて重複なし。
    pub setgid: Vec<String>,
}

impl Caps {
    pub fn is_empty(&self) -> bool {
        !self.display
            && self.fs.is_empty()
            && self.net.is_empty()
            && self.setuid.is_empty()
            && self.setgid.is_empty()
    }

    /// 特別な権限（setuid・setgid）を求めるか。
    pub fn has_special_modes(&self) -> bool {
        !self.setuid.is_empty() || !self.setgid.is_empty()
    }
}

/// 出どころ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// URL と、取得したファイル（単体の実行ファイルか tar）の SHA-256。
    Static { url: String, digest: Sha256Digest },
    /// ホスト側でビルドしたもの。`revision` は作ったソースの版（git のコミットなど）。
    LocalDev { revision: Option<String> },
    /// nix のバイナリキャッシュ（P4 で確定する案。今の道具は扱わない）。
    Nix { url: String, store_path: String },
    /// OCI のレジストリ（P4 で確定する案。今の道具は扱わない）。
    Oci { reference: String },
    /// Debian のパッケージ。署名した固定の一覧（`kagiroi-deb-list-v1`）の ID と、その中の
    /// パッケージの名前（1 つ以上、名前の順）。`exclude` は取り込まない木の中のパスの前置き
    /// （説明文書、man など）。`clear_special_modes` が真なら、`.deb` の中の setuid・setgid の印の
    /// うち `[caps]` に書かれていないものを落とす（互換用の rootfs の作り方の
    /// `bsdtar --no-same-permissions` と同じ。偽なら、書かれていない印があれば断る）。
    Deb {
        list: Sha256Digest,
        debs: Vec<String>,
        exclude: Vec<String>,
        clear_special_modes: bool,
    },
}

impl Source {
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Static { .. } => "static",
            Self::LocalDev { .. } => "local-dev",
            Self::Nix { .. } => "nix",
            Self::Oci { .. } => "oci",
            Self::Deb { .. } => "deb",
        }
    }
}

/// 入口。端末のコマンド、アプリの一覧の項目、システムのイメージのどれか。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// 木の中のパス。
    pub path: String,
    /// 端末のコマンド名。
    pub command: Option<String>,
    /// アプリの一覧に出す名前。
    pub app: Option<String>,
    /// アプリのアイコン（木の中のパス）。
    pub icon: Option<String>,
}

/// 説明書き。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub kind: PackageKind,
    pub arch: Arch,
    pub runtime: Runtime,
    pub apply: Apply,
    pub layout: Layout,
    /// `libos` のときだけ: このランタイムを差し出す。
    pub provides: Option<Runtime>,
    /// `fhs` のときだけ: 重ねるときに、ここに挙げたパッケージの同じパスのファイルより優先する。
    /// 名前の順、重複なし。
    pub replaces: Vec<String>,
    /// 何をするものか、1 行で（棚と更新の画面に出る）。
    pub about: Option<String>,
    /// この版で変わったこと、1 行で（更新が届いた知らせと、更新の画面に出る）。
    pub news: Option<String>,
    /// 木のハッシュ。人が書く説明書きでは省ける。
    pub tree: Option<Sha256Digest>,
    pub source: Source,
    pub caps: Caps,
    pub entries: Vec<Entry>,
    pub setup: Setup,
    /// 動かしたまま入れ替えるサービスの決まり（[`crate::service`]）。
    pub service: Option<Service>,
    /// 監督そのものを動かしたまま入れ替える決まり（[`crate::service::Supervisor`]）。
    pub supervisor: Option<Supervisor>,
}

fn conflict(rule: &'static str, detail: String) -> Error {
    Error::Conflict { rule, detail }
}

fn invalid(table: &str, key: &str, reason: &'static str) -> Error {
    Error::InvalidValue {
        table: table.to_string(),
        key: key.to_string(),
        reason,
    }
}

fn word<T>(
    reader: &TableReader<'_>,
    key: &str,
    text: &str,
    parse: fn(&str) -> Option<T>,
) -> Result<T, Error> {
    parse(text).ok_or_else(|| reader.invalid(key, "知らない値"))
}

/// 名前の順に並べ、重複を断る。
fn sorted_unique(mut items: Vec<String>, what: &'static str) -> Result<Vec<String>, Error> {
    items.sort();
    for pair in items.windows(2) {
        if pair[0] == pair[1] {
            return Err(Error::Duplicate {
                what,
                value: pair[0].clone(),
            });
        }
    }
    Ok(items)
}

/// Debian のパッケージの名前: 小文字の英数字で始まり、小文字の英数字と `+ - .` が続く。
pub fn deb_name_ok(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() >= 2
        && bytes.len() <= 64
        && matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9')
        && bytes
            .iter()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'+' | b'-' | b'.'))
}

impl Manifest {
    /// 人が書く説明書きを読む。`tree` は省ける。
    pub fn parse_authoring(text: &str) -> Result<Self, Error> {
        let manifest = Self::from_document(&toml_subset::parse(text)?)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// 置き場の説明書きを読む。正規の書き方と同じバイト列であることを確かめる。
    pub fn parse_canonical(bytes: &[u8]) -> Result<Self, Error> {
        let text = core::str::from_utf8(bytes).map_err(|_| Error::TomlSyntax {
            line: 0,
            reason: "UTF-8 でない",
        })?;
        let manifest = Self::parse_authoring(text)?;
        if manifest.tree.is_none() {
            return Err(Error::MissingKey {
                table: String::new(),
                key: "tree".to_string(),
            });
        }
        if manifest.to_canonical()?.as_bytes() != bytes {
            return Err(Error::NonCanonical {
                what: "manifest.toml",
            });
        }
        Ok(manifest)
    }

    fn from_document(doc: &Document) -> Result<Self, Error> {
        doc.expect_tables(
            &["source", "caps", "setup", "service", "supervisor"],
            &["entry", "user", "group", "dir", "empty_file"],
        )?;
        let mut root = TableReader::new("", &doc.root);
        let format = root.str("format")?;
        if format != MANIFEST_FORMAT_V1 {
            return Err(Error::UnsupportedFormat {
                expected: MANIFEST_FORMAT_V1,
                found: format.to_string(),
            });
        }
        let name = root.str("name")?.to_string();
        let version = root.str("version")?.to_string();
        let kind_text = root.str("kind")?;
        let kind = word(&root, "kind", kind_text, PackageKind::parse)?;
        let arch_text = root.str("arch")?;
        let arch = word(&root, "arch", arch_text, Arch::parse)?;
        let runtime_text = root.str("runtime")?;
        let runtime = word(&root, "runtime", runtime_text, Runtime::parse)?;
        let apply_text = root.str("apply")?;
        let apply = word(&root, "apply", apply_text, Apply::parse)?;
        let layout = match root.opt_str("layout")? {
            Some(text) => word(&root, "layout", text, Layout::parse)?,
            None => Layout::Prefix,
        };
        let provides = match root.opt_str("provides")? {
            Some(text) => Some(word(&root, "provides", text, Runtime::parse)?),
            None => None,
        };
        let replaces = sorted_unique(
            root.opt_str_array("replaces")?
                .unwrap_or_default()
                .into_iter()
                .map(str::to_string)
                .collect(),
            "replaces のパッケージ",
        )?;
        let about = root.opt_str("about")?.map(str::to_string);
        let news = root.opt_str("news")?.map(str::to_string);
        let tree = match root.opt_str("tree")? {
            Some(text) => Some(
                Sha256Digest::parse_text(text)
                    .ok_or_else(|| root.invalid("tree", "`sha256:` と小文字の 16 進 64 文字"))?,
            ),
            None => None,
        };
        root.finish()?;

        let source_table = doc.table("source").ok_or_else(|| Error::MissingKey {
            table: String::new(),
            key: "source".to_string(),
        })?;
        let source = parse_source(TableReader::new("source", source_table))?;

        let caps = match doc.table("caps") {
            Some(table) => parse_caps(TableReader::new("caps", table))?,
            None => Caps::default(),
        };

        let mut entries = Vec::new();
        for table in doc.array_table("entry") {
            let mut reader = TableReader::new("entry", table);
            let entry = Entry {
                path: reader.str("path")?.to_string(),
                command: reader.opt_str("command")?.map(str::to_string),
                app: reader.opt_str("app")?.map(str::to_string),
                icon: reader.opt_str("icon")?.map(str::to_string),
            };
            reader.finish()?;
            entries.push(entry);
        }

        let setup = parse_setup(doc)?;
        let service = match doc.table("service") {
            Some(table) => Some(parse_service(TableReader::new("service", table))?),
            None => None,
        };
        let supervisor = match doc.table("supervisor") {
            Some(table) => Some(parse_supervisor(TableReader::new("supervisor", table))?),
            None => None,
        };

        Ok(Self {
            name,
            version,
            kind,
            arch,
            runtime,
            apply,
            layout,
            provides,
            replaces,
            about,
            news,
            tree,
            source,
            caps,
            entries,
            setup,
            service,
            supervisor,
        })
    }

    /// このパッケージの木の通常のファイル `path` を置くときの許可（[`crate::setup::file_mode`]）。
    pub fn file_mode(&self, path: &str, executable: bool) -> u32 {
        crate::setup::file_mode(
            executable,
            self.setup.readonly.iter().any(|p| p == path),
            self.caps.setuid.iter().any(|p| p == path),
            self.caps.setgid.iter().any(|p| p == path),
        )
    }

    /// 署名が要るか。システムの一部か、特別な権限を求めるもの。
    pub fn requires_signature(&self) -> bool {
        self.kind.is_system() || self.caps.has_special_modes()
    }

    /// 項目どうしの決まりを確かめる（木を見なくてよいものだけ）。
    pub fn validate(&self) -> Result<(), Error> {
        if !names::package_name_ok(&self.name) {
            return Err(invalid(
                "",
                "name",
                "小文字の英数字で始め、小文字の英数字と `+ . _ -` で 64 文字まで",
            ));
        }
        if !names::version_ok(&self.version) {
            return Err(invalid(
                "",
                "version",
                "英数字で始め、英数字と `. + ~ _ : -` で 64 文字まで",
            ));
        }
        for (key, line) in [("about", &self.about), ("news", &self.news)] {
            if line.as_ref().is_some_and(|line| !names::about_ok(line)) {
                return Err(invalid("", key, "1 行で 60 文字まで"));
            }
        }
        if self.runtime == Runtime::Custom {
            return Err(conflict(
                "runtime=custom は ABI に番号があるが、組む kind と起動の経路が決まっていないので使わない",
                format!("kind={}", self.kind.as_str()),
            ));
        }
        if !self.kind.runtime_allowed(self.runtime) {
            return Err(conflict(
                "kind と runtime が合わない",
                format!(
                    "kind={} には runtime={} が要る（runtime={}）",
                    self.kind.as_str(),
                    self.kind.expected_runtime().as_str(),
                    self.runtime.as_str()
                ),
            ));
        }
        if !self.kind.arch_allowed(self.arch) {
            return Err(conflict(
                "kind と arch が合わない",
                format!("kind={} arch={}", self.kind.as_str(), self.arch.as_str()),
            ));
        }
        if !self.kind.apply_allowed(self.apply) {
            return Err(conflict(
                "kind と apply が合わない",
                format!("kind={} apply={}", self.kind.as_str(), self.apply.as_str()),
            ));
        }
        if !self.kind.layout_allowed(self.layout) {
            return Err(conflict(
                "layout=fhs は kind=elf と kind=data のときだけ",
                format!("kind={}", self.kind.as_str()),
            ));
        }
        self.validate_provides_and_replaces()?;
        self.validate_source()?;
        self.validate_caps()?;
        self.validate_setup()?;
        self.validate_service()?;
        self.validate_entries()
    }

    /// `[service]` の決まり（[`crate::service`]）。
    fn validate_service(&self) -> Result<(), Error> {
        let detail = || {
            format!(
                "kind={} runtime={} apply={} layout={}",
                self.kind.as_str(),
                self.runtime.as_str(),
                self.apply.as_str(),
                self.layout.as_str()
            )
        };
        if let Some(supervisor) = &self.supervisor {
            if self.service.is_some() {
                return Err(conflict(
                    "[service]（監督の下のサービス）と [supervisor]（監督そのもの）は一緒に書かない",
                    detail(),
                ));
            }
            if self.kind != PackageKind::Server
                || self.runtime != Runtime::Linux
                || self.apply != Apply::LiveSwap
                || self.layout != Layout::Prefix
            {
                return Err(conflict(
                    "[supervisor] は runtime=linux・apply=live-swap・layout=prefix の server だけ",
                    detail(),
                ));
            }
            if supervisor.healthy_secs == 0
                || u64::from(supervisor.healthy_secs) > crate::service::MAX_SERVICE_SECS
            {
                return Err(invalid("supervisor", "healthy_secs", "1 から上限まで"));
            }
            if self.entries.len() != 1 {
                return Err(conflict(
                    "[supervisor] の [[entry]] は監督の 1 つだけ",
                    format!("{} 個", self.entries.len()),
                ));
            }
            let entry = &self.entries[0];
            if entry.app.is_some() || entry.icon.is_some() {
                return Err(conflict(
                    "[supervisor] の入口に app・icon は書かない（command は書ける）",
                    entry.path.clone(),
                ));
            }
            return Ok(());
        }
        let Some(service) = &self.service else {
            if self.kind == PackageKind::Server && self.runtime == Runtime::Linux {
                return Err(conflict(
                    "runtime=linux の server は監督の下で動くサービスか監督そのものなので [service] か [supervisor] が要る",
                    detail(),
                ));
            }
            if self.kind == PackageKind::Elf && self.apply == Apply::LiveSwap {
                return Err(conflict(
                    "elf を apply=live-swap にするには [service] が要る",
                    detail(),
                ));
            }
            return Ok(());
        };
        if !matches!(self.kind, PackageKind::Server | PackageKind::Elf)
            || self.runtime != Runtime::Linux
            || self.apply != Apply::LiveSwap
            || self.layout != Layout::Prefix
        {
            return Err(conflict(
                "[service] は runtime=linux・apply=live-swap・layout=prefix の server か elf だけ",
                detail(),
            ));
        }
        let range = |key: &str, value: u32, max: u64| {
            if value == 0 || u64::from(value) > max {
                Err(invalid("service", key, "1 から上限まで"))
            } else {
                Ok(())
            }
        };
        range(
            "healthy_checkpoints",
            service.healthy_checkpoints,
            crate::service::MAX_HEALTHY_CHECKPOINTS,
        )?;
        range(
            "trial_secs",
            service.trial_secs,
            crate::service::MAX_SERVICE_SECS,
        )?;
        range(
            "progress_secs",
            service.progress_secs,
            crate::service::MAX_SERVICE_SECS,
        )?;
        if self.entries.len() != 1 {
            return Err(conflict(
                "[service] の [[entry]] は監督が起動する 1 つだけ",
                format!("{} 個", self.entries.len()),
            ));
        }
        let entry = &self.entries[0];
        if entry.command.is_some() || entry.app.is_some() || entry.icon.is_some() {
            return Err(conflict(
                "[service] の入口に command・app・icon は書かない（起動するのは監督）",
                entry.path.clone(),
            ));
        }
        Ok(())
    }

    fn validate_provides_and_replaces(&self) -> Result<(), Error> {
        match (self.kind, self.provides) {
            (PackageKind::Libos, None) => {
                return Err(conflict(
                    "kind=libos には provides（差し出すランタイム）が要る",
                    self.name.clone(),
                ));
            }
            (PackageKind::Libos, Some(provides)) => {
                // native を差し出すのは、デスクトップ本体。
                if !matches!(
                    provides,
                    Runtime::Native | Runtime::Linux | Runtime::Windows | Runtime::Wasi
                ) {
                    return Err(conflict(
                        "provides は native / linux / windows / wasi のどれか",
                        provides.as_str().to_string(),
                    ));
                }
            }
            (_, Some(_)) => {
                return Err(conflict(
                    "provides は kind=libos のときだけ書ける",
                    format!("kind={}", self.kind.as_str()),
                ));
            }
            (_, None) => {}
        }
        if !self.replaces.is_empty() && self.layout != Layout::Fhs {
            return Err(conflict(
                "replaces は layout=fhs のときだけ書ける",
                self.name.clone(),
            ));
        }
        for name in &self.replaces {
            if !names::package_name_ok(name) {
                return Err(invalid("", "replaces", "パッケージの名前の決まり"));
            }
            if *name == self.name {
                return Err(conflict("replaces に自分の名前は書けない", name.clone()));
            }
        }
        Ok(())
    }

    fn validate_source(&self) -> Result<(), Error> {
        match &self.source {
            Source::Nix { .. } if self.kind != PackageKind::Elf => Err(conflict(
                "source.type=nix は kind=elf のときだけ",
                format!("kind={}", self.kind.as_str()),
            )),
            Source::Oci { .. } if self.kind != PackageKind::Oci => Err(conflict(
                "source.type=oci は kind=oci のときだけ",
                format!("kind={}", self.kind.as_str()),
            )),
            Source::Deb { .. } if self.layout != Layout::Fhs => Err(conflict(
                "source.type=deb は layout=fhs のときだけ",
                format!("kind={}", self.kind.as_str()),
            )),
            _ => Ok(()),
        }
    }

    fn validate_caps(&self) -> Result<(), Error> {
        let files_only = Caps {
            fs: self.caps.fs.clone(),
            ..Caps::default()
        };
        if self.kind == PackageKind::Server && self.service.is_some() {
            // 監督が起動の前に手放させるのはファイルだけ。
            if self.caps != files_only {
                return Err(conflict(
                    "[service] の server の [caps] に書けるのは fs だけ",
                    format!("kind={}", self.kind.as_str()),
                ));
            }
        } else if (self.kind.is_system() || self.kind == PackageKind::Data) && !self.caps.is_empty()
        {
            return Err(conflict(
                "監督そのもの・libos・kernel・data は [caps] を持たない（権限はイメージの中の表と起動の決まりで与える）",
                format!("kind={}", self.kind.as_str()),
            ));
        }
        if self.caps.has_special_modes() && self.kind != PackageKind::Elf {
            return Err(conflict(
                "setuid・setgid は kind=elf のときだけ書ける",
                format!("kind={}", self.kind.as_str()),
            ));
        }
        for path in self.caps.setuid.iter().chain(&self.caps.setgid) {
            if names::tree_path_problem(path).is_some() {
                return Err(invalid("caps", "setuid", "木の中の相対パス"));
            }
        }
        Ok(())
    }

    fn validate_setup(&self) -> Result<(), Error> {
        if !self.setup.has_install_steps() {
            return Ok(());
        }
        if self.layout != Layout::Fhs {
            return Err(conflict(
                "入れるときの準備（[[user]] [[group]] [[dir]] [[empty_file]] [setup] generate）は layout=fhs のときだけ",
                self.name.clone(),
            ));
        }
        let mut uids: Vec<u32> = Vec::new();
        for (index, user) in self.setup.users.iter().enumerate() {
            if !account_name_ok(&user.name) {
                return Err(invalid("user", "name", "小文字か _ で始め、32 文字まで"));
            }
            if !gecos_ok(&user.gecos) {
                return Err(invalid("user", "gecos", "64 文字まで、`:` と制御文字なし"));
            }
            if !passwd_path_ok(&user.home) || !passwd_path_ok(&user.shell) {
                return Err(invalid("user", "home", "`/` で始まり、`:`・`..` なし"));
            }
            if index > 0 && self.setup.users[index - 1].name == user.name {
                return Err(Error::Duplicate {
                    what: "利用者の名前",
                    value: user.name.clone(),
                });
            }
            if uids.contains(&user.uid) {
                return Err(Error::Duplicate {
                    what: "利用者の番号",
                    value: user.uid.to_string(),
                });
            }
            uids.push(user.uid);
        }
        let mut gids: Vec<u32> = Vec::new();
        for (index, group) in self.setup.groups.iter().enumerate() {
            if !account_name_ok(&group.name) || !group.members.iter().all(|m| account_name_ok(m)) {
                return Err(invalid("group", "name", "小文字か _ で始め、32 文字まで"));
            }
            if index > 0 && self.setup.groups[index - 1].name == group.name {
                return Err(Error::Duplicate {
                    what: "グループの名前",
                    value: group.name.clone(),
                });
            }
            if gids.contains(&group.gid) {
                return Err(Error::Duplicate {
                    what: "グループの番号",
                    value: group.gid.to_string(),
                });
            }
            gids.push(group.gid);
        }
        let mut paths: Vec<&str> = Vec::new();
        for decl in self.setup.dirs.iter().chain(&self.setup.empty_files) {
            if names::tree_path_problem(&decl.path).is_some() {
                return Err(invalid("dir", "path", "木の中の相対パス"));
            }
            if paths.contains(&decl.path.as_str()) {
                return Err(Error::Duplicate {
                    what: "準備で作るパス",
                    value: decl.path.clone(),
                });
            }
            paths.push(&decl.path);
        }
        Ok(())
    }

    fn validate_entries(&self) -> Result<(), Error> {
        let entry_invalid = |key: &str, reason| invalid("entry", key, reason);
        if self.kind.is_system() {
            if self.entries.len() != 1 {
                return Err(conflict(
                    "server・libos・kernel の [[entry]] はイメージを指す 1 つだけ",
                    format!("{} 個", self.entries.len()),
                ));
            }
            let entry = &self.entries[0];
            // 監督そのもの（[supervisor]）は、最初に人が起動するので command を書ける。
            if (entry.command.is_some() && self.supervisor.is_none())
                || entry.app.is_some()
                || entry.icon.is_some()
            {
                return Err(conflict(
                    "server・libos・kernel の入口に command・app・icon は書かない",
                    entry.path.clone(),
                ));
            }
        } else if self.kind == PackageKind::Data {
            if !self.entries.is_empty() {
                return Err(conflict(
                    "kind=data は [[entry]] を持たない",
                    self.name.clone(),
                ));
            }
        } else if self.entries.is_empty() && self.layout == Layout::Prefix {
            return Err(conflict(
                "layout=prefix のアプリには [[entry]] が 1 つ以上要る",
                self.name.clone(),
            ));
        }
        let mut commands: Vec<&str> = Vec::new();
        let mut apps: Vec<&str> = Vec::new();
        for entry in &self.entries {
            if names::tree_path_problem(&entry.path).is_some() {
                return Err(entry_invalid("path", "木の中の相対パス"));
            }
            if self.kind == PackageKind::Oci && entry.path != "config.json" {
                return Err(conflict(
                    "kind=oci の入口は木の根の config.json（木の根が OCI の bundle）",
                    entry.path.clone(),
                ));
            }
            if self.kind.is_app()
                && self.service.is_none()
                && entry.command.is_none()
                && entry.app.is_none()
            {
                return Err(conflict(
                    "アプリの入口には command か app が要る",
                    entry.path.clone(),
                ));
            }
            if let Some(command) = &entry.command {
                if !names::command_ok(command) {
                    return Err(entry_invalid("command", "パッケージの名前と同じ決まり"));
                }
                if commands.contains(&command.as_str()) {
                    return Err(Error::Duplicate {
                        what: "command",
                        value: command.clone(),
                    });
                }
                commands.push(command);
            }
            if let Some(app) = &entry.app {
                if !names::app_name_ok(app) {
                    return Err(entry_invalid("app", "1〜64 文字、制御文字なし"));
                }
                if apps.contains(&app.as_str()) {
                    return Err(Error::Duplicate {
                        what: "app",
                        value: app.clone(),
                    });
                }
                apps.push(app);
            }
            if let Some(icon) = &entry.icon {
                if entry.app.is_none() {
                    return Err(conflict("icon は app と一緒に書く", icon.clone()));
                }
                if names::tree_path_problem(icon).is_some() {
                    return Err(entry_invalid("icon", "木の中の相対パス"));
                }
            }
        }
        Ok(())
    }

    /// 木と照らし合わせる。`tree` が書いてあればハッシュの一致も確かめる。
    pub fn validate_with_tree(&self, tree: &Tree) -> Result<(), Error> {
        let actual = tree.digest();
        if let Some(expected) = self.tree
            && expected != actual
        {
            return Err(Error::DigestMismatch {
                what: "木",
                expected,
                actual,
            });
        }
        for entry in &self.entries {
            let file = tree.resolve_file(&entry.path)?;
            let executable = matches!(
                file.kind,
                TreeEntryKind::File {
                    executable: true,
                    ..
                }
            );
            if self.kind == PackageKind::Elf && !executable {
                return Err(Error::TreeEntryNotExecutable {
                    path: entry.path.clone(),
                });
            }
            if let Some(icon) = &entry.icon {
                tree.resolve_file(icon)?;
            }
        }
        // 読み取り専用の宣言は、木の中の通常のファイルそのもの（リンクをたどらない）。
        for path in &self.setup.readonly {
            match tree.get(path).map(|e| &e.kind) {
                Some(TreeEntryKind::File { .. }) => {}
                Some(_) => return Err(Error::TreeEntryNotFile { path: path.clone() }),
                None => return Err(Error::TreeEntryMissing { path: path.clone() }),
            }
        }
        // setuid・setgid は、木の中の通常のファイルそのもの（リンクをたどらない）で、実行の印が要る。
        for path in self.caps.setuid.iter().chain(&self.caps.setgid) {
            match tree.get(path).map(|e| &e.kind) {
                Some(TreeEntryKind::File {
                    executable: true, ..
                }) => {}
                Some(TreeEntryKind::File { .. }) => {
                    return Err(Error::TreeEntryNotExecutable { path: path.clone() });
                }
                Some(_) => return Err(Error::TreeEntryNotFile { path: path.clone() }),
                None => return Err(Error::TreeEntryMissing { path: path.clone() }),
            }
        }
        for decl in &self.setup.dirs {
            if let Some(entry) = tree.get(&decl.path)
                && entry.kind != TreeEntryKind::Directory
            {
                return Err(conflict(
                    "[[dir]] のパスが木の中でフォルダーでない",
                    decl.path.clone(),
                ));
            }
        }
        for decl in &self.setup.empty_files {
            if tree.get(&decl.path).is_some() {
                return Err(conflict(
                    "[[empty_file]] のパスが木の中にもうある",
                    decl.path.clone(),
                ));
            }
        }
        Ok(())
    }

    /// 正規の書き方。`tree` が無ければ書けない。
    pub fn to_canonical(&self) -> Result<String, Error> {
        let tree = self.tree.ok_or_else(|| Error::MissingKey {
            table: String::new(),
            key: "tree".to_string(),
        })?;
        let mut w = Writer::new();
        w.str("format", MANIFEST_FORMAT_V1);
        w.str("name", &self.name);
        w.str("version", &self.version);
        w.str("kind", self.kind.as_str());
        w.str("arch", self.arch.as_str());
        w.str("runtime", self.runtime.as_str());
        w.str("apply", self.apply.as_str());
        w.str("layout", self.layout.as_str());
        if let Some(provides) = self.provides {
            w.str("provides", provides.as_str());
        }
        if !self.replaces.is_empty() {
            w.str_array("replaces", &refs(&self.replaces));
        }
        if let Some(about) = &self.about {
            w.str("about", about);
        }
        if let Some(news) = &self.news {
            w.str("news", news);
        }
        w.str("tree", &tree.to_text());
        w.table("source");
        w.str("type", self.source.type_name());
        match &self.source {
            Source::Static { url, digest } => {
                w.str("url", url);
                w.str("digest", &digest.to_text());
            }
            Source::LocalDev { revision } => {
                if let Some(revision) = revision {
                    w.str("revision", revision);
                }
            }
            Source::Nix { url, store_path } => {
                w.str("url", url);
                w.str("store_path", store_path);
            }
            Source::Oci { reference } => w.str("reference", reference),
            Source::Deb {
                list,
                debs,
                exclude,
                clear_special_modes,
            } => {
                w.str("list", &list.to_text());
                w.str_array("debs", &refs(debs));
                if !exclude.is_empty() {
                    w.str_array("exclude", &refs(exclude));
                }
                if *clear_special_modes {
                    w.bool("clear_special_modes", true);
                }
            }
        }
        if !self.caps.is_empty() {
            w.table("caps");
            if self.caps.display {
                w.bool("display", true);
            }
            if !self.caps.fs.is_empty() {
                let texts: Vec<String> = self
                    .caps
                    .fs
                    .iter()
                    .map(|cap| format!("{}:{}", cap.scope.as_str(), cap.mode.as_str()))
                    .collect();
                w.str_array("fs", &refs(&texts));
            }
            if !self.caps.net.is_empty() {
                let texts: Vec<String> = self.caps.net.iter().map(NetCap::to_text).collect();
                w.str_array("net", &refs(&texts));
            }
            if !self.caps.setgid.is_empty() {
                w.str_array("setgid", &refs(&self.caps.setgid));
            }
            if !self.caps.setuid.is_empty() {
                w.str_array("setuid", &refs(&self.caps.setuid));
            }
        }
        if !self.setup.generate.is_empty() || !self.setup.readonly.is_empty() {
            w.table("setup");
            if !self.setup.generate.is_empty() {
                let names: Vec<&str> = self.setup.generate.iter().map(|g| g.as_str()).collect();
                w.str_array("generate", &names);
            }
            if !self.setup.readonly.is_empty() {
                w.str_array("readonly", &refs(&self.setup.readonly));
            }
        }
        if let Some(service) = &self.service {
            w.table("service");
            w.str("protocol", SERVICE_PROTOCOL_V1);
            w.u64("healthy_checkpoints", service.healthy_checkpoints.into());
            w.u64("trial_secs", service.trial_secs.into());
            w.u64("progress_secs", service.progress_secs.into());
            if service.one_way {
                w.bool("one_way", true);
            }
        }
        if let Some(supervisor) = &self.supervisor {
            w.table("supervisor");
            w.str("state", SUPERVISOR_STATE_V1);
            w.u64("healthy_secs", supervisor.healthy_secs.into());
        }
        for entry in &self.entries {
            w.array_table("entry");
            w.str("path", &entry.path);
            if let Some(command) = &entry.command {
                w.str("command", command);
            }
            if let Some(app) = &entry.app {
                w.str("app", app);
            }
            if let Some(icon) = &entry.icon {
                w.str("icon", icon);
            }
        }
        for user in &self.setup.users {
            w.array_table("user");
            w.str("name", &user.name);
            w.u64("uid", u64::from(user.uid));
            w.u64("gid", u64::from(user.gid));
            if !user.gecos.is_empty() {
                w.str("gecos", &user.gecos);
            }
            w.str("home", &user.home);
            w.str("shell", &user.shell);
        }
        for group in &self.setup.groups {
            w.array_table("group");
            w.str("name", &group.name);
            w.u64("gid", u64::from(group.gid));
            if !group.members.is_empty() {
                w.str_array("members", &refs(&group.members));
            }
        }
        for (table, decls) in [
            ("dir", &self.setup.dirs),
            ("empty_file", &self.setup.empty_files),
        ] {
            for decl in decls {
                w.array_table(table);
                w.str("path", &decl.path);
                w.str("mode", &mode_text(decl.mode));
            }
        }
        Ok(w.finish())
    }

    /// パッケージの ID（正規の書き方の SHA-256）。
    pub fn package_id(&self) -> Result<Sha256Digest, Error> {
        Ok(Sha256Digest::of(self.to_canonical()?.as_bytes()))
    }
}

fn refs(items: &[String]) -> Vec<&str> {
    items.iter().map(String::as_str).collect()
}

fn parse_source(mut reader: TableReader<'_>) -> Result<Source, Error> {
    let kind = reader.str("type")?;
    let source = match kind {
        "static" => {
            let url = reader.str("url")?;
            if !names::https_url_ok(url) {
                return Err(reader.invalid("url", "https:// で始まり、空白と制御文字なし"));
            }
            let digest = Sha256Digest::parse_text(reader.str("digest")?)
                .ok_or_else(|| reader.invalid("digest", "`sha256:` と小文字の 16 進 64 文字"))?;
            Source::Static {
                url: url.to_string(),
                digest,
            }
        }
        "local-dev" => {
            let revision = reader.opt_str("revision")?;
            if let Some(revision) = revision
                && !names::revision_ok(revision)
            {
                return Err(reader.invalid("revision", "英数字と `. _ / -` で 128 文字まで"));
            }
            Source::LocalDev {
                revision: revision.map(str::to_string),
            }
        }
        "nix" => {
            let url = reader.str("url")?;
            if !names::https_url_ok(url) {
                return Err(reader.invalid("url", "https:// で始まり、空白と制御文字なし"));
            }
            let store_path = reader.str("store_path")?;
            let valid_store_path = store_path
                .strip_prefix("/nix/store/")
                .is_some_and(|rest| !rest.is_empty() && !rest.contains('/'))
                && names::revision_ok(store_path.trim_start_matches('/'));
            if !valid_store_path {
                return Err(reader.invalid("store_path", "/nix/store/<ハッシュ>-<名前>"));
            }
            Source::Nix {
                url: url.to_string(),
                store_path: store_path.to_string(),
            }
        }
        "oci" => {
            let reference = reader.str("reference")?;
            let pinned = reference
                .rsplit_once("@sha256:")
                .is_some_and(|(name, hex)| {
                    !name.is_empty()
                        && !name.chars().any(|c| c.is_whitespace() || (c as u32) < 0x20)
                        && Sha256Digest::parse_hex(hex).is_some()
                });
            if !pinned {
                return Err(reader.invalid("reference", "<名前>@sha256:<16 進 64 文字>"));
            }
            Source::Oci {
                reference: reference.to_string(),
            }
        }
        "deb" => {
            let list = Sha256Digest::parse_text(reader.str("list")?)
                .ok_or_else(|| reader.invalid("list", "`sha256:` と小文字の 16 進 64 文字"))?;
            let debs: Vec<String> = reader
                .opt_str_array("debs")?
                .ok_or_else(|| reader.missing("debs"))?
                .into_iter()
                .map(str::to_string)
                .collect();
            if debs.is_empty() || !debs.iter().all(|d| deb_name_ok(d)) {
                return Err(reader.invalid("debs", "Debian のパッケージの名前を 1 つ以上"));
            }
            let exclude: Vec<String> = reader
                .opt_str_array("exclude")?
                .unwrap_or_default()
                .into_iter()
                .map(str::to_string)
                .collect();
            if exclude
                .iter()
                .any(|p| names::tree_path_problem(p).is_some())
            {
                return Err(reader.invalid("exclude", "木の中の相対パス"));
            }
            let clear_special_modes = reader.opt_bool("clear_special_modes")?.unwrap_or(false);
            Source::Deb {
                list,
                debs: sorted_unique(debs, "source.debs のパッケージ")?,
                exclude: sorted_unique(exclude, "source.exclude のパス")?,
                clear_special_modes,
            }
        }
        _ => {
            return Err(reader.invalid("type", "static / local-dev / nix / oci / deb のどれか"));
        }
    };
    reader.finish()?;
    Ok(source)
}

fn parse_caps(mut reader: TableReader<'_>) -> Result<Caps, Error> {
    let display = reader.opt_bool("display")?.unwrap_or(false);
    let mut fs = Vec::new();
    for text in reader.opt_str_array("fs")?.unwrap_or_default() {
        let cap = FsCap::parse(&text)
            .ok_or_else(|| reader.invalid("fs", "\"<home|work|tmp>:<ro|rw>\""))?;
        if fs.iter().any(|seen: &FsCap| seen.scope == cap.scope) {
            return Err(Error::Duplicate {
                what: "caps.fs の範囲",
                value: cap.scope.as_str().to_string(),
            });
        }
        fs.push(cap);
    }
    fs.sort();
    let mut net = Vec::new();
    for text in reader.opt_str_array("net")?.unwrap_or_default() {
        let cap = text
            .rsplit_once(':')
            .and_then(|(host, port)| {
                let port_ok = !port.is_empty()
                    && port.bytes().all(|b| b.is_ascii_digit())
                    && !(port.len() > 1 && port.starts_with('0'));
                let port: u16 = if port_ok {
                    port.parse().ok()?
                } else {
                    return None;
                };
                (port != 0 && names::net_host_ok(host)).then(|| NetCap {
                    host: host.to_string(),
                    port,
                })
            })
            .ok_or_else(|| reader.invalid("net", "\"<小文字の DNS 名か *>:<1〜65535>\""))?;
        if net.contains(&cap) {
            return Err(Error::Duplicate {
                what: "caps.net の接続先",
                value: cap.to_text(),
            });
        }
        net.push(cap);
    }
    net.sort();
    let collect = |items: Option<Vec<&str>>| -> Vec<String> {
        items
            .unwrap_or_default()
            .into_iter()
            .map(str::to_string)
            .collect()
    };
    let setuid = sorted_unique(
        collect(reader.opt_str_array("setuid")?),
        "caps.setuid のパス",
    )?;
    let setgid = sorted_unique(
        collect(reader.opt_str_array("setgid")?),
        "caps.setgid のパス",
    )?;
    reader.finish()?;
    Ok(Caps {
        display,
        fs,
        net,
        setuid,
        setgid,
    })
}

fn parse_service(mut reader: TableReader<'_>) -> Result<Service, Error> {
    if reader.str("protocol")? != SERVICE_PROTOCOL_V1 {
        return Err(reader.invalid("protocol", "今は kagiroi.service.v1 だけ"));
    }
    let mut number = |key: &str| -> Result<u32, Error> {
        let value = reader.u64(key)?;
        u32::try_from(value).map_err(|_| reader.invalid(key, "1 から上限まで"))
    };
    let healthy_checkpoints = number("healthy_checkpoints")?;
    let trial_secs = number("trial_secs")?;
    let progress_secs = number("progress_secs")?;
    let one_way = reader.opt_bool("one_way")?.unwrap_or(false);
    reader.finish()?;
    Ok(Service {
        healthy_checkpoints,
        trial_secs,
        progress_secs,
        one_way,
    })
}

fn parse_supervisor(mut reader: TableReader<'_>) -> Result<Supervisor, Error> {
    if reader.str("state")? != SUPERVISOR_STATE_V1 {
        return Err(reader.invalid("state", "今は kagiroi.live_swap.supervisor_state.v1 だけ"));
    }
    let value = reader.u64("healthy_secs")?;
    let healthy_secs =
        u32::try_from(value).map_err(|_| reader.invalid("healthy_secs", "1 から上限まで"))?;
    reader.finish()?;
    Ok(Supervisor { healthy_secs })
}

fn parse_setup(doc: &Document) -> Result<Setup, Error> {
    let mut setup = Setup::default();
    if let Some(table) = doc.table("setup") {
        let mut reader = TableReader::new("setup", table);
        for text in reader.opt_str_array("generate")?.unwrap_or_default() {
            let generator = Generator::parse(text)
                .ok_or_else(|| reader.invalid("generate", "知らない生成の名前"))?;
            if setup.generate.contains(&generator) {
                return Err(Error::Duplicate {
                    what: "setup.generate",
                    value: text.to_string(),
                });
            }
            setup.generate.push(generator);
        }
        setup.generate.sort();
        let readonly: Vec<String> = reader
            .opt_str_array("readonly")?
            .unwrap_or_default()
            .into_iter()
            .map(str::to_string)
            .collect();
        if readonly
            .iter()
            .any(|p| names::tree_path_problem(p).is_some())
        {
            return Err(reader.invalid("readonly", "木の中の相対パス"));
        }
        setup.readonly = sorted_unique(readonly, "setup.readonly のパス")?;
        reader.finish()?;
    }
    let id = |reader: &mut TableReader<'_>, key: &str| -> Result<u32, Error> {
        let value = reader.u64(key)?;
        u32::try_from(value)
            .ok()
            .filter(|v| *v <= 0x7fff_ffff)
            .ok_or_else(|| reader.invalid(key, "0〜2147483647"))
    };
    for table in doc.array_table("user") {
        let mut reader = TableReader::new("user", table);
        let user = UserDecl {
            name: reader.str("name")?.to_string(),
            uid: id(&mut reader, "uid")?,
            gid: id(&mut reader, "gid")?,
            gecos: reader.opt_str("gecos")?.unwrap_or("").to_string(),
            home: reader.str("home")?.to_string(),
            shell: reader.str("shell")?.to_string(),
        };
        reader.finish()?;
        setup.users.push(user);
    }
    setup.users.sort_by(|a, b| a.name.cmp(&b.name));
    for table in doc.array_table("group") {
        let mut reader = TableReader::new("group", table);
        let name = reader.str("name")?.to_string();
        let gid = id(&mut reader, "gid")?;
        let members: Vec<String> = reader
            .opt_str_array("members")?
            .unwrap_or_default()
            .into_iter()
            .map(str::to_string)
            .collect();
        reader.finish()?;
        setup.groups.push(GroupDecl {
            name,
            gid,
            members: sorted_unique(members, "グループの利用者")?,
        });
    }
    setup.groups.sort_by(|a, b| a.name.cmp(&b.name));
    for (table_name, max, target) in [
        ("dir", MAX_DIR_MODE, &mut setup.dirs),
        ("empty_file", MAX_FILE_MODE, &mut setup.empty_files),
    ] {
        for table in doc.array_table(table_name) {
            let mut reader = TableReader::new(table_name, table);
            let path = reader.str("path")?.to_string();
            let mode_text = reader.str("mode")?;
            let mode = parse_mode(mode_text, max).ok_or_else(|| {
                reader.invalid("mode", "8 進の 3〜4 桁（setuid・setgid は書けない）")
            })?;
            reader.finish()?;
            target.push(ModeDecl { path, mode });
        }
        target.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
    }
    Ok(setup)
}
