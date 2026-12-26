//! `kagiroi-pkg`: Kagiroi のパッケージのホスト側の道具。
//!
//! 例:
//!
//! ```text
//! kagiroi-pkg pack --manifest hello.toml --from-file out/hello_world.kex --as bin/hello_world.kex --out out/pkg/hello.kpkg
//! kagiroi-pkg deb-list make --packages-txt dist/compat/rootfs.packages.txt --deb-cache dist/compat/deb-cache --name base-bookworm-arm64 --out out/pkg/base.debs
//! kagiroi-pkg pack --manifest libnss3.toml --deb-list out/pkg/base.debs --deb-dir dist/compat/deb-cache --out out/pkg/libnss3.kpkg
//! kagiroi-pkg store init --store out/pkg/store --arch aarch64 --system out/pkg/libnss3.kpkg --user out/pkg/hello.kpkg
//! kagiroi-pkg store root --store out/pkg/store --out out/pkg/root.tar
//! kagiroi-pkg store rollback --store out/pkg/store --profile user
//! kagiroi-pkg store verify --store out/pkg/store
//! ```
//!
//! 結果は JSON で標準出力に出す。どれもホスト側の開発用の診断で、受け入れの根拠にはしない。
use anyhow::Result;
use clap::{ArgGroup, Parser, Subcommand, ValueEnum};
use kagiroi_pkg_format::host_note::{HostNote, HostWork};
use kagiroi_pkg_format::setup::Generator;
use kagiroi_pkg_format::{Arch, Profile};
use kagiroi_pkg_tool::compose::{
    BROKER_ROOTFS_LIMIT, ComposeOptions, PrefixPlacement, compose_rootfs,
};
use kagiroi_pkg_tool::deb::read_control;
use kagiroi_pkg_tool::deb_lists::{
    make_from_packages_txt, read_list_dir, read_resolution, write_list_dir, write_resolved_list_dir,
};
use kagiroi_pkg_tool::debian::{
    ARCHIVE_KEY_FINGERPRINT, Curl, DEBIAN_MIRROR, DebFetchOptions, Gpgv, IndexOptions, fetch_debs,
    fetch_index, list_from_index, read_verified_index,
};
use kagiroi_pkg_tool::dev_key::KeyChoice;
use kagiroi_pkg_tool::disk::create_disk;
use kagiroi_pkg_tool::error::error_code;
use kagiroi_pkg_tool::gate::{attest, store_gate};
use kagiroi_pkg_tool::image::{
    ImageAt, build_image, build_image_on_disk, follow_image, list_image, note_image,
    read_image_path, stage_image, switch_image, tidy_image, update_image, verify_image,
    withdraw_image,
};
use kagiroi_pkg_tool::pack::{self, Input};
use kagiroi_pkg_tool::root::export_root;
use kagiroi_pkg_tool::store::{Store, TRUSTED_KEYS};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "kagiroi-pkg",
    about = "Kagiroi のパッケージと置き場（ホスト側）"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, ValueEnum)]
enum KeyArg {
    /// パッケージ専用の開発鍵（ML-DSA-87）
    Dev,
    /// 署名しない（アプリとデータだけ）
    None,
}

