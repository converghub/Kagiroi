#![recursion_limit = "1024"]

use anyhow::Result;
use clap::{ArgAction, Parser, Subcommand, ValueEnum};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

mod cmd;
mod env;
mod paths;
mod qemu;
mod storage;
mod util;

use crate::cmd::app::AppCommand;
use crate::cmd::autogenesis::{AutogenesisCommand, DevelopmentCycleArgs};
use crate::cmd::cache::CacheCommand;
use crate::cmd::dev_hotload::{DevHotloadCommand, DevHotloadService};
use crate::cmd::docs_audit::DocsCommand;
use crate::cmd::logs::LogsCommand;
use crate::cmd::mac_graphics_workload::MacGraphicsWorkloadCommand;
use crate::cmd::remote_ops::RemoteOpsCommand;
use crate::env::arch::TargetArch;
use crate::env::env_utils::ensure_local_cargo_home;

const DEFAULT_ARCH: TargetArch = if cfg!(target_os = "macos") && cfg!(target_arch = "aarch64") {
    TargetArch::Aarch64
} else {
    TargetArch::X86_64
};

#[derive(Parser)]
#[command(author, version, about, long_about = None)]
struct Cli {
    /// カーネル (kagiroi_kernel) に追加で有効化する Cargo features (カンマ区切り)
    #[arg(long, global = true, value_name = "FEATURES")]
    kernel_features: Option<String>,
    /// displayos に追加で有効化する Cargo features (カンマ区切り)
    #[arg(long, global = true, value_name = "FEATURES")]
    displayos_features: Option<String>,
    /// ビルド・実行対象のアーキテクチャ（x86_64 / aarch64）
    #[arg(long, global = true, value_enum, default_value_t = DEFAULT_ARCH)]
    arch: TargetArch,
    /// QEMU バイナリを明示指定（デフォルトは arch に応じた qemu-system-* を探索）
    #[arg(long, global = true, value_name = "PATH")]
    qemu_binary: Option<String>,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Clone, Debug, ValueEnum)]
enum TestLaneArg {
    Core,
    Service,
    Fullstack,
    #[value(alias = "semantic")]
    SemanticPr,
    SemanticNightly,
}

impl From<TestLaneArg> for cmd::build::TestLane {
    fn from(value: TestLaneArg) -> Self {
        match value {
            TestLaneArg::Core => cmd::build::TestLane::Core,
            TestLaneArg::Service => cmd::build::TestLane::Service,
            TestLaneArg::Fullstack => cmd::build::TestLane::Fullstack,
            TestLaneArg::SemanticPr => cmd::build::TestLane::SemanticPr,
            TestLaneArg::SemanticNightly => cmd::build::TestLane::SemanticNightly,
        }
    }
}

