# スクリプトの案内

**変更を送るだけなら、ここのスクリプトを直接使うことはほとんどありません。** 入口はリポジトリ直下の `python3 dev.py` です。手順は [CONTRIBUTING.md](../CONTRIBUTING.md) にあります。

*You rarely need these files to contribute. Start with `python3 dev.py`; the table below lists the few scripts a contributor runs directly.*

## 変更を送る人が使うもの

| ファイル | 使う場面 |
| --- | --- |
| [setup_macos.sh](setup_macos.sh)、[setup_linux.sh](setup_linux.sh)、[setup_windows.ps1](setup_windows.ps1) | 開発に使う道具を入れる。Windows では [WSL を別途用意](../docs/howto/windows_setup.md#canonical-wsl-project-entrypoint)し、その中で `setup_linux.sh` を実行する。`setup_windows.ps1` は Windows 用の任意の道具だけを入れる |
| [public_source/checkout.py](public_source/checkout.py) | 書庫で配ったソースの中身を確かめ、Git の履歴を始める |
| [kagiroi_broker_install.py](kagiroi_broker_install.py) | cargo を起動する broker を、この作業フォルダに入れ直す。broker が「入力が変わった」と止まった時に使う |
| [kagiroi_kernel_ledger.py](kagiroi_kernel_ledger.py) | `kernel/` を変えた後に、台帳を合わせる |
| [kagiroi_dev_cycle.py](kagiroi_dev_cycle.py) | macOS で、変更に対応する検査を選んで実行する。`dev.py check` と `dev.py run` が中で使う |
| [build_compat_rootfs.py](build_compat_rootfs.py) | Linux アプリ用の書庫を作る。[ビルドと起動の手順](../docs/ops/runbooks/build-and-run-runbook.md)に使い方がある |

## そのほかの分類

名前の `kagiroi_` は省きます。

| 名前 | 用途 |
| --- | --- |
| `check_identity`、`cargo_check.sh`、`runbook_command_scan`、`host_gate_unittest`、`rustfmt_in_place`、`linux_boot_defaults`、`host_python_bytecode_check`、`measure_build.py` | 名前と版、手順書に書いたコマンド、書式などの検査と、ビルド時間の測定 |
| `public_source/export.py` | 履歴のない配布用のソースの書庫を作る。[版を出す人](../docs/ops/runbooks/release-publication.md)が使う |
| `parallel_workspace`、`lane_status`、`storage_*`、`*_lifecycle`、`guest_slot`、`host_ram_release`、`task_*`、`fixed_task_storage`、`admission_install`、`hostslot_adapter` | 1台の Mac で何人分もの作業を並べる時の、作業フォルダ、保存容量、メモリの管理 |
| `process_identity`、`*_authority`、`*_verifier` | broker と xtask が中から呼ぶ部品。直接は実行しない |
| `ime_*` | 日本語入力の辞書を作り、変換の質を測る |
| `dawn_*`、`update`、`workbench`、`internet_city` | デスクトップを動かす、録画する、起動したまま更新する、部品を作る |
| `package_dawn_web.py`、`serve_dawn_web.py`、`dawn_archive.py`、`test_dawn_archive.py`、`dawn_web_browser_test.mjs`、`browser_full_boot` | Web 版をまとめて配る、確かめる |
| `pkg_image`、`debian_browser`、`distribution_inputs` | Linux アプリ用の書庫に入れるものの準備と照合 |
| `windows_*`、`wine_arm64`、`wine/`、`wsk`、`x64_guest` | Windows アプリと x86-64 のコンソールの実験 |
| `self_host_*`、`guest_evolution`、`guest_updater_trial` | Kagiroi の中で Kagiroi を作る実験 |
| `live_checkpoint` | 保存したデスクトップのディスクと入力記録を照合する。`native_continuity_vm` が読み込む |
| `native_continuity_storage`、`storage_reader_review` | 試験用デスクトップのディスクの写しから、保存されたファイルとメモを読む。ほかのスクリプトが読み込んで使う |
| `lean_*`、`rust_lean_diagnostic` | Lean の証明を開発中に確かめる |
| `tests/` | 上のスクリプトのテスト。`python3 dev.py` と `xtask` が必要なものを選んで実行する。`test_kagiroi_kex_openssl.py` は手で動かし、KEX の署名を OpenSSL 3.5 で独立に確かめる |

研究の実験は、手で動かすものです。変更のたびの検査が呼ぶのは、一部の部品のテストだけです。実験の結果は、製品が動く根拠にしません。何が動くかは [STATUS.md](../STATUS.md) にあります。
ほかのファイルを名前で読み込むスクリプトがあります（例: `kagiroi_native_continuity_storage.py` は `kagiroi_storage_reader_review.py` を読みます）。ファイル名の検索で見つからなくても、使われていないとは限りません。