impl From<KeyArg> for KeyChoice {
    fn from(value: KeyArg) -> Self {
        match value {
            KeyArg::Dev => KeyChoice::Dev,
            KeyArg::None => KeyChoice::None,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum ArchArg {
    Aarch64,
    #[value(name = "x86_64")]
    X86_64,
}

#[derive(Clone, Copy, ValueEnum)]
enum PlacementArg {
    /// rootfs の中に置く（/opt/kagiroi/pkg/<名前>/ と /usr/local/bin/<command>）
    Rootfs,
    /// rootfs には置かず、置き場のディスクに残す（rootfs には置き方の記録とリンクだけ）
    StoreDisk,
}

impl From<PlacementArg> for PrefixPlacement {
    fn from(value: PlacementArg) -> Self {
        match value {
            PlacementArg::Rootfs => PrefixPlacement::Rootfs,
            PlacementArg::StoreDisk => PrefixPlacement::StoreDisk,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum ProfileArg {
    System,
    User,
}

impl From<ProfileArg> for Profile {
    fn from(value: ProfileArg) -> Self {
        match value {
            ProfileArg::System => Profile::System,
            ProfileArg::User => Profile::User,
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// 手元のフォルダー・tar・単体のファイル・.deb からパッケージを作る
    #[command(group(ArgGroup::new("input").required(true).args(["from_dir", "from_tar", "from_file", "deb_list"])))]
    Pack {
        /// 人が書いた説明書き（kagiroi-package-v1）
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        from_dir: Option<PathBuf>,
        /// tar か tar.gz
        #[arg(long)]
        from_tar: Option<PathBuf>,
        /// tar の全部の項目から外す先頭のフォルダー（npm の tar の package など）
        #[arg(long, requires = "from_tar")]
        strip_prefix: Option<String>,
        /// 単体のファイル（--as で木の中のパスを決める）
        #[arg(long, requires = "as_path")]
        from_file: Option<PathBuf>,
        #[arg(long = "as", requires = "from_file")]
        as_path: Option<String>,
        /// 単体のファイルに実行の印を付ける（取得したままのファイル向け）
        #[arg(long, requires = "from_file")]
        exec: bool,
        /// 署名した固定の一覧のフォルダー（source.type = "deb"）
        #[arg(long, requires = "deb_dir")]
        deb_list: Option<PathBuf>,
        /// .deb を置いたフォルダー
        #[arg(long, requires = "deb_list")]
        deb_dir: Option<PathBuf>,
        /// 出力するパッケージのフォルダー（まだ無い場所）
        #[arg(long)]
        out: PathBuf,
        #[arg(long, value_enum, default_value = "dev")]
        key: KeyArg,
    },
    /// パッケージのフォルダーを確かめる
    VerifyPackage { dir: PathBuf },
    /// Debian のパッケージの固定した一覧
    DebList {
        #[command(subcommand)]
        command: DebListCommand,
    },
    /// .deb の control と、実行しない maintainer script を見る
    DebInspect { file: PathBuf },
    /// 置き場
    Store {
        #[command(subcommand)]
        command: StoreCommand,
    },
    /// 互換用の rootfs
    Rootfs {
        #[command(subcommand)]
        command: RootfsCommand,
    },
    /// 関門の記録（agent-kit の gate-records.jsonl）をパッケージごとの要約にまとめ、署名する
    Gate {
        #[command(subcommand)]
        command: GateCommand,
    },
    /// デスクトップのディスク（xtask の --desktop-disk）
    Disk {
        #[command(subcommand)]
        command: DiskCommand,
    },
    /// 置き場のディスクの像（kagiroi-pkg-store-image-v1）
    Image {
        #[command(subcommand)]
        command: ImageCommand,
    },
    /// shared-mime-info の XML から MIME の索引のテキストのファイルを作る（mime-database の生成と同じ）
    MimeGenerate {
        /// packages/*.xml のあるフォルダー
        #[arg(long)]
        packages: PathBuf,
        /// 出力のフォルダー（まだ無い場所）
        #[arg(long)]
        out: PathBuf,
    },
    /// Debian の公式のミラーから取りに行く（ネットワークに出るのはここだけ）
    Fetch {
        #[command(subcommand)]
        command: FetchCommand,
    },
    /// 動いているデスクトップ本体に、開いている物をそのままに入れる新しいコード
    LiveCore {
        #[command(subcommand)]
        command: LiveCoreCommand,
    },
}

#[derive(Subcommand)]
enum LiveCoreCommand {
    /// 新しい版を結ぶためのリンカーの指定を書く
    Script {
        /// 起動した版の ELF
        #[arg(long)]
        base: PathBuf,
        /// 新しいコードを置く番地（16 進）
        #[arg(long, value_parser = address)]
        slot: u64,
        /// 新しいコードの側に置く静的変数の名前（1 行に 1 つ）。pack の答えの moved
        #[arg(long)]
        moved: Option<PathBuf>,
        #[arg(long)]
        out: PathBuf,
    },
    /// 起動した版のデータで続けられるか確かめて、1 つのファイルにまとめる
    Pack {
        /// 起動した版の ELF
        #[arg(long)]
        base: PathBuf,
        /// script の指定で結んだ新しい版の ELF
        #[arg(long)]
        live: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// カーネルの新しい版を結ぶためのリンカーの指定を書く
    KernelScript {
        /// 起動したカーネルの ELF
        #[arg(long)]
        base: PathBuf,
        /// 新しいコードを置く場所の番号
        #[arg(long)]
        slot: usize,
        #[arg(long)]
        out: PathBuf,
    },
    /// カーネルのデータをそのまま使えるか確かめて、署名前の 1 つのファイルにまとめる
    KernelPack {
        /// 起動したカーネルの ELF
        #[arg(long)]
        base: PathBuf,
        /// kernel-script の指定で結んだ新しいカーネルの ELF
        #[arg(long)]
        live: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
}

fn address(text: &str) -> Result<u64, String> {
    u64::from_str_radix(text.trim_start_matches("0x"), 16).map_err(|why| why.to_string())
}

/// 像の場所: 像のファイルか、デスクトップのディスクの中の置き場の範囲。
#[derive(clap::Args)]
#[group(required = true, multiple = false)]
struct ImageArg {
    /// 像のファイル
    #[arg(long)]
    image: Option<PathBuf>,
    /// デスクトップのディスク（/home の範囲の後ろの置き場の範囲を使う）
    #[arg(long)]
    disk: Option<PathBuf>,
}

impl ImageArg {
    fn at(&self) -> anyhow::Result<ImageAt> {
        match (&self.image, &self.disk) {
            (Some(image), None) => Ok(ImageAt::file(image)),
            (None, Some(disk)) => ImageAt::disk(disk),
            _ => unreachable!("clap group"),
        }
    }
}

#[derive(Subcommand)]
enum ImageCommand {
    /// 置き場の全部の世代とパッケージから像を作る（中身に合わせた大きさ）
    #[command(group(ArgGroup::new("target").required(true).args(["out", "disk"])))]
    Build {
        #[arg(long)]
        store: PathBuf,
        /// 出力する像のファイル（まだ無い場所）
        #[arg(long)]
        out: Option<PathBuf>,
        /// デスクトップのディスクの置き場の範囲に作る（範囲にまだ像が無いこと。ディスクは伸ばす）
        #[arg(long)]
        disk: Option<PathBuf>,
    },
    /// 置き場に増えたものを像の後ろに書き足し、今の世代を置き場に合わせる
    Update {
        #[arg(long)]
        store: PathBuf,
        #[command(flatten)]
        at: ImageArg,
    },
    /// 置き場に増えたものを像の後ろに置き、次の枠を提案として置く（枠は書き換えない。ゲストの pkg add が入れる）
    Stage {
        #[arg(long)]
        store: PathBuf,
        #[command(flatten)]
        at: ImageArg,
    },
    /// 置き場をディスクに合わせる（今の世代を同じにし、ディスクに無い世代と、その中身を置き場から消す）
    Follow {
        #[arg(long)]
        store: PathBuf,
        #[command(flatten)]
        at: ImageArg,
    },
    /// 世代が --keep の 2 倍を超えていたら、新しい --keep 個と、今の世代と、その一つ前だけを残して、
    /// ディスクの像を作り直す（デスクトップが止まっているとき）
    Tidy {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        disk: PathBuf,
        #[arg(long, default_value_t = 24)]
        keep: usize,
    },
    /// まだ入っていない提案を取り下げる
    Withdraw {
        #[command(flatten)]
        at: ImageArg,
    },
    /// 動いているデスクトップに、いま作っている・作れなかったを知らせる（--work が無ければ消す）
    Note {
        #[command(flatten)]
        at: ImageArg,
        /// making か failed
        #[arg(long, value_parser = |word: &str| HostWork::parse(word).ok_or("making か failed"), requires = "package")]
        work: Option<HostWork>,
        #[arg(long)]
        package: Option<String>,
        #[arg(long, default_value = "")]
        text: String,
        #[arg(long, default_value_t = 0)]
        beat: u32,
        /// 前に作ったときにかかった秒数
        #[arg(long, default_value_t = 0)]
        usual_secs: u16,
    },
    /// 像の今の世代を変える（見出しの枠の書き換えだけ）
    Switch {
        #[command(flatten)]
        at: ImageArg,
        #[arg(long, value_enum)]
        profile: ProfileArg,
        #[arg(long)]
        number: u64,
    },
    /// 像を全部確かめる
    Verify {
        #[command(flatten)]
        at: ImageArg,
    },
    /// 像の世代とパッケージを並べる
    List {
        #[command(flatten)]
        at: ImageArg,
    },
    /// /opt/kagiroi/pkg/<名前>/<パス> を今の世代で引き、ファイルを書き出す
    Read {
        #[command(flatten)]
        at: ImageArg,
        #[arg(long)]
        path: String,
        /// 出力のファイル（まだ無い場所）
        #[arg(long)]
        out: PathBuf,
    },
}

#[derive(Subcommand)]
enum GateCommand {
    /// パッケージ（.kpkg）の関門の記録の要約を作って署名し、out（まだ無いフォルダー）に置く
    Attest {
        /// agent-kit の kagiroi-host の gate-records.jsonl
        #[arg(long)]
        records: PathBuf,
        #[arg(long)]
        package: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// 要約を置き場に登録する（像に書くと索引の関門の表に入る）
    Store {
        #[arg(long)]
        store: PathBuf,
        /// attest の出力のフォルダー
        #[arg(long)]
        gate: PathBuf,
    },
}

#[derive(Subcommand)]
enum DiskCommand {
    /// デスクトップのディスク（/home の範囲つき、72 MiB）を作り、置き場があればその像を中に置く
    Create {
        /// 出力するディスク（まだ無い場所）
        #[arg(long)]
        out: PathBuf,
        /// 置く置き場（省けば置き場の範囲は空）
        #[arg(long)]
        store: Option<PathBuf>,
        /// 後ろに空けておく大きさ（ゲストの装置の大きさは起動のときに決まるので、動かしたまま書き足す分）
        #[arg(long, default_value_t = 1 << 30)]
        spare_bytes: u64,
    },
}

#[derive(Subcommand)]
enum FetchCommand {
    /// 署名された索引（archive key、InRelease、Packages.gz）を取りに行き、確かめて置く
    Index {
        /// 出力のフォルダー（無ければ作る）
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value = DEBIAN_MIRROR)]
        mirror: String,
        #[arg(long, default_value = "bookworm")]
        suite: String,
        #[arg(long, default_value = "main")]
        component: String,
        #[arg(long, default_value = "arm64")]
        arch: String,
        /// 手元の Debian 12 の archive key（あれば取りに行かない）
        #[arg(long)]
        archive_key: Option<PathBuf>,
        /// 何にも接続せず、接続する URL と確かめ方を並べる
        #[arg(long)]
        dry_run: bool,
    },
    /// 署名した一覧（deb-list from-index）の .deb を取りに行き、確かめて debs/ に置く
    Debs {
        #[arg(long)]
        list: PathBuf,
        /// 出力のフォルダー（.deb は debs/ の下）
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value = DEBIAN_MIRROR)]
        mirror: String,
        /// 何にも接続せず、接続する URL と期待する大きさ・SHA-256 を並べる
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum RootfsCommand {
    /// もとの rootfs（dist/compat）に、置き場の今の世代のパッケージを置いた新しい rootfs を組む
    Compose {
        #[arg(long)]
        store: PathBuf,
        /// もとの rootfs のフォルダー（rootfs.cpio と .sha256・packages.txt・inputs.json）
        #[arg(long)]
        base: PathBuf,
        /// 出力のフォルダー（まだ無い場所）。同じ 4 つのファイルを書く
        #[arg(long)]
        out: PathBuf,
        /// 出力の大きさの上限（既定は broker の 1536 MiB）
        #[arg(long, default_value_t = BROKER_ROOTFS_LIMIT)]
        max_bytes: u64,
        /// まだ行えない生成を、明示的に飛ばす（繰り返し可）。飛ばしたことは packages.txt に残る
        #[arg(long)]
        skip_generator: Vec<String>,
        /// prefix のパッケージの置き方
        #[arg(long, value_enum, default_value = "rootfs")]
        prefix_placement: PlacementArg,
        /// 組む system の世代の番号（既定は今の世代）
        #[arg(long)]
        system_generation: Option<u64>,
        /// 組む user の世代の番号（既定は今の世代）
        #[arg(long)]
        user_generation: Option<u64>,
        /// もとの rootfs の中身を使わず、置き場の世代だけから組む（--base は付属のファイルの書式に使う）
        #[arg(long)]
        store_only: bool,
        /// 土台とパッケージの両方から外すパスとその配下（繰り返し可）。指定は packages.txt に残る
        ///
        /// /usr/bin と ./usr/bin/ は同じ扱い。根や .. は指定できない。
        /// コマンドを外すと、その起動項目も外れる。
        #[arg(long)]
        omit: Vec<String>,
    },
}

fn parse_generators(names: &[String]) -> Result<Vec<Generator>> {
    names
        .iter()
        .map(|name| {
            Generator::parse(name).ok_or_else(|| anyhow::anyhow!("知らない生成の名前 `{name}`"))
        })
        .collect()
}

#[derive(Subcommand)]
enum DebListCommand {
    /// rootfs.packages.txt と手元の .deb から一覧を作り、署名する
    Make {
        #[arg(long)]
        packages_txt: PathBuf,
        #[arg(long)]
        deb_cache: PathBuf,
        #[arg(long)]
        name: String,
        /// この名前だけ（繰り返し可）。省くと全部
        #[arg(long)]
        only: Vec<String>,
        /// 出力する一覧のフォルダー（まだ無い場所）
        #[arg(long)]
        out: PathBuf,
        #[arg(long, value_enum, default_value = "dev")]
        key: KeyArg,
    },
    /// 取りに行った索引（fetch index）を手元で確かめ直し、頼んだ名前の一覧を作って署名する。
    /// ほかに要る依存は、一覧に足さずに報告（resolve.json）に分けて出す
    FromIndex {
        /// fetch index の出力のフォルダー
        #[arg(long)]
        index: PathBuf,
        #[arg(long, default_value = "bookworm")]
        suite: String,
        #[arg(long, default_value = "main")]
        component: String,
        #[arg(long, default_value = "arm64")]
        arch: String,
        /// 手元の archive key（既定は索引のフォルダーの keys/archive-key-12.asc）
        #[arg(long)]
        archive_key: Option<PathBuf>,
        /// もう入っているパッケージの記録（rootfs.packages.txt。繰り返し可）
        #[arg(long)]
        present: Vec<PathBuf>,
        /// 一覧に入れる名前（繰り返し可）
        #[arg(long, required = true)]
        only: Vec<String>,
        #[arg(long)]
        name: String,
        /// 出力する一覧のフォルダー（まだ無い場所）
        #[arg(long)]
        out: PathBuf,
        #[arg(long, value_enum, default_value = "dev")]
        key: KeyArg,
    },
    /// 一覧のフォルダーの署名を確かめる
    Verify { dir: PathBuf },
}

#[derive(Subcommand)]
enum StoreCommand {
    /// 置き場を作り、system と user の世代 1 を作る
    Init {
        #[arg(long)]
        store: PathBuf,
        #[arg(long, value_enum, default_value = "aarch64")]
        arch: ArchArg,
        /// system の世代 1 に入れるパッケージ
        #[arg(long)]
        system: Vec<PathBuf>,
        /// user の世代 1 に入れるパッケージ
        #[arg(long)]
        user: Vec<PathBuf>,
    },
    /// パッケージを入れて世代を進める（同じ名前は置き換える）
    Add {
        #[arg(long)]
        store: PathBuf,
        #[arg(long, value_enum, default_value = "user")]
        profile: ProfileArg,
        /// 同じ世代で除くパッケージの名前
        #[arg(long)]
        remove: Vec<String>,
        #[arg(required_unless_present = "remove")]
        packages: Vec<PathBuf>,
    },
    /// パッケージを除いて世代を進める
    Remove {
        #[arg(long)]
        store: PathBuf,
        #[arg(long, value_enum, default_value = "user")]
        profile: ProfileArg,
        #[arg(required = true)]
        names: Vec<String>,
    },
    /// 棚に並ぶものを、渡したパッケージにする
    Shelve {
        #[arg(long)]
        store: PathBuf,
        packages: Vec<PathBuf>,
    },
    /// 今の世代の前の世代に戻す
    Rollback {
        #[arg(long)]
        store: PathBuf,
        #[arg(long, value_enum, default_value = "user")]
        profile: ProfileArg,
    },
    /// 番号を指定して今の世代を変える
    Switch {
        #[arg(long)]
        store: PathBuf,
        #[arg(long, value_enum, default_value = "user")]
        profile: ProfileArg,
        #[arg(long)]
        number: u64,
    },
    /// 今の世代の中身
    List {
        #[arg(long)]
        store: PathBuf,
        #[arg(long, value_enum, default_value = "user")]
        profile: ProfileArg,
    },
    /// 世代の一覧
    Generations {
        #[arg(long)]
        store: PathBuf,
        /// 省けば system と user の両方
        #[arg(long, value_enum)]
        profile: Option<ProfileArg>,
    },
    /// 置き場の全部（中身のハッシュ、署名、世代のつながり、重ね合わせ）を確かめる
    Verify {
        #[arg(long)]
        store: PathBuf,
    },
    /// 今の世代の fhs のパッケージを重ねた Linux の根を tar に書き出す
    Root {
        #[arg(long)]
        store: PathBuf,
        /// 出力する tar（まだ無い場所）
        #[arg(long)]
        out: PathBuf,
        /// まだ行えない生成を、明示的に飛ばす（繰り返し可）
        #[arg(long)]
        skip_generator: Vec<String>,
    },
}

fn live_core(command: LiveCoreCommand) -> Result<serde_json::Value> {
    use kagiroi_pkg_tool::live_core;
    match command {
        LiveCoreCommand::Script {
            base,
            slot,
            moved,
            out,
        } => {
            let moved = match moved {
                Some(path) => std::fs::read_to_string(path)?,
                None => String::new(),
            };
            let moved: Vec<String> = moved.lines().map(str::to_owned).collect();
            std::fs::write(&out, live_core::desktop::script(&base, slot, &moved)?)?;
            Ok(json!({ "ok": true, "script": out, "slot": format!("{slot:#x}") }))
        }
        LiveCoreCommand::Pack { base, live, out } => {
            match live_core::desktop::pack(&base, &live)? {
                live_core::desktop::Packed::Done(report) => live_core_packed(report, &out),
                live_core::desktop::Packed::Again(moved) => {
                    Ok(json!({ "ok": true, "file": null, "moved": moved }))
                }
            }
        }
        LiveCoreCommand::KernelScript { base, slot, out } => {
            std::fs::write(&out, live_core::kernel::script(&base, slot)?)?;
            Ok(json!({ "ok": true, "script": out, "slot": slot }))
        }
        LiveCoreCommand::KernelPack { base, live, out } => {
            live_core_packed(live_core::kernel::pack(&base, &live)?, &out)
        }
    }
}

fn live_core_packed(
    report: kagiroi_pkg_tool::live_core::Report,
    out: &Path,
) -> Result<serde_json::Value> {
    std::fs::write(out, &report.bytes)?;
    Ok(json!({
        "ok": true,
        "file": out,
        "bytes": report.bytes.len(),
        "kept_statics": report.kept,
        "new_statics": report.new,
        "compared_types": report.types,
        "words": report.words,
        "untold": report.untold,
        "lost": report.lost,
        "reshaped": report.reshaped,
        "news": report.news,
    }))
}

fn run(command: Command) -> Result<serde_json::Value> {
    match command {
        Command::LiveCore { command } => live_core(command),
        Command::Pack {
            manifest,
            from_dir,
            from_tar,
            strip_prefix,
            from_file,
            as_path,
            exec,
            deb_list,
            deb_dir,
            out,
            key,
        } => {
            let input = match (from_dir, from_tar, from_file, as_path, deb_list, deb_dir) {
                (Some(dir), None, None, None, None, None) => Input::Dir(dir),
                (None, Some(path), None, None, None, None) => Input::Tar { path, strip_prefix },
                (None, None, Some(path), Some(as_path), None, None) => Input::File {
                    path,
                    as_path,
                    executable: exec,
                },
                (None, None, None, None, Some(list), Some(deb_dir)) => Input::Deb { list, deb_dir },
                _ => anyhow::bail!(
                    "入力は --from-dir、--from-tar、--from-file --as、--deb-list --deb-dir のどれか 1 つ"
                ),
            };
            Ok(pack::pack(&manifest, &input, &out, key.into())?.report(&out))
        }
        Command::VerifyPackage { dir } => Ok(pack::read_package(&dir, TRUSTED_KEYS)?.report(&dir)),
        Command::DebList { command } => match command {
            DebListCommand::Make {
                packages_txt,
                deb_cache,
                name,
                only,
                out,
                key,
            } => {
                let list = make_from_packages_txt(&packages_txt, &deb_cache, &name, &only)?;
                write_list_dir(&list, &out, key.into())?;
                Ok(json!({
                    "schema": "kagiroi.pkg.deb_list_make.v1",
                    "out": out.display().to_string(),
                    "id": list.id().to_text(),
                    "debs": list.debs.len(),
                    "suite": list.suite,
                    "arch": list.arch,
                    "origin": list.origin,
                    "role": "diagnostic_fallback",
                    "acceptance_eligible": false,
                    "release_proof": false,
                }))
            }
            DebListCommand::FromIndex {
                index,
                suite,
                component,
                arch,
                archive_key,
                present,
                only,
                name,
                out,
                key,
            } => {
                let gpgv = Gpgv::find(ARCHIVE_KEY_FINGERPRINT)?;
                let verified = read_verified_index(
                    &index,
                    &suite,
                    &component,
                    &arch,
                    archive_key.as_deref(),
                    &gpgv,
                )?;
                let (list, mut report) = list_from_index(&verified, &present, &only, &name)?;
                write_resolved_list_dir(&list, &out, key.into(), &report)?;
                report["out"] = json!(out.display().to_string());
                report["id"] = json!(list.id().to_text());
                Ok(report)
            }
            DebListCommand::Verify { dir } => {
                let list = read_list_dir(&dir, TRUSTED_KEYS)?;
                Ok(json!({
                    "schema": "kagiroi.pkg.deb_list_verify.v1",
                    "id": list.id().to_text(),
                    "name": list.name,
                    "debs": list.debs.len(),
                    "status": "ok",
                }))
            }
        },
        Command::DebInspect { file } => {
            let control = read_control(&file)?;
            Ok(json!({
                "schema": "kagiroi.pkg.deb_inspect.v1",
                "package": control.package,
                "version": control.version,
                "architecture": control.architecture,
                "maintainer_scripts_not_run": control.scripts,
                "conffiles": control.conffiles,
            }))
        }
        Command::Store { command } => match command {
            StoreCommand::Init {
                store,
                arch,
                system,
                user,
            } => {
                let arch = match arch {
                    ArchArg::Aarch64 => Arch::Aarch64,
                    ArchArg::X86_64 => Arch::X86_64,
                };
                Store::init(&store, arch, &system, &user)
            }
            StoreCommand::Add {
                store,
                profile,
                remove,
                packages,
            } => Ok(Store::open(&store)?
                .commit(profile.into(), &packages, &remove)?
                .to_json("add")),
            StoreCommand::Remove {
                store,
                profile,
                names,
            } => Ok(Store::open(&store)?
                .commit(profile.into(), &[], &names)?
                .to_json("remove")),
            StoreCommand::Shelve { store, packages } => Store::open(&store)?.shelve(&packages),
            StoreCommand::Rollback { store, profile } => Ok(Store::open(&store)?
                .rollback(profile.into())?
                .to_json("rollback")),
            StoreCommand::Switch {
                store,
                profile,
                number,
            } => Ok(Store::open(&store)?
                .switch(profile.into(), number)?
                .to_json("switch")),
            StoreCommand::List { store, profile } => Store::open(&store)?.list(profile.into()),
            StoreCommand::Generations { store, profile } => {
                let store = Store::open(&store)?;
                match profile {
                    Some(profile) => store.generations(profile.into()),
                    None => Ok(json!({
                        "schema": "kagiroi.pkg.store_generations_all.v1",
                        "system": store.generations(Profile::System)?,
                        "user": store.generations(Profile::User)?,
                    })),
                }
            }
            StoreCommand::Verify { store } => Store::open(&store)?.verify(),
            StoreCommand::Root {
                store,
                out,
                skip_generator,
            } => export_root(
                &Store::open(&store)?,
                &out,
                &parse_generators(&skip_generator)?,
            ),
        },
        Command::MimeGenerate { packages, out } => {
            let files = kagiroi_pkg_tool::mime::generate_directory(&packages, &out)?;
            Ok(json!({
                "schema": "kagiroi.pkg.mime_generate.v1",
                "out": out.display().to_string(),
                "files": files.iter().map(|(name, size)| json!({"name": name, "bytes": size})).collect::<Vec<_>>(),
                "not_generated": kagiroi_pkg_tool::mime::NOT_GENERATED,
                "role": "diagnostic_fallback",
                "acceptance_eligible": false,
                "release_proof": false,
            }))
        }
        Command::Image { command } => match command {
            ImageCommand::Build { store, out, disk } => match (out, disk) {
                (Some(out), None) => build_image(&Store::open(&store)?, &out),
                (None, Some(disk)) => build_image_on_disk(&Store::open(&store)?, &disk),
                _ => unreachable!("clap group"),
            },
            ImageCommand::Update { store, at } => update_image(&Store::open(&store)?, &at.at()?),
            ImageCommand::Stage { store, at } => stage_image(&Store::open(&store)?, &at.at()?),
            ImageCommand::Follow { store, at } => follow_image(&Store::open(&store)?, &at.at()?),
            ImageCommand::Tidy { store, disk, keep } => {
                tidy_image(&Store::open(&store)?, &disk, keep)
            }
            ImageCommand::Withdraw { at } => withdraw_image(&at.at()?),
            ImageCommand::Note {
                at,
                work,
                package,
                text,
                beat,
                usual_secs,
            } => {
                let note = work.zip(package).map(|(work, package)| HostNote {
                    work,
                    package,
                    text,
                    beat,
                    usual_secs,
                });
                note_image(&at.at()?, note.as_ref())
            }
            ImageCommand::Switch {
                at,
                profile,
                number,
            } => switch_image(&at.at()?, profile.into(), number),
            ImageCommand::Verify { at } => verify_image(&at.at()?, TRUSTED_KEYS),
            ImageCommand::List { at } => list_image(&at.at()?),
            ImageCommand::Read { at, path, out } => read_image_path(&at.at()?, &path, &out),
        },
        Command::Gate { command } => match command {
            GateCommand::Attest {
                records,
                package,
                out,
            } => attest(&records, &package, &out),
            GateCommand::Store { store, gate } => store_gate(&Store::open(&store)?, &gate),
        },
        Command::Disk { command } => match command {
            DiskCommand::Create {
                out,
                store,
                spare_bytes,
            } => match store {
                Some(store) => create_disk(&out, Some(&Store::open(&store)?), spare_bytes),
                None => create_disk(&out, None, spare_bytes),
            },
        },
        Command::Fetch { command } => match command {
            FetchCommand::Index {
                out,
                mirror,
                suite,
                component,
                arch,
                archive_key,
                dry_run,
            } => {
                let gpgv = Gpgv::find(ARCHIVE_KEY_FINGERPRINT)?;
                let options = IndexOptions {
                    mirror,
                    suite,
                    component,
                    arch,
                    out,
                    archive_key,
                    dry_run,
                };
                if dry_run {
                    fetch_index(&options, &NoFetch, &gpgv)
                } else {
                    fetch_index(&options, &Curl::find()?, &gpgv)
                }
            }
            FetchCommand::Debs {
                list,
                out,
                mirror,
                dry_run,
            } => {
                let deb_list = read_list_dir(&list, TRUSTED_KEYS)?;
                let resolve = read_resolution(&list)?;
                let options = DebFetchOptions {
                    mirror,
                    out,
                    dry_run,
                };
                if dry_run {
                    fetch_debs(&deb_list, resolve.as_ref(), &options, &NoFetch)
                } else {
                    fetch_debs(&deb_list, resolve.as_ref(), &options, &Curl::find()?)
                }
            }
        },
        Command::Rootfs { command } => match command {
            RootfsCommand::Compose {
                store,
                base,
                out,
                max_bytes,
                skip_generator,
                prefix_placement,
                system_generation,
                user_generation,
                store_only,
                omit,
            } => compose_rootfs(
                &Store::open(&store)?,
                &ComposeOptions {
                    base_dir: base,
                    out_dir: out,
                    max_bytes,
                    skip: parse_generators(&skip_generator)?,
                    prefix: prefix_placement.into(),
                    system_generation,
                    user_generation,
                    store_only,
                    omit,
                },
            ),
        },
    }
}

/// `--dry-run` で使う、接続しない取得（呼ばれたら誤り）。
struct NoFetch;

impl kagiroi_pkg_tool::debian::Fetcher for NoFetch {
    fn fetch(
        &self,
        url: &str,
        _dest: &std::path::Path,
        _max_bytes: u64,
        _allowed_hosts: &[String],
    ) -> Result<()> {
        anyhow::bail!("--dry-run なのに {url} に接続しようとした")
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli.command) {
        Ok(value) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&value).expect("json value")
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("kagiroi-pkg: {error:#}");
            let code = error_code(&error);
            if let Some(code) = code {
                eprintln!("code={code}");
            }
            let (status, next) = failure_kind(code);
            // 機械が読む形: 標準出力に 1 行の JSON。終了コードは種類ごと。
            println!(
                "{}",
                json!({
                    "schema": "kagiroi.pkg.error.v1",
                    "ok": false,
                    "code": code.unwrap_or("PKG_TOOL_INTERNAL"),
                    "message": format!("{error:#}"),
                    "next": next,
                    "exit": status,
                })
            );
            ExitCode::from(status)
        }
    }
}

/// 誤りの種類ごとの終了コードと、次に何をすればよいかの 1 行。
/// 2 入力の誤り、3 見つからない、4 照合の失敗、5 大きさ、1 道具の中の誤り（clap の使い方の誤りも 2）。
fn failure_kind(code: Option<&str>) -> (u8, &'static str) {
    let Some(code) = code else {
        return (1, "メッセージの原因（ファイル、許可）を直してもう一度流す");
    };
    match code {
        "PKG_TOOL_NOT_IN_GENERATION"
        | "PKG_TOOL_UNKNOWN_GENERATION"
        | "PKG_TOOL_OBJECT_MISSING"
        | "PKG_TOOL_DEB_MISSING"
        | "PKG_TOOL_DEB_NOT_IN_INDEX"
        | "PKG_NOT_IN_GENERATION"
        | "PKG_TREE_ENTRY_MISSING"
        | "PKG_GENERATION_UNKNOWN_PACKAGE" => (3, "list か generations で名前と番号を見直す"),
        "PKG_DIGEST_MISMATCH"
        | "PKG_SIGNATURE_MISSING"
        | "PKG_SIGNATURE_INVALID"
        | "PKG_SIGNATURE_KEY_NOT_TRUSTED"
        | "PKG_SIGNATURE_PACKAGE_MISMATCH"
        | "PKG_TOOL_CONTENT_CHANGED"
        | "PKG_TOOL_GATE_SUBJECT_MISMATCH"
        | "PKG_TOOL_OBJECT_SIZE_MISMATCH"
        | "PKG_IMAGE_FORMAT"
        | "PKG_IMAGE_READ"
        | "PKG_TOOL_READONLY_EXPORTS"
        | "PKG_TOOL_FETCH_MISMATCH"
        | "PKG_TOOL_INDEX_SIGNATURE"
        | "PKG_ENTRY_MAGIC" => (4, "入力か像を作り直し、verify で確かめる"),
        "PKG_TOOL_ROOTFS_TOO_LARGE" | "PKG_IMAGE_TOO_LARGE" => {
            (5, "--omit か --prefix-placement store-disk で小さくする")
        }
        _ => (
            2,
            "説明書きか引数を直す（message に当たらない決まりがある）",
        ),
    }
}