#[expect(
    clippy::large_enum_variant,
    reason = "clap top-level command variants keep parsed CLI ownership without boxing parser fields"
)]
#[derive(Subcommand)]
enum Commands {
    /// カーネルをビルドします
    BuildKernel {
        #[arg(short, long)]
        release: bool,
        /// ビルドキャッシュを使用
        #[arg(long)]
        cache: bool,
        /// 診断 build 専用: witness lock の待ちがこの counter tick を超えたら
        /// LockWaitBound 停止へ変換する（release/strict path では使わない）
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        lock_wait_bound_ticks: Option<u64>,
    },
    /// ユーザープログラムをビルドします
    BuildUserPrograms {
        #[arg(short, long)]
        release: bool,
        /// ビルドキャッシュを使用
        #[arg(long)]
        cache: bool,
    },
    /// Seal the fixed Linux boundary-policy checker and its current source inputs.
    BoundaryPolicyPrepare,
    /// すべてをビルドします
    BuildAll {
        /// Include the local Windows application in the AArch64 development image.
        #[arg(long, conflicts_with_all = ["release", "service_trial", "browser", "cache"])]
        windows_guest: bool,
        /// Embed the Task-verified DiagnosticsOS ELF in a disposable cold-boot image.
        #[arg(long, num_args=3, value_names=["TASK","ELF","RECORD"],
            conflicts_with_all=["release","browser","cache"])]
        service_trial: Option<Vec<PathBuf>>,
        #[arg(short, long)]
        release: bool,
        /// Build the QEMU guest roster for direct execution in a browser.
        #[arg(long, conflicts_with = "cache")]
        browser: bool,
        #[command(flatten)]
        browser_inputs: cmd::build::browser_system::BrowserInputs,
        /// ビルドキャッシュを使用
        #[arg(long)]
        cache: bool,
    },
    /// テストを実行します（displayosを先にビルド）
    Test {
        #[arg(short, long)]
        release: bool,
        /// macOS arm64 でもフルテストを強制実行する
        #[arg(long)]
        full: bool,
        /// 実行レーン（core / service / fullstack / semantic-pr / semantic-nightly）
        #[arg(long, value_enum)]
        lane: Option<TestLaneArg>,
    },
    /// Dawn の画面を VirGL で動かし、共有ページの転送と画面を決まった条件で確かめます
    DawnVirglShared {
        #[command(subcommand)]
        command: MacGraphicsWorkloadCommand,
    },
    /// build cache を操作します
    Cache {
        #[command(subcommand)]
        command: CacheCommand,
    },
    /// KXPS (kxps.toml) を検証します
    KxpsValidate {
        /// 入力 spec パス
        #[arg(long, value_name = "PATH", default_value = "kxps.toml")]
        spec: PathBuf,
    },
    /// KXPS を読み取り、gen/*（kernel 生成物 + spec_hash）を生成します
    Regen {
        /// 入力 spec パス
        #[arg(long, value_name = "PATH", default_value = "kxps.toml")]
        spec: PathBuf,
        /// 出力ディレクトリ（既定: gen）
        #[arg(long, value_name = "DIR", default_value = "gen")]
        out_dir: PathBuf,
    },
    /// 統一停止記録の reason 辞書を生成・照合します（診断専用）
    StopDictionary {
        /// 生成した辞書の書き出し先（source tree の外）
        #[arg(long, value_name = "PATH")]
        out: Option<PathBuf>,
        /// gen/kernel_stop_reasons.json が現在の reason source と一致するか検査
        #[arg(long)]
        check: bool,
    },
    /// KAGIROI_STOP_V1 の raw から StopVerdictV1 を生成します（診断専用）
    StopVerdict {
        /// 停止記録 raw（2624 bytes）
        #[arg(long, value_name = "PATH")]
        record: PathBuf,
        /// pause 時の gpu-failure-registers.json または HMP text
        #[arg(long, value_name = "PATH")]
        registers: Option<PathBuf>,
        /// 同 run の封印済み Kernel ELF
        #[arg(long, value_name = "PATH")]
        kernel_elf: Option<PathBuf>,
        /// verdict の出力先
        #[arg(long, value_name = "PATH")]
        out: PathBuf,
        /// 最新 stamp からこの counter tick を超えて遅れた非停止 core を未説明とする（既定: 記録周波数の1秒）
        #[arg(long)]
        progress_deadline_ticks: Option<u64>,
    },
    /// ドキュメント生成を実行します
    Docgen {
        #[command(subcommand)]
        command: DocgenCommand,
    },
    /// 文書の目次と規約を検査します
    Docs {
        #[command(subcommand)]
        command: DocsCommand,
    },
    /// ドキュメント整合チェックを実行します
    Check {
        #[command(subcommand)]
        command: CheckCommand,
    },
    /// dev-only service hotload capsule を生成・検証します
    DevHotload {
        #[command(subcommand)]
        command: DevHotloadCommand,
    },
    /// serial.log の位置とメタ情報を表示します
    Logs {
        #[command(subcommand)]
        command: LogsCommand,
    },
    /// 1 run の既存出力を kagiroi.obs.v1 の 1 本の timeline で表示します（Phase 0 viewer、診断専用）。`--failures` は、断られた要求の記録を読みます
    Observe {
        #[command(flatten)]
        args: cmd::observe::ObserveArgs,
    },
    /// RemoteOps authenticated-transport security floor
    RemoteOps {
        #[command(subcommand)]
        command: RemoteOpsCommand,
    },
    /// App Runtime（Flatpak import / run / verify）
    App {
        #[command(subcommand)]
        command: AppCommand,
    },
    /// Run the canonical local development cycle.
    Dev {
        #[command(flatten)]
        args: DevelopmentCycleArgs,
    },
    /// Autogenesis v3 Epoch runtime artifact tools
    #[command(name = "autogenesis")]
    Autogenesis {
        #[command(subcommand)]
        command: AutogenesisCommand,
    },
    /// QEMUでカーネルを実行します（高速版）
    Run {
        /// Include an offline GCC C++20 toolchain in the development desktop.
        #[arg(long, requires="desktop", conflicts_with_all=["release","no_build","windows_guest","dawn_browser","dawn_codex_workspace","codex_native_package","with_net"])]
        cpp_guest: bool,
        /// Include a named offline x86-64 console collection in the AArch64 development guest.
        #[arg(long, value_name="LABEL", requires="desktop", conflicts_with_all=["release","no_build","windows_guest","dawn_browser","dawn_codex_workspace","codex_native_package","workbench","with_net"])]
        x64_guest: Option<String>,
        /// Run the local Windows application profile in the AArch64 development guest.
        #[arg(long, conflicts_with_all = ["release","no_build"])]
        windows_guest: bool,
        #[arg(short, long)]
        release: bool,
        #[arg(long)]
        serial_input: bool,
        /// QEMU の `-smp N` に相当。省略時は x86_64=2 / aarch64=4
        #[arg(long)]
        smp: Option<u8>,
        /// 既存成果物のみでQEMUを起動（ビルドを完全スキップ）
        #[arg(long)]
        no_build: bool,
        /// Token-free, bounded initial-export capture; never an acceptance/release lane.
        #[arg(long, requires_all = ["no_build", "headless", "timeout"],
            conflicts_with_all = ["codex_native_package", "with_net",
                "dev_service_hotload"])]
        initial_export_capture_dir: Option<PathBuf>,
        /// Fixed presentable-surface guest operation in the exact initial-export diagnostic run.
        #[arg(long, requires = "initial_export_capture_dir")]
        initial_export_presentable_surface_probe: bool,
        /// Experimental: the same fixed operation over the shared-ring Wayland
        /// channel (`wayland probe xdg-toplevel channel`). Same window checks.
        #[arg(long, requires = "initial_export_presentable_surface_probe")]
        initial_export_presentable_surface_channel: bool,
        /// Fixed embedded hello_world output/exit diagnostic, with no hotload acceptance.
        #[arg(
            long,
            requires = "initial_export_capture_dir",
            conflicts_with = "initial_export_presentable_surface_probe"
        )]
        initial_export_hello_probe: bool,
        /// Fixed same-build non-root CPU MMIO read/exit diagnostic.
        #[arg(long, requires = "initial_export_capture_dir",
            conflicts_with_all = ["initial_export_presentable_surface_probe", "initial_export_hello_probe", "initial_export_hello_hotload_capsule"])]
        initial_export_mmio_probe: bool,
        /// Fixed GPU PCI/READY/PREPARE/CLOSE diagnostic. Does not enable ARM or rendering.
        #[arg(long, requires = "initial_export_capture_dir",
            conflicts_with_all = ["initial_export_presentable_surface_probe", "initial_export_hello_probe", "initial_export_mmio_probe", "initial_export_hello_hotload_capsule", "initial_export_gpu_arm_close"])]
        initial_export_gpu_probe: bool,
        /// Fixed one-attempt diagnostic ARM/OBSERVE/CLOSE, without queue submission or DMA proof.
        #[arg(long, requires = "initial_export_capture_dir",
            conflicts_with_all = ["initial_export_gpu_probe", "initial_export_presentable_surface_probe",
                "initial_export_hello_probe", "initial_export_mmio_probe", "initial_export_hello_hotload_capsule"])]
        initial_export_gpu_arm_close: bool,
        /// Fixed one mapped GET_DISPLAY_INFO DMA completion, then known close/retirement.
        #[arg(long, requires = "initial_export_capture_dir", conflicts_with_all = ["initial_export_gpu_probe",
            "initial_export_gpu_arm_close","initial_export_mmio_probe","initial_export_hello_probe",
            "initial_export_presentable_surface_probe","initial_export_hello_hotload_capsule"])]
        initial_export_gpu_mapped_dma: bool,
        /// Fixed real 2D scanout and two damage transfers, then resource retirement.
        #[arg(long, requires = "initial_export_capture_dir", conflicts_with_all = ["initial_export_gpu_probe",
            "initial_export_gpu_arm_close","initial_export_gpu_mapped_dma","initial_export_mmio_probe",
            "initial_export_hello_probe","initial_export_presentable_surface_probe","initial_export_hello_hotload_capsule"])]
        initial_export_gpu_scanout: bool,
        /// Fixed twelve CPU-composed 2D frames with scanout image diagnostics; no GPU acceleration or input claim.
        #[arg(long, requires = "initial_export_capture_dir", conflicts_with_all = ["initial_export_gpu_probe",
            "initial_export_gpu_arm_close","initial_export_gpu_mapped_dma","initial_export_gpu_scanout",
            "initial_export_gpu_negative_fault","initial_export_mmio_probe","initial_export_hello_probe",
            "initial_export_presentable_surface_probe","initial_export_hello_hotload_capsule"])]
        initial_export_gpu_frame_cycle: bool,
        /// Fixed one-byte QEMU workload: exactly two retained mapping faults, then known isolation close.
        #[arg(long,requires="initial_export_capture_dir",conflicts_with_all=["initial_export_gpu_probe","initial_export_gpu_arm_close",
            "initial_export_gpu_mapped_dma","initial_export_gpu_scanout","initial_export_mmio_probe","initial_export_hello_probe",
            "initial_export_presentable_surface_probe","initial_export_hello_hotload_capsule"])]
        initial_export_gpu_negative_fault: bool,
        /// Fixed DisplayOS shell keyboard program typed on the standard PCI input set, with its fail-closed verifier.
        #[arg(long, requires = "initial_export_capture_dir", conflicts_with_all = [
            "initial_export_presentable_surface_probe", "initial_export_hello_probe",
            "initial_export_mmio_probe", "initial_export_gpu_probe", "initial_export_gpu_arm_close",
            "initial_export_gpu_mapped_dma", "initial_export_gpu_scanout",
            "initial_export_gpu_frame_cycle", "initial_export_gpu_negative_fault",
            "initial_export_hello_hotload_capsule"])]
        initial_export_keyboard_probe: bool,
        /// Capture one read-only Dawn boot scanout after the initial DisplayOS shell event.
        #[arg(long, requires = "initial_export_capture_dir", conflicts_with_all = [
            "initial_export_presentable_surface_probe", "initial_export_hello_probe",
            "initial_export_mmio_probe", "initial_export_gpu_probe", "initial_export_gpu_arm_close",
            "initial_export_gpu_mapped_dma", "initial_export_gpu_scanout",
            "initial_export_gpu_frame_cycle", "initial_export_gpu_negative_fault",
            "initial_export_keyboard_probe", "initial_export_hello_hotload_capsule",
            "screendump_seq", "qmp_exec", "qmp_cmd", "qemu_gdb_capture"])]
        initial_export_dawn_visual: bool,
        /// JSON keyboard, mouse, wait and capture steps after Dawn is ready.
        #[arg(long, requires = "initial_export_dawn_visual")]
        dawn_script: Option<PathBuf>,
        /// Fixed hello apply/restore plus presentable-surface diagnostic using an owned capsule.
        #[arg(long, requires = "initial_export_capture_dir",
            conflicts_with_all = ["initial_export_presentable_surface_probe", "initial_export_hello_probe"])]
        initial_export_hello_hotload_capsule: Option<PathBuf>,
        /// dev-only service hotload を有効化する（aarch64 displayos/orchestratoros/hello_world）
        #[arg(long, value_enum)]
        dev_service_hotload: Option<DevHotloadService>,
        /// QEMUの詳細ログ（-d ... と qemu.log）を有効化（既定は無効）
        #[arg(long)]
        qemu_debug: bool,
        /// Bounded, authority-free LLDB capture at an explicit source location (JSON config).
        #[arg(long, requires_all = ["headless", "timeout"])]
        qemu_gdb_capture: Option<PathBuf>,
        /// フレームバッファの希望最小解像度（例: 1920x1080、--desktop の既定は 3840x2160）
        #[arg(long)]
        res: Option<String>,
        /// デスクトップの画面を実行中に変えられるようにし、この大きさで始める（例: 1280x720）。
        /// `--res` が予約する最大の範囲内で、QEMU の窓や VNC の要求に画面が追従する（CPU の描画のみ）
        #[arg(long, value_name = "WxH", requires = "desktop")]
        desktop_start_res: Option<String>,
        /// デスクトップの表示倍率（1、1.25、1.5、1.75、2、3、4。4K は既定 2、他は 1）。文字と部品をこの倍率で描き、
        /// Wayland のクライアントには fractional-scale で同じ倍率を伝える（GPU 描画は 1 倍と 2 倍に対応）
        #[arg(long, value_name = "FACTOR", requires = "desktop")]
        scale: Option<String>,
        /// QEMU の -display を明示指定（例: sdl, gtk, cocoa, vnc=127.0.0.1:1, egl-headless）
        #[arg(long, value_name = "BACKEND")]
        display_backend: Option<String>,
        /// virtio-blk 経由でアタッチする raw イメージ
        #[arg(long, value_name = "IMG")]
        virtio_blk: Option<PathBuf>,
        /// virtio-blk デバイスに付与する追加オプション（例: "disable-modern=on"）
        #[arg(long, value_name = "OPTS")]
        virtio_blk_extra: Option<String>,
        /// ゲストをネットワークにつなぐ。ゲストは、インターネットに加えて、このPCの
        /// 127.0.0.1 で待ち受けるすべてのサービスに 10.0.2.2 で届く。信用できない
        /// プログラムを動かすときは付けないか、--net-isolated も付ける
        #[arg(long)]
        with_net: bool,
        /// --with-net のネットワークカードは付けたまま、ゲストの外（インターネットとこのPC）へは出さない
        #[arg(long, requires = "with_net", conflicts_with = "hostfwd_udp")]
        net_isolated: bool,
        /// このPCの 127.0.0.1 からゲストへ通す UDP ポート（複数指定可。10000 なら 127.0.0.1:10000 をゲストの 10000 へ）
        #[arg(long, value_name = "PORT", requires = "with_net", action = ArgAction::Append)]
        hostfwd_udp: Vec<u16>,
        /// user-net パケットを pcap に保存（QEMU -netdev user,...,dump=<file>）
        #[arg(long, value_name = "PCAP", requires = "with_net")]
        net_dump: Option<PathBuf>,
        /// virtio-keyboard/virtio-mouse を有効化する（PS/2 と併用）
        #[arg(long)]
        virtio_input: bool,
        /// AArch64: 明示的なmodern PCI keyboard/mouse + virtio-IOMMU入力経路
        #[arg(long, conflicts_with = "virtio_input")]
        pci_iommu_input: bool,
        /// AArch64: デスクトップを人が使う形で起動する（表示と入力のデバイスを自動で付け、描画を GPU か CPU から選ぶ）
        #[arg(long, conflicts_with_all = ["virtio_input", "pci_iommu_input"])]
        desktop: bool,
        /// --desktop の描画経路。auto は固定の Mac provider があれば GPU、なければ CPU
        #[arg(long, value_enum, default_value_t = cmd::desktop_run::DesktopRenderer::Auto, requires = "desktop")]
        desktop_renderer: cmd::desktop_run::DesktopRenderer,
        /// Package the editable hello_world and its offline AArch64 Rust compiler.
        #[arg(long, requires_all = ["desktop", "codex_native_package"])]
        dawn_codex_workspace: bool,
        /// Select the signed ARM64 browsers for this guest desktop.
        #[arg(long, requires = "desktop", num_args = 0..=1, default_missing_value = "all",
              value_parser = ["all", "netsurf", "chromium", "chrome", "firefox"])]
        dawn_browser: Option<String>,
        /// --desktop のディスク。既定は checkout の out/desktop/disk.img（初回に作り、以後も同じものを使う）。none で付けない
        #[arg(long, value_name = "PATH|none", requires = "desktop")]
        desktop_disk: Option<PathBuf>,
        /// --desktop に、この Mac の作業サーバーの記録の写しを出す（表示だけの片道）。このMacの 127.0.0.1:PORT だけを受け付ける
        #[arg(long, value_name = "127.0.0.1:PORT", requires = "desktop")]
        workbench: Option<String>,
        /// --workbench に付ける、このデスクトップが終わる予定の時刻（Unix ミリ秒。0 は不明）
        #[arg(long, value_name = "MS", default_value_t = 0, requires = "workbench")]
        session_ends_unix_ms: u64,
        /// virtio-iommu を有効化（デフォルトオン）。無効化する場合は --no-iommu
        #[arg(long = "no-iommu", action = ArgAction::SetFalse, default_value_t = true)]
        iommu: bool,
        /// QEMU コマンドラインへ追加する任意の引数
        #[arg(
            long,
            value_name = "ARG",
            action = clap::ArgAction::Append,
            allow_hyphen_values = true
        )]
        qemu_extra: Vec<String>,
        /// ウィンドウを開かずヘッドレスで起動（serial.log のみ出力）
        #[arg(long)]
        headless: bool,
        /// 実行時間の上限（秒）。指定時間を超えたら QEMU を自動終了
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// 実行後に serial.log の要約を表示
        #[arg(long)]
        summary: bool,
        /// 任意のQMP executeコマンドを "秒:JSON" 形式で投入
        #[arg(long = "qmp-exec")]
        qmp_exec: Vec<String>,
        /// screendump を一定間隔で連続取得し PNG 連番として保存（例: --screendump-seq tmp/cap/frame.png）
        #[arg(long, value_name = "PNG_PREFIX")]
        screendump_seq: Option<PathBuf>,
        /// screendump 連続取得の間隔（秒）。--screendump-seq 指定時のみ有効。
        #[arg(long, value_name = "SECONDS", requires = "screendump_seq")]
        screendump_interval: Option<u64>,
        /// screendump 連続取得の枚数（既定: 10）。--screendump-seq 指定時のみ有効。
        #[arg(long, value_name = "COUNT", requires = "screendump_seq")]
        screendump_count: Option<u32>,
        /// DisplayOS シェルへ自動入力するテキスト（例: "spawn both"）
        #[arg(long, value_name = "TEXT")]
        autoscript: Option<String>,
        /// autoscript を送信するまでの待機秒数（既定: 5秒）
        #[arg(long, value_name = "SECONDS", requires = "autoscript")]
        autoscript_delay: Option<u64>,
        /// compat rootfs に公式 Codex Linux arm64 native package を同梱する
        #[arg(long = "codex-native-package", value_name = "PATH")]
        codex_native_package: Option<PathBuf>,
        /// 起動時に route/bootstrap を自動投入してフェンスを解放する（デフォルトは無効）
        #[arg(long)]
        auto_unlock: bool,
        /// 指定秒後に QMP human-monitor コマンドを送信（形式: 秒:コマンド）。複数指定可。
        #[arg(long = "qmp-cmd", value_name = "SECONDS:CMD", action = clap::ArgAction::Append)]
        qmp_cmd: Vec<String>,
    },
    /// 実ゲストの Cargo 出力を専用ディスクで確定し、停止後に全バイトを回収する。
    GuestBuildVolume {
        /// Measure just the cold guest generator and verify its seven outputs.
        #[arg(long, conflicts_with = "source")]
        codegen_only: bool,
        #[arg(long, value_enum, default_value = "original")]
        source: storage::guest_boot_trial::SourceCase,
        #[arg(long)]
        artifact_dir: PathBuf,
    },
    /// Reconstruct a completed guest build for guest-image-trial without booting it.
    #[cfg(unix)]
    GuestImageRestore {
        #[arg(long)]
        task: PathBuf,
        /// Original guest-build.capsule retained from the same Task.
        #[arg(long)]
        capsule: PathBuf,
        /// New build directory. The parent must already exist.
        #[arg(long)]
        artifact_dir: PathBuf,
        /// Logical size limit for the restored capture, journal, ELF and raw image.
        #[arg(long)]
        max_output_bytes: u64,
    },
    /// Recover an edited service or retain its compact guest bundle without running a build.
    #[cfg(unix)]
    GuestServiceRestore(storage::guest_boot_trial::restore::service::Args),
    /// Recover signed service images from a completed guest build without booting it.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    GuestImageKex(storage::guest_boot_trial::kex::Args),
    /// Independently cold boot the capsule of one completed guest Kernel build.
    GuestImageTrial {
        #[arg(long)]
        task: PathBuf,
        #[arg(long)]
        build_dir: PathBuf,
        #[arg(long)]
        artifact_dir: PathBuf,
        /// Make this verified founder available to same-source development gates.
        #[arg(long)]
        register_for_dev_loop: bool,
    },
    /// Stage, trial, apply and roll back a signed local AArch64 guest update.
    #[cfg(unix)]
    #[command(name = "system-update", visible_alias = "guest-boot-selector")]
    GuestBootSelector {
        #[arg(long)]
        state: PathBuf,
        /// New private JSON result path for this operation. Use a fresh path on every call.
        #[arg(long)]
        out: Option<PathBuf>,
        #[command(subcommand)]
        action: storage::boot_selector::Action,
    },
    /// Admit the exact read-only serde derive input recovered on a prior guest build.
    #[cfg(unix)]
    GuestProcMacroSeed {
        #[arg(long)]
        task: PathBuf,
        #[arg(long)]
        build_dir: PathBuf,
    },
    /// Verify three distinct builders, then cold-boot K1 and K2 to measure their behavior.
    GuestImageLineage {
        #[arg(long)]
        experiment: PathBuf,
        #[arg(long)]
        artifact_dir: PathBuf,
    },
    /// Compile and run a small fresh ELF on a verified guest-produced parent.
    GuestImageProbe {
        #[arg(long)]
        task: PathBuf,
        #[arg(long)]
        build_dir: PathBuf,
        #[arg(long)]
        artifact_dir: PathBuf,
    },
    /// Rebuild the next image inside a freshly cold-booted guest-produced parent.
    GuestImageRebuild {
        #[arg(long, value_enum, default_value = "original")]
        source: storage::guest_boot_trial::SourceCase,
        #[arg(long)]
        task: PathBuf,
        #[arg(long)]
        build_dir: PathBuf,
        #[arg(long)]
        artifact_dir: PathBuf,
    },
    /// StorageOS 永続化の複数起動 runner。run 所有の raw image を作り、
    /// aarch64 の標準 guest で保存・中断・再起動後の読戻しを実行し、
    /// ACK 済み KLog2、image sha256、KGAUTH01 の file record を照合するローカル診断。
    StoragePersist {
        #[arg(long)]
        release: bool,
        /// 必須。事前に build-all で標準イメージを用意する
        #[arg(long)]
        no_build: bool,
        /// 固定の検証入力を選ぶ
        #[arg(long, value_enum, default_value = "readback")]
        scenario: storage::persist_reboot::StoragePersistScenario,
        /// run 所有 image（disk.img）と storage-persist-report.json の出力先
        #[arg(long, value_name = "DIR")]
        artifact_dir: PathBuf,
        /// 各 boot phase の guest timeout（秒）
        #[arg(long, default_value_t = 180)]
        timeout: u64,
    },
    /// デスクトップの永続ホーム（/home）のディスク画像の作成・検査と、
    /// 同じ画像で複数回起動した記録の判定（ローカル診断）。
    DesktopHome {
        #[command(subcommand)]
        action: storage::desktop_home::Action,
    },
    /// Clippyを実行します（必要な依存関係を事前にビルド）
    Clippy {
        #[arg(short, long)]
        release: bool,
        #[arg(long)]
        all_targets: bool,
        #[arg(long)]
        all_features: bool,
        #[arg(long)]
        workspace: bool,
        /// macOS arm64 でもフル実行を強制する（デフォルトはスキップ）
        #[arg(long)]
        full: bool,
    },
    /// serial.log を互換診断（diagnostic_fallback only; acceptance_eligible=false; release_proof=false）
    VerifySerial {
        /// 入力ファイル（既定: serial.log）
        #[arg(long, default_value = "serial.log")]
        input: String,
        /// 追加の必須パターン（複数指定可）: 見つかれば命中としてカウント
        #[arg(long)]
        require: Vec<String>,
        /// 禁止パターン（複数指定可）: 1件でも検出されたら失敗
        #[arg(long)]
        forbid: Vec<String>,
        /// 合格判定に必要な必須パターン命中数（既定: 1）
        #[arg(long, default_value_t = 1usize)]
        min_hits: usize,
        /// VerifyBundleV1 互換 JSON の出力先（diagnostic_fallback, acceptance_eligible=false, release_proof=false を含む）
        #[arg(long, value_name = "PATH")]
        json_out: Option<PathBuf>,
    },
    /// 10分級の soak 実行（run + screendump + serial/fifo 検証）
    Soak {
        #[arg(short, long)]
        release: bool,
        /// 既存成果物のみでQEMUを起動（ビルドを完全スキップ）
        #[arg(long)]
        no_build: bool,
        /// 実行時間（秒）
        #[arg(long, default_value_t = 600)]
        timeout: u64,
        /// screendump 連番プレフィックス（例: out/screenshots/soak/scanout.png）
        #[arg(
            long,
            value_name = "PNG",
            default_value = "out/screenshots/soak/scanout.png"
        )]
        screendump_seq: PathBuf,
        /// screendump 間隔（秒）
        #[arg(long, default_value_t = 30)]
        screendump_interval: u64,
        /// screendump 枚数
        #[arg(long, default_value_t = 20)]
        screendump_count: u32,
        /// 合格に必要な最小 unique_hashes
        #[arg(long, default_value_t = 6)]
        min_unique_hashes: usize,
        /// virtio-blk イメージ（未指定時は virtio_test.img を自動探索）
        #[arg(long, value_name = "IMG")]
        virtio_blk: Option<PathBuf>,
        /// ヘッドレスで実行
        #[arg(long)]
        headless: bool,
    },
    /// WASM ポリシーをビルドし、shadow/dry-run を実行します
    WasmPolicy {
        #[arg(short, long)]
        release: bool,
        #[arg(long, default_value = "out/wasm/policy")]
        out_dir: PathBuf,
        /// 影武者 QEMU を headless で実行
        #[arg(long)]
        shadow: bool,
        /// shadow 実行のタイムアウト秒
        #[arg(long, default_value_t = 40)]
        shadow_timeout: u64,
    },
    /// ブラウザ向け wasm web デモを生成します
    WasmWebDemo {
        #[arg(short, long)]
        release: bool,
        #[arg(long, default_value = "out/wasm/web-demo")]
        out_dir: PathBuf,
        /// 影武者 QEMU を合わせて実行
        #[arg(long)]
        shadow: bool,
        /// ローカル HTTP サーバーを起動
        #[arg(long)]
        serve: bool,
        /// serve 時のポート
        #[arg(long, default_value_t = 8080)]
        port: u16,
    },
}

#[derive(Subcommand)]
enum DocgenCommand {
    /// ABI 定数/レイアウトの参照ドキュメントを生成します
    Abi {
        /// 出力先（既定: docs/reference/generated/abi-docs.md）
        #[arg(
            long,
            value_name = "PATH",
            default_value = cmd::abi_docs::DEFAULT_ABI_DOC_PATH
        )]
        out: PathBuf,
    },
    /// docs の traceability index / matrix を生成します
    DocIndex {
        /// 出力先（既定: docs/reference/traceability/doc-index.generated.yaml）
        #[arg(
            long,
            value_name = "PATH",
            default_value = cmd::doc_governance::DEFAULT_DOC_INDEX_PATH
        )]
        out: PathBuf,
        /// Markdown matrix 出力先（既定: docs/reference/traceability/traceability-matrix.md）
        #[arg(
            long,
            value_name = "PATH",
            default_value = cmd::doc_governance::DEFAULT_TRACEABILITY_MATRIX_PATH
        )]
        matrix_out: PathBuf,
    },
}

#[derive(Subcommand)]
enum CheckCommand {
    /// Check the image containing the local Windows application.
    WindowsRootfs {
        #[arg(long, value_name = "PATH")]
        out: Option<PathBuf>,
    },
    /// compat rootfs の内容と入力 stamp を読み取り専用で検査します
    CompatRootfs {
        /// Check the x86-64 user-space interpreter and application collection.
        #[arg(long, value_name = "LABEL")]
        x64_guest: Option<String>,
        /// Check the separate guest C++ workbench image.
        #[arg(long)]
        cpp_guest: bool,
        /// 新しい JSON report の出力先（out/ 配下、既存証跡は置換しない）
        #[arg(long, value_name = "PATH")]
        out: Option<PathBuf>,
    },
    /// 生成済み ABI 参照ドキュメントのドリフトを検出します
    AbiDocs {
        /// 検査対象（既定: docs/reference/generated/abi-docs.md）
        #[arg(
            long,
            value_name = "PATH",
            default_value = cmd::abi_docs::DEFAULT_ABI_DOC_PATH
        )]
        doc: PathBuf,
    },
    /// 境界ポリシー違反を検査します
    BoundaryPolicy,
    /// Emit portable Cargo pin values from both current terminal-bound captures.
    CargoPinCandidate,
    /// docs front matter / traceability の lint を実行します
    DocLint,
}

fn apply_kernel_feature_override(arg: &Option<String>) {
    if let Some(raw) = arg.as_ref() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            crate::env::mutation::remove_var("KAGIROI_KERNEL_FEATURES");
            crate::env::mutation::remove_var("KAGIROI_FEATURES");
        } else {
            crate::env::mutation::set_var("KAGIROI_KERNEL_FEATURES", trimmed);
            // 旧来の互換用エイリアスも更新しておく
            crate::env::mutation::set_var("KAGIROI_FEATURES", trimmed);
        }
    }
}

fn apply_displayos_feature_override(arg: &Option<String>) {
    if let Some(raw) = arg.as_ref() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            crate::env::mutation::remove_var("DISPLAYOS_FEATURES");
        } else {
            crate::env::mutation::set_var("DISPLAYOS_FEATURES", trimmed);
        }
    }
}

fn finish_plain_result(result: Result<()>) -> std::process::ExitCode {
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn finish_result(result: Result<()>) -> std::process::ExitCode {
    match result {
        Err(error) if cmd::remote_ops::is_remoteops_security_floor_error(&error) => {
            use std::io::Write as _;

            let mut stdout = std::io::stdout().lock();
            let _ = stdout
                .write_all(cmd::remote_ops::remoteops_security_floor_report_json().as_bytes());
            let _ = stdout.flush();
            std::process::ExitCode::from(78)
        }
        result => finish_plain_result(result),
    }
}

fn clap_error_exit(error: clap::Error) -> std::process::ExitCode {
    let exit_code = error.exit_code();
    let _ = error.print();
    std::process::ExitCode::from(exit_code as u8)
}

fn main() -> std::process::ExitCode {
    // First, while this is the only thread: resolve the handed-over source
    // context, remove the handoff variable, and stop on a refusal before any
    // command is dispatched (#239 K3-2b; checked by
    // `entry_resolution_is_the_first_statement_of_main`).
    #[cfg(not(test))]
    if let Err(error) = crate::env::workspace_context::resolve_at_entry() {
        eprintln!("XTASK_SOURCE_CONTEXT_REFUSED: {error}");
        return std::process::ExitCode::from(78);
    }
    let argv: Vec<OsString> = std::env::args_os().collect();
    let cli = match Cli::try_parse_from(&argv) {
        Ok(cli) => cli,
        Err(error) => return clap_error_exit(error),
    };

    if let Commands::Check {
        command:
            CheckCommand::CompatRootfs {
                out,
                cpp_guest,
                x64_guest,
            },
    } = &cli.command
    {
        if *cpp_guest {
            if cli.arch != TargetArch::Aarch64 {
                return finish_plain_result(Err(anyhow::anyhow!("C++ desktop requires AArch64")));
            }
            cmd::build::select_cpp_guest();
        }
        if let Some(label) = x64_guest {
            if let Err(error) = cmd::build::select_x64_guest(cli.arch, label) {
                return finish_plain_result(Err(error));
            }
        }
        return match cmd::build::check_compat_rootfs(out.as_deref()) {
            Ok(code) => std::process::ExitCode::from(code),
            Err(error) => finish_plain_result(Err(error)),
        };
    }

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => return finish_result(Err(error.into())),
    };
    finish_result(runtime.block_on(run_main(cli)))
}

async fn run_main(cli: Cli) -> Result<()> {
    // RemoteOps owns a pre-maturity zero-effect entry boundary. Dispatch it
    // before creating the local Cargo home or mutating feature environment so
    // the canonical security-floor report remains an exact account of the
    // attempted effect.
    if let Commands::RemoteOps { command } = &cli.command {
        return cmd::remote_ops::run(command.clone());
    }
    if let Commands::App {
        command: command @ AppCommand::Run { .. },
    } = &cli.command
    {
        return cmd::app::run(command.clone());
    }
    // Every command from here on works on a checkout. Resolve it before any
    // command touches a path, so a refused or missing checkout (another
    // checkout's entry lock, a flight started outside its checkout, no checkout
    // at all) stops the process before it creates anything (#195). A
    // descriptor may name a checkout other than the start directory; relative
    // paths from here on are the context's root (#239 K3-1). With the legacy
    // start directory the root is that directory and this changes nothing.
    let root = crate::env::env_utils::try_workspace_root()?;
    std::env::set_current_dir(&root).map_err(|error| {
        anyhow::anyhow!("enter the source context root {}: {error}", root.display())
    })?;
    ensure_local_cargo_home();

    apply_kernel_feature_override(&cli.kernel_features);
    apply_displayos_feature_override(&cli.displayos_features);

    if matches!(
        &cli.command,
        Commands::Run {
            windows_guest: true,
            ..
        } | Commands::BuildAll {
            windows_guest: true,
            ..
        } | Commands::Check {
            command: CheckCommand::WindowsRootfs { .. }
        }
    ) {
        anyhow::ensure!(
            cli.arch == TargetArch::Aarch64,
            "Windows userland requires the AArch64 guest"
        );
        cmd::build::select_windows_guest()?;
    }

    match &cli.command {
        Commands::BuildKernel {
            release,
            cache,
            lock_wait_bound_ticks,
        } => {
            if *cache {
                crate::env::mutation::set_var("KAGIROI_BUILD_CACHE", "1");
            }
            if let Some(ticks) = lock_wait_bound_ticks {
                cmd::build::select_lock_wait_bound_diagnostic(*ticks);
            }
            cmd::regen::ensure_codegen(
                Path::new("kxps.toml"),
                Path::new("gen"),
                cmd::regen::RegenMode::RegenIfNeeded,
            )?;
            cmd::build::build_kernel(cli.arch, *release)?;
        }
        Commands::BuildUserPrograms { release, cache } => {
            if *cache {
                crate::env::mutation::set_var("KAGIROI_BUILD_CACHE", "1");
            }
            cmd::regen::ensure_codegen(
                Path::new("kxps.toml"),
                Path::new("gen"),
                cmd::regen::RegenMode::RegenIfNeeded,
            )?;
            cmd::build::build_user_programs(cli.arch, *release)?;
        }
        Commands::BoundaryPolicyPrepare => cmd::boundary_policy_prepare::run()?,
        Commands::BuildAll {
            windows_guest: _,
            service_trial,
            browser,
            browser_inputs,
            release,
            cache,
        } => {
            if let Some(paths) = service_trial {
                let [task, elf, record] = paths.as_slice() else {
                    anyhow::bail!("SERVICE_TRIAL_ARGUMENTS_INVALID");
                };
                return cmd::build::service_trial::build(cli.arch, task, elf, record);
            }
            if *browser {
                cmd::regen::ensure_codegen(
                    Path::new("kxps.toml"),
                    Path::new("gen"),
                    cmd::regen::RegenMode::RegenIfNeeded,
                )?;
                return cmd::build::browser_system::build(cli.arch, *release, browser_inputs);
            }
            if *cache {
                crate::env::mutation::set_var("KAGIROI_BUILD_CACHE", "1");
            }
            cmd::regen::ensure_codegen(
                Path::new("kxps.toml"),
                Path::new("gen"),
                cmd::regen::RegenMode::RegenIfNeeded,
            )?;
            cmd::build::build_all_for_run(cli.arch, *release)?;
        }
        Commands::DawnVirglShared { command } => cmd::mac_graphics_workload::run(command)?,
        Commands::Test {
            release,
            full,
            lane,
        } => {
            cmd::regen::ensure_codegen(
                Path::new("kxps.toml"),
                Path::new("gen"),
                cmd::regen::RegenMode::RegenIfNeeded,
            )?;
            cmd::build::run_tests(cli.arch, *release, *full, lane.clone().map(Into::into))?;
        }
        Commands::Cache { command } => {
            cmd::cache::run(command.clone())?;
        }
        Commands::KxpsValidate { spec } => {
            cmd::regen::kxps_validate(spec)?;
        }
        Commands::Regen { spec, out_dir } => {
            cmd::regen::regen(spec, out_dir)?;
        }
        Commands::StopDictionary { out, check } => {
            cmd::stop_record::dictionary(out.as_deref(), *check)?;
        }
        Commands::StopVerdict {
            record,
            registers,
            kernel_elf,
            out,
            progress_deadline_ticks,
        } => {
            cmd::stop_record::verdict(&cmd::stop_record::VerdictArgs {
                record,
                registers: registers.as_deref(),
                kernel_elf: kernel_elf.as_deref(),
                out,
                progress_deadline_ticks: *progress_deadline_ticks,
            })?;
        }
        Commands::Docgen { command } => match command {
            DocgenCommand::Abi { out } => {
                cmd::abi_docs::docgen_abi(out)?;
            }
            DocgenCommand::DocIndex { out, matrix_out } => {
                cmd::doc_governance::docgen_doc_index(out, matrix_out)?;
            }
        },
        Commands::Docs {
            command: DocsCommand::Audit { report },
        } => {
            cmd::docs_audit::run(report.as_deref())?;
        }
        Commands::Check { command } => match command {
            CheckCommand::WindowsRootfs { out } => {
                let code = cmd::build::check_compat_rootfs(out.as_deref())?;
                anyhow::ensure!(code == 0, "Windows rootfs check returned {code}");
            }
            CheckCommand::CompatRootfs { .. } => {
                unreachable!("compat-rootfs is dispatched before runtime initialization")
            }
            CheckCommand::AbiDocs { doc } => {
                cmd::abi_docs::check_abi_docs(doc)?;
            }
            CheckCommand::CargoPinCandidate => cmd::boundary_policy::write_cargo_pin_candidate()?,
            CheckCommand::BoundaryPolicy => {
                cmd::boundary_policy::run()?;
            }
            CheckCommand::DocLint => {
                cmd::doc_governance::check_doc_lint()?;
            }
        },
        Commands::DevHotload { command } => {
            cmd::dev_hotload::run(command.clone(), cli.arch).await?;
        }
        Commands::Logs { command } => {
            cmd::logs::run(command.clone())?;
        }
        Commands::Observe { args } => {
            cmd::observe::run(args)?;
        }
        Commands::RemoteOps { .. } => unreachable!("RemoteOps is dispatched before host setup"),
        Commands::App { command } => {
            cmd::app::run(command.clone())?;
        }
        Commands::Dev { args } => {
            cmd::autogenesis::run_development_cycle(args)?;
        }
        Commands::Autogenesis { command } => {
            cmd::autogenesis::run(command.clone())?;
        }
        Commands::Run {
            cpp_guest,
            x64_guest,
            windows_guest,
            release,
            serial_input,
            smp,
            no_build,
            initial_export_capture_dir,
            initial_export_dawn_visual,
            dawn_script,
            initial_export_presentable_surface_probe,
            initial_export_presentable_surface_channel,
            initial_export_hello_probe,
            initial_export_mmio_probe,
            initial_export_gpu_probe,
            initial_export_gpu_arm_close,
            initial_export_gpu_mapped_dma,
            initial_export_gpu_scanout,
            initial_export_gpu_frame_cycle,
            initial_export_gpu_negative_fault,
            initial_export_keyboard_probe,
            initial_export_hello_hotload_capsule,
            dev_service_hotload,
            qemu_debug,
            qemu_gdb_capture,
            res,
            display_backend,
            virtio_blk,
            virtio_blk_extra,
            with_net,
            net_isolated,
            hostfwd_udp,
            net_dump,
            virtio_input,
            pci_iommu_input,
            desktop,
            desktop_renderer,
            desktop_start_res,
            scale,
            dawn_codex_workspace,
            dawn_browser,
            desktop_disk,
            workbench,
            session_ends_unix_ms,
            iommu,
            qemu_extra,
            headless,
            timeout,
            summary,
            qmp_exec,
            screendump_seq,
            screendump_interval,
            screendump_count,
            autoscript,
            autoscript_delay,
            codex_native_package,
            auto_unlock,
            qmp_cmd,
        } => {
            if *cpp_guest {
                anyhow::ensure!(
                    cli.arch == TargetArch::Aarch64,
                    "C++ desktop requires AArch64"
                );
                cmd::build::select_cpp_guest();
            }
            if let Some(label) = x64_guest {
                cmd::build::select_x64_guest(cli.arch, label)?;
            }
            let mut desktop_disk_image = None;
            let host_view = workbench
                .as_deref()
                .map(|workbench| {
                    cmd::desktop_host_view::HostViewOptions::parse(workbench, *session_ends_unix_ms)
                })
                .transpose()?;
            if *dawn_codex_workspace {
                crate::env::mutation::set_var("KAGIROI_DAWN_CODEX_WORKSPACE", "1");
            }
            if let Some(engines) = dawn_browser {
                crate::env::mutation::set_var("KAGIROI_DAWN_BROWSER", engines);
            }
            if dawn_browser.is_some() || *dawn_codex_workspace {
                // The signed guest compiler and the official CLI share the
                // same image. Keep Cargo's normal debug assertions and omit
                // host-side DWARF from the embedded service executables.
                crate::env::mutation::set_var("CARGO_PROFILE_DEV_FAST_DEBUG", "0");
                crate::env::mutation::set_var("CARGO_PROFILE_DEV_DEBUG", "0");
            }
            let mut res = res.clone();
            let desktop_profile = if *desktop {
                use cmd::desktop_run::{self, DesktopRenderer, Provider};
                let root = std::env::current_dir()?;
                let start_size = match desktop_start_res.as_deref() {
                    Some(text) => Some(crate::env::env_utils::parse_res_string(text).ok_or_else(
                        || {
                            anyhow::anyhow!(
                                "DESKTOP_START_SIZE_INVALID: {text} (expected <width>x<height>)"
                            )
                        },
                    )?),
                    None => None,
                };
                let environment = crate::env::image_build_profile::ImageBuildEnvironment::capture();
                let size = desktop_run::display_size(res.as_deref(), &environment)?;
                let reserved = (size.width, size.height);
                let initial = start_size.unwrap_or(reserved);
                let scale = desktop_run::desktop_scale(scale.as_deref(), initial)?;
                // Resizable windows use the CPU unless the GPU was requested.
                // On a fixed display the GPU also supports the 2x desktop.
                let renderer = if (start_size.is_some() || !desktop_run::gpu_scale(scale))
                    && *desktop_renderer == DesktopRenderer::Auto
                {
                    DesktopRenderer::Cpu
                } else {
                    *desktop_renderer
                };
                let provider = if renderer == DesktopRenderer::Cpu {
                    Provider::NotInstalled
                } else {
                    desktop_run::observe_provider(&root)
                };
                res = Some(size.to_string());
                let mut profile =
                    desktop_run::resolve(renderer, provider, *headless, *with_net, &root)?
                        .sized(size.width, size.height);
                if let Some(start) = start_size {
                    profile = profile.resizable(
                        start,
                        reserved,
                        !*headless && display_backend.is_none(),
                    )?;
                }
                profile = profile.scaled(scale)?;
                if *windows_guest {
                    profile = profile.windows_guest(*with_net);
                }
                desktop_run::validate(
                    &desktop_run::CallerOptions {
                        aarch64: cli.arch == TargetArch::Aarch64,
                        virtio_input: *virtio_input,
                        iommu: *iommu,
                        qemu_binary: cli.qemu_binary.as_deref(),
                        display_backend: display_backend.as_deref(),
                        qemu_extra,
                        capture: initial_export_capture_dir.is_some(),
                        virtio_blk: virtio_blk.is_some() || virtio_blk_extra.is_some(),
                    },
                    &profile,
                )?;
                let disk = desktop_run::disk_path(
                    desktop_disk.as_deref(),
                    &root,
                    &crate::paths::out_paths::resolve_out_dir(),
                );
                let state = disk.as_deref().map(desktop_run::prepare_disk).transpose()?;
                if let Some(features) =
                    desktop_run::desktop_kernel_features(!*release, &environment)
                {
                    crate::env::mutation::set_var("KAGIROI_KERNEL_FEATURES", features);
                }
                let current = std::env::var("DISPLAYOS_FEATURES").ok();
                match desktop_run::displayos_features(current.as_deref(), profile.gpu) {
                    Some(features) if features.is_empty() => {
                        crate::env::mutation::remove_var("DISPLAYOS_FEATURES")
                    }
                    Some(features) => crate::env::mutation::set_var("DISPLAYOS_FEATURES", features),
                    None => {}
                }
                if let Some(path) = &profile.library_search_path {
                    crate::env::mutation::set_var("DYLD_FALLBACK_LIBRARY_PATH", path);
                }
                // A 1x build is always independent of the ambient scale.
                match desktop_run::scale_build_value(scale) {
                    Some(quarters) => crate::env::mutation::set_var(
                        libos_common::display_scale::BUILD_ENV,
                        quarters,
                    ),
                    None => {
                        crate::env::mutation::remove_var(libos_common::display_scale::BUILD_ENV)
                    }
                }
                // The receiver is compiled in only for a run that feeds it.
                match host_view {
                    Some(_) => {
                        crate::env::mutation::set_var(cmd::desktop_host_view::BUILD_ENV, "1")
                    }
                    None => crate::env::mutation::remove_var(cmd::desktop_host_view::BUILD_ENV),
                }
                println!("{}", profile.summary());
                if !scale.is_one() {
                    println!("🔍 desktop: scale={scale}");
                }
                println!("{}", desktop_run::disk_summary(disk.as_deref().zip(state)));
                if *with_net && disk.is_none() {
                    profile.device = profile.device.replace("addr=0x7,", "addr=0x5,");
                }
                desktop_disk_image = disk;
                Some(profile)
            } else {
                None
            };
            if desktop_profile.is_none()
                && cli.arch == TargetArch::Aarch64
                && !*headless
                && !*pci_iommu_input
                && initial_export_capture_dir.is_none()
                && !qemu_extra.iter().any(|arg| arg.contains("virtio-gpu"))
            {
                println!(
                    "ℹ️ この起動には DisplayOS が初期化する表示デバイス（IOMMU 配下の PCI virtio-gpu）がなく、画面は inactive のままです。デスクトップを見るには `run --desktop` を使ってください。"
                );
            }
            let run_context = cmd::run::RunContext {
                qemu_gdb_capture: qemu_gdb_capture.clone(),
                arch: cli.arch,
                qemu_binary: desktop_profile
                    .as_ref()
                    .and_then(|p| p.qemu_binary.clone())
                    .or_else(|| cli.qemu_binary.clone()),
            };
            let run_args = cmd::run::RunCommandArgs {
                release: *release,
                serial_input: *serial_input,
                smp: *smp,
                no_build: *no_build,
                qemu_debug: *qemu_debug,
                res,
                display_backend: desktop_profile
                    .as_ref()
                    .and_then(|p| p.display_backend.clone())
                    .or_else(|| display_backend.clone()),
                virtio_blk: virtio_blk.clone(),
                virtio_blk_extra: virtio_blk_extra.clone(),
                with_net: *with_net,
                net_isolated: *net_isolated,
                hostfwd_udp: hostfwd_udp.clone(),
                net_dump: net_dump.clone(),
                virtio_input: *virtio_input,
                pci_iommu_input: *pci_iommu_input || desktop_profile.is_some(),
                desktop: desktop_profile.is_some(),
                host_view,
                iommu: *iommu,
                qemu_extra: qemu_extra
                    .iter()
                    .cloned()
                    .chain(desktop_profile.iter().flat_map(|p| p.qemu_args()))
                    .chain(cmd::desktop_run::disk_qemu_args(
                        desktop_disk_image.as_deref(),
                    )?)
                    .collect(),
                headless: *headless,
                timeout: *timeout,
                summary: *summary,
                qmp_exec: qmp_exec.clone(),
                screendump_seq: screendump_seq.clone(),
                screendump_interval: *screendump_interval,
                screendump_count: *screendump_count,
                autoscript: autoscript.clone(),
                autoscript_delay: *autoscript_delay,
                auto_unlock: *auto_unlock,
                qmp_cmd: qmp_cmd.clone(),
                auto: false,
                storage_preset: false,
                verify_serial: false,
                verify_scenario: Vec::new(),
            };
            if let Some(dir) = initial_export_capture_dir.as_deref() {
                let fixed_debugger = if initial_export_hello_hotload_capsule.is_some() {
                    qemu::gdb_capture::prepare_initial_export_hello_hotload(
                        &run_context,
                        &run_args,
                    )?
                } else if *initial_export_gpu_probe
                    || *initial_export_gpu_arm_close
                    || *initial_export_gpu_mapped_dma
                    || *initial_export_gpu_frame_cycle
                    || *initial_export_gpu_scanout
                    || *initial_export_gpu_negative_fault
                {
                    qemu::gdb_capture::prepare_initial_export_gpu(&run_context, &run_args)?
                } else {
                    None
                };
                let (_, capture_args) = cmd::run::initial_export_capture_display(
                    &run_args,
                    *initial_export_dawn_visual,
                )?;
                cmd::run::validate_initial_export_capture_invocation(
                    &run_context,
                    &capture_args,
                    dir,
                    codex_native_package.as_deref(),
                    dev_service_hotload.is_some()
                        || std::env::var_os(cmd::dev_hotload::DEV_SERVICE_HOTLOAD_ENV).is_some(),
                    fixed_debugger.as_ref(),
                )?;
                if initial_export_hello_hotload_capsule.is_some() {
                    cmd::hello_hotload_workload::validate_profile(cli.arch, *release)?;
                    cmd::hello_hotload_workload::validate_environment()?;
                } else {
                    cmd::run::validate_capture_profile_environment(
                        std::env::vars_os(),
                        *initial_export_dawn_visual,
                    )?;
                }
            }
            if let Some(path) = codex_native_package.as_ref() {
                crate::env::mutation::set_var("KAGIROI_CODEX_NATIVE_PACKAGE", path);
            }
            if let Some(service) = dev_service_hotload.as_ref() {
                crate::env::mutation::set_var(
                    cmd::dev_hotload::DEV_SERVICE_HOTLOAD_ENV,
                    service.as_str(),
                );
            }
            let regen_mode = if *no_build {
                cmd::regen::RegenMode::CheckOnly
            } else {
                cmd::regen::RegenMode::RegenIfNeeded
            };
            cmd::regen::ensure_codegen(Path::new("kxps.toml"), Path::new("gen"), regen_mode)?;
            if let Some(dir) = initial_export_capture_dir.as_ref() {
                cmd::run::run_initial_export_capture_command(
                    run_context,
                    run_args,
                    dir.clone(),
                    *initial_export_presentable_surface_probe,
                    *initial_export_presentable_surface_channel,
                    *initial_export_hello_probe,
                    *initial_export_mmio_probe,
                    if *initial_export_gpu_frame_cycle {
                        Some(abi::gpu_arm::Mode::FrameCycleClose)
                    } else if *initial_export_gpu_negative_fault {
                        Some(abi::gpu_arm::Mode::NegativeFaultClose)
                    } else if *initial_export_gpu_scanout {
                        Some(abi::gpu_arm::Mode::ScanoutClose)
                    } else if *initial_export_gpu_mapped_dma {
                        Some(abi::gpu_arm::Mode::MappedDmaClose)
                    } else if *initial_export_gpu_arm_close {
                        Some(abi::gpu_arm::Mode::ArmClose)
                    } else if *initial_export_gpu_probe {
                        Some(abi::gpu_arm::Mode::CpuClose)
                    } else {
                        None
                    },
                    initial_export_hello_hotload_capsule.clone(),
                    *initial_export_keyboard_probe,
                    *initial_export_dawn_visual,
                    dawn_script.clone(),
                )
                .await?;
            } else {
                cmd::run::run_command(run_context, run_args).await?;
            }
        }
        Commands::GuestImageLineage {
            experiment,
            artifact_dir,
        } => {
            storage::guest_boot_trial::lineage::run(
                experiment,
                artifact_dir,
                cli.arch,
                cli.qemu_binary.clone(),
            )
            .await?;
        }
        Commands::GuestImageProbe {
            task,
            build_dir,
            artifact_dir,
        } => {
            storage::guest_boot_trial::probe(
                task,
                build_dir,
                artifact_dir,
                cli.arch,
                cli.qemu_binary.clone(),
            )
            .await?;
        }
        Commands::GuestImageRebuild {
            source,
            task,
            build_dir,
            artifact_dir,
        } => {
            storage::guest_boot_trial::rebuild(
                *source,
                task,
                build_dir,
                artifact_dir,
                cli.arch,
                cli.qemu_binary.clone(),
            )
            .await?;
        }
        #[cfg(unix)]
        Commands::GuestProcMacroSeed { task, build_dir } => {
            cmd::build::proc_macro_seed::import(task, build_dir)?
        }
        #[cfg(unix)]
        Commands::GuestBootSelector { state, out, action } => {
            storage::boot_selector::run(
                state,
                out.as_deref(),
                action,
                cli.arch,
                cli.qemu_binary.clone(),
            )
            .await?
        }
        #[cfg(unix)]
        Commands::GuestImageRestore {
            task,
            capsule,
            artifact_dir,
            max_output_bytes,
        } => {
            let report = storage::guest_boot_trial::restore::run(
                task,
                capsule,
                artifact_dir,
                *max_output_bytes,
                cli.arch,
            )?;
            println!("{report}");
        }
        #[cfg(unix)]
        Commands::GuestServiceRestore(args) => println!("{}", args.run(cli.arch)?),
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Commands::GuestImageKex(args) => println!("{}", args.run(cli.arch)?),
        Commands::GuestImageTrial {
            task,
            build_dir,
            artifact_dir,
            register_for_dev_loop,
        } => {
            storage::guest_boot_trial::run(
                task,
                build_dir,
                artifact_dir,
                *register_for_dev_loop,
                cli.arch,
                cli.qemu_binary.clone(),
            )
            .await?;
        }
        Commands::GuestBuildVolume {
            codegen_only,
            source,
            artifact_dir,
        } => {
            if source.initial_uses_updater_seed()? {
                cmd::build::require_current_updater_seed()?;
            }
            cmd::run::guest_build_volume(
                *source,
                *codegen_only,
                cli.arch,
                cli.qemu_binary.clone(),
                artifact_dir.clone(),
            )
            .await?;
        }
        Commands::StoragePersist {
            release,
            no_build,
            scenario,
            artifact_dir,
            timeout,
        } => {
            storage::persist_reboot::run_storage_persist(
                storage::persist_reboot::StoragePersistArgs {
                    arch: cli.arch,
                    qemu_binary: cli.qemu_binary.clone(),
                    release: *release,
                    no_build: *no_build,
                    scenario: *scenario,
                    artifact_dir: artifact_dir.clone(),
                    timeout_secs: *timeout,
                },
            )
            .await?;
        }
        Commands::DesktopHome { action } => storage::desktop_home::run(action)?,
        Commands::Clippy {
            release,
            all_targets,
            all_features,
            workspace,
            full,
        } => {
            cmd::build::run_clippy(
                cli.arch,
                *release,
                *all_targets,
                *all_features,
                *workspace,
                *full,
            )?;
        }
        Commands::VerifySerial {
            input,
            require,
            forbid,
            min_hits,
            json_out,
        } => {
            cmd::verify::verify_serial(
                input,
                require.as_slice(),
                forbid.as_slice(),
                *min_hits,
                json_out.as_deref(),
            )?;
        }
        Commands::Soak {
            release,
            no_build,
            timeout,
            screendump_seq,
            screendump_interval,
            screendump_count,
            min_unique_hashes,
            virtio_blk,
            headless,
        } => {
            let regen_mode = if *no_build {
                cmd::regen::RegenMode::CheckOnly
            } else {
                cmd::regen::RegenMode::RegenIfNeeded
            };
            cmd::regen::ensure_codegen(Path::new("kxps.toml"), Path::new("gen"), regen_mode)?;
            cmd::soak::run_soak(
                cmd::run::RunContext {
                    qemu_gdb_capture: None,
                    arch: cli.arch,
                    qemu_binary: cli.qemu_binary.clone(),
                },
                cmd::soak::SoakCommandArgs {
                    release: *release,
                    no_build: *no_build,
                    timeout: *timeout,
                    screendump_seq: screendump_seq.clone(),
                    screendump_interval: *screendump_interval,
                    screendump_count: *screendump_count,
                    min_unique_hashes: *min_unique_hashes,
                    virtio_blk: virtio_blk.clone(),
                    headless: *headless,
                },
            )
            .await?;
        }
        Commands::WasmPolicy {
            release,
            out_dir,
            shadow,
            shadow_timeout,
        } => {
            cmd::wasm::run_wasm_policy_cmd(
                cli.arch,
                cli.qemu_binary.clone(),
                *release,
                out_dir.as_path(),
                *shadow,
                *shadow_timeout,
            )
            .await?;
        }
        Commands::WasmWebDemo {
            release,
            out_dir,
            shadow,
            serve,
            port,
        } => {
            cmd::wasm::build_web_demo(
                cli.arch,
                *release,
                out_dir.as_path(),
                *serve,
                *port,
                *shadow,
                cli.qemu_binary.clone(),
            )
            .await?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    mod ci_inputs;

    use super::{Cli, Commands, apply_displayos_feature_override, apply_kernel_feature_override};
    use clap::Parser;
    use std::env;
    use std::fs;
    use std::path::PathBuf;
    use std::thread;

    static ENV_TEST_GUARD: crate::env::mutation::TestEnvLock =
        crate::env::mutation::TestEnvLock::new();

    struct EnvGuard {
        key: &'static str,
        prev: Option<String>,
    }

    impl EnvGuard {
        fn new(key: &'static str) -> Self {
            Self {
                key,
                prev: env::var(key).ok(),
            }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            if let Some(v) = &self.prev {
                crate::env::mutation::set_var(self.key, v);
            } else {
                crate::env::mutation::remove_var(self.key);
            }
        }
    }

    fn run_with_large_stack<F>(f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(f)
            .expect("failed to spawn test thread")
            .join()
            .expect("test thread panicked");
    }

    #[test]
    fn the_command_line_definition_is_consistent() {
        run_with_large_stack(|| <Cli as clap::CommandFactory>::command().debug_assert());
    }

    #[test]
    fn cli_parses_run_codex_native_package() {
        run_with_large_stack(|| {
            let cli = Cli::try_parse_from([
                "xtask",
                "run",
                "--codex-native-package",
                "out/review/official-codex-linux-arm64-payload-v1/openai-codex-0.137.0-linux-arm64.tgz",
            ])
            .unwrap();
            match cli.command {
                Commands::Run {
                    codex_native_package,
                    ..
                } => {
                    assert_eq!(
                        codex_native_package,
                        Some(PathBuf::from(
                            "out/review/official-codex-linux-arm64-payload-v1/openai-codex-0.137.0-linux-arm64.tgz"
                        ))
                    );
                }
                other => panic!(
                    "unexpected command parsed: {:?}",
                    std::mem::discriminant(&other)
                ),
            }
        });
    }

    #[test]
    fn options_that_exclude_or_need_each_other_are_refused() {
        run_with_large_stack(|| {
            let parses = |line: &str| {
                Cli::try_parse_from(["xtask"].into_iter().chain(line.split_whitespace())).is_ok()
            };
            const CAPTURE: &str = "--arch aarch64 run --no-build --headless --timeout 60 \
                --initial-export-capture-dir out/review/probe";
            const SURFACE: &str = "--initial-export-presentable-surface-probe";
            const VISUAL: &str = "--initial-export-dawn-visual";
            for allowed in [
                "run --desktop --desktop-disk none --scale 1.5",
                "run --desktop --workbench 127.0.0.1:12081 --session-ends-unix-ms 1",
                "--arch aarch64 run --no-build --pci-iommu-input",
                CAPTURE,
                &format!("{CAPTURE} {VISUAL}"),
                &format!("{CAPTURE} {SURFACE} --initial-export-presentable-surface-channel"),
            ] {
                assert!(parses(allowed), "{allowed}");
            }
            for refused in [
                "run --desktop-disk a.img",
                "run --scale 1.5",
                "run --workbench 127.0.0.1:12081",
                "run --desktop --session-ends-unix-ms 1",
                "--arch aarch64 run --pci-iommu-input --virtio-input",
                // A probe is read only through the capture route.
                "run --initial-export-dawn-visual",
                "run --initial-export-mmio-probe",
                "run --initial-export-hello-probe",
                "--arch aarch64 run --initial-export-presentable-surface-probe",
                &format!("{CAPTURE} --initial-export-presentable-surface-channel"),
                &format!("{CAPTURE} {VISUAL} --screendump-seq custom.png"),
                &CAPTURE.replace("--no-build", ""),
                &CAPTURE.replace("--headless", ""),
                &CAPTURE.replace("--timeout 60", ""),
            ] {
                assert!(!parses(refused), "{refused}");
            }
            // The capture never carries the network or a package.
            for other in ["--with-net", "--codex-native-package unused.tgz"] {
                assert!(!parses(&format!("{CAPTURE} {other}")), "{other}");
            }
            for other in ["--with-net", "--initial-export-keyboard-probe", SURFACE] {
                assert!(!parses(&format!("{CAPTURE} {VISUAL} {other}")), "{other}");
            }
            let probes = [
                "--initial-export-gpu-probe",
                "--initial-export-gpu-arm-close",
                "--initial-export-gpu-frame-cycle",
                "--initial-export-mmio-probe",
                "--initial-export-hello-probe",
                SURFACE,
            ];
            for (at, first) in probes.iter().enumerate() {
                assert!(parses(&format!("{CAPTURE} {first}")), "{first}");
                for second in &probes[at + 1..] {
                    let line = format!("{CAPTURE} {first} {second}");
                    assert!(!parses(&line), "{line}");
                }
            }
            for other in [
                VISUAL,
                "--initial-export-gpu-mapped-dma",
                "--initial-export-gpu-scanout",
                "--initial-export-gpu-negative-fault",
            ] {
                let line = format!("{CAPTURE} --initial-export-gpu-frame-cycle {other}");
                assert!(!parses(&line), "{line}");
            }
        });
    }

    #[test]
    fn kernel_feature_override_sets_and_clears_env() {
        let _lock = ENV_TEST_GUARD
            .lock()
            .expect("process environment test lock");
        let _guard1 = EnvGuard::new("KAGIROI_KERNEL_FEATURES");
        let _guard2 = EnvGuard::new("KAGIROI_FEATURES");

        apply_kernel_feature_override(&Some("feat1,feat2".to_string()));
        assert_eq!(env::var("KAGIROI_KERNEL_FEATURES").unwrap(), "feat1,feat2");
        assert_eq!(env::var("KAGIROI_FEATURES").unwrap(), "feat1,feat2");

        apply_kernel_feature_override(&Some("".to_string()));
        assert!(env::var("KAGIROI_KERNEL_FEATURES").is_err());
        assert!(env::var("KAGIROI_FEATURES").is_err());
    }

    #[test]
    fn displayos_feature_override_sets_and_clears_env() {
        let _lock = ENV_TEST_GUARD
            .lock()
            .expect("process environment test lock");
        let _guard = EnvGuard::new("DISPLAYOS_FEATURES");

        apply_displayos_feature_override(&Some("ui,fast".to_string()));
        assert_eq!(env::var("DISPLAYOS_FEATURES").unwrap(), "ui,fast");

        apply_displayos_feature_override(&Some("".to_string()));
        assert!(env::var("DISPLAYOS_FEATURES").is_err());
    }

    #[test]
    fn x64_collection_requires_the_offline_development_desktop() {
        run_with_large_stack(|| {
            let base = ["xtask", "--arch", "aarch64", "run", "--x64-guest", "tools"];
            assert!(Cli::try_parse_from(base).is_err());
            let args = |extra: &'static str| base.into_iter().chain(["--desktop", extra]);
            assert!(
                matches!(Cli::try_parse_from(args("--cpp-guest")).unwrap().command,
                Commands::Run { cpp_guest: true, x64_guest: Some(label), .. } if label == "tools")
            );
            for conflict in ["--with-net", "--no-build", "--windows-guest", "--release"] {
                assert!(Cli::try_parse_from(args(conflict)).is_err(), "{conflict}");
            }
        });
    }

    /// These handlers are compiled only for the target, so no host test can run
    /// them. The order below is what keeps a caller without the right from
    /// reading, claiming or mapping anything.
    #[test]
    fn target_only_handlers_check_authority_before_any_effect() {
        const TRAP: &str = "kernel/src/arch/aarch64/syscall/trap_entry.rs";
        const WAIT: &str = "kernel/src/arch/aarch64/syscall/wait_memcpy_reclaim.rs";
        const CLAIM: [&str; 5] = [
            "prepare_u",
            "match prepare_exo_claim_publication(",
            "publication.receipt()",
            "user_output.copy_exact(bytes)",
            "publication.commit()",
        ];
        const PFN: [&str; 2] = ["checked_physical_pfn_range_v2(", "checked_pfn_res_v2("];
        const ADDRESS_THEN_CAPABILITY: [&str; 2] = [
            "ExactPageTableMutationAuthorityV1::capture",
            "ExactCapabilityMutationAuthorityV1::capture",
        ];
        let cases: &[(&str, &str, &str, &[&str])] = &[
            (
                TRAP,
                "syscall::SYS_EXO_EVENT_SIGNAL => {",
                "syscall::SYS_EXO_EVENT_QUERY => {",
                &[
                    "crate::cap::verify(&kcap)",
                    "cap::table::contains(pid, res)",
                    "cap.rights & RIGHT_W",
                    "event::tx::signal_event(",
                ],
            ),
            (
                TRAP,
                "syscall::SYS_EXO_EVENT_QUERY => {",
                "\n            syscall::",
                &["cap::table::contains(pid, res)", "event::tx::query_stats("],
            ),
            (
                "kernel/src/arch/aarch64/syscall/prelude_sched.rs",
                "fn sys_sched_preempt_event_query(",
                "fn sys_sched_preempt_event_ack(",
                &[
                    "acquire_preempt_event_consumer_authority(",
                    "query_preempted_event(core_id)",
                    "prepare_preempted_event_query(event, &authority)",
                    "copy_bytes_to_user(out_ptr, bytes)",
                    "prepared.commit()",
                ],
            ),
            (
                "kernel/src/arch/aarch64/syscall/stats_cap_iommu.rs",
                "fn sys_exo_claim(",
                "fn sys_exo_grant(",
                &CLAIM,
            ),
            (
                "kernel/src/arch/x86_64/syscall/handlers/user_copy_dma.rs",
                "fn sys_exo_claim(",
                "pub(super) fn sys_exo_register_dma(",
                &CLAIM,
            ),
            (
                WAIT,
                "fn sys_exo_page_map(",
                "fn sys_exo_pt_commit(",
                &ADDRESS_THEN_CAPABILITY,
            ),
            (
                WAIT,
                "fn sys_exo_pt_commit(",
                "fn sys_exo_reclaim_poll(",
                &ADDRESS_THEN_CAPABILITY,
            ),
            (
                TRAP,
                "syscall::SYS_EXO_MAP_CAPS => {",
                "syscall::SYS_EXO_CACHE_MAINT => {",
                &ADDRESS_THEN_CAPABILITY,
            ),
            (
                "kernel/src/arch/aarch64/syscall/entry_resume_alloc_handoff.rs",
                "\nfn enroll_linux_image(",
                "\n}\n",
                &[
                    "RootMutationAuthorityV1::capture_with_additional(request, &[])",
                    "linux_prepare_proc_image_with(",
                    "prepared.commit()",
                ],
            ),
            (
                "kernel/src/arch/aarch64/paging.rs",
                "fn alloc_user_pagetables() -> Option<UnpublishedUserPageTablesOwnerV1>",
                "\n}\n",
                &[
                    "l2_userhi12_ptr as *mut u8",
                    "l2_userhi13_ptr as *mut u8",
                    "set_table_phys(l1_low_ptr, 12",
                ],
            ),
            (
                "kernel/src/exo/arch/aarch64.rs",
                "pub(crate) fn prepare_exo_claim_publication(",
                "\npub fn exo_grant(",
                &[
                    "generic_claim_is_unconditionally_denied(res)",
                    "return Err(ExoErr::Perm)",
                    ".claim_existing_with_publication_custody(res, pid)",
                ],
            ),
            (
                "kernel/src/exo/arch/x86_64.rs",
                "pub(crate) fn prepare_exo_claim_publication(",
                "\npub fn exo_grant(",
                &[
                    "generic_claim_is_unconditionally_denied(res)",
                    "return Err(ExoErr::Perm)",
                    ".claim_existing_with_publication_custody(res, pid)",
                ],
            ),
            (
                "kernel/src/arch/aarch64/entry.rs",
                "unsafe fn setup_bootinfo(",
                "draw_aarch64_boot_progress_panel(ram_pool_phys",
                &PFN,
            ),
            (
                "kernel/src/memory/arch/x86_64.rs",
                "pub fn register_fb_pfns_raw",
                "pub fn register_irq_line_raw",
                &PFN,
            ),
            (
                "kernel/src/exo/arch/aarch64.rs",
                "pub fn exo_revoke_self(",
                "\npub(crate) fn release_owned_resource_publication(",
                &[
                    "if !rights.contains(Rights::S)",
                    "contains_exact(pid, *cap)",
                ],
            ),
            (
                "kernel/src/exo/arch/x86_64.rs",
                "pub fn exo_revoke_self(",
                "\npub(crate) fn release_owned_resource_publication(",
                &[
                    "if !rights.contains(Rights::S)",
                    "contains_exact(pid, *cap)",
                ],
            ),
        ];
        let root = crate::env::workspace_context::test_source_root();
        for (path, start, end, steps) in cases {
            let source = fs::read_to_string(root.join(path)).expect(path);
            let (_, body) = source.split_once(start).expect(start);
            let (mut rest, _) = body.split_once(end).expect(end);
            for step in *steps {
                let at = rest.find(step).unwrap_or_else(|| {
                    panic!("{path} `{start}`: `{step}` is missing or too early")
                });
                rest = &rest[at + step.len()..];
            }
        }
    }
}
