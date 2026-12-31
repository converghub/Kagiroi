# Kagiroi OS

[English](README.en.md) · [現状](STATUS.md) · [開発への参加](CONTRIBUTING.md) · [設計資料](docs/README.md)

Kagiroi は、Rust で書いている実験段階の OS です。カーネルの役目を資源の保護と分離に絞り、画面、ファイル、通信、Linux アプリの動かし方を、カーネルの外にあるサービスとライブラリで決めることを目指しています。この作りの OS は Exokernel と呼ばれます。

まだ目標には届いていません。いまのカーネルは、試験やコメントも含めて約33万行あります。USB の入力装置、シグナル、futex、プロセスの作成と終了、名前空間、既定のスケジューリングなども、まだカーネルの中です。何が入っていて、どれを外へ移すかは、[いまカーネルにあるもの](docs/architecture/as-is/architecture.md#a162-いまカーネルにあるもの)の表にまとめています。

画面には、Kagiroi のデスクトップ環境 Dawn を使います。WebGPU の実装として知られる Dawn とは別のものです。

![Kagiroi のデスクトップ。光の粒で描いた夕日の海と時計のホームに「ファイル」の窓を開き、フォルダー、写真、文書を並べている。下にアプリを開くドックがある](docs/images/dawn-desktop.png)

起動すると、時刻に合わせて空と海の色が変わるホームが出ます。アプリは下のドックから開きます。文字を打つと、アプリ、ファイル、設定をそのまま探せます。

デスクトップで `F4` を押すと、起動中の処理を立体の街として見渡せます。下の画面は、`2` で選べる「記憶の回廊」を QEMU 上で GPU 描画したものです。

![灯りのともる楼閣と赤い橋のそばを金色の折り鶴が飛び、上空には青く光る球が浮かぶ](docs/images/dawn-city.png)

## できること

2026年12月に、Apple Silicon の Mac で、QEMU という仮想マシンのソフトを使って Arm64 版を起動し、次のことを確かめました。

- デスクトップを起動して画面に出す
- OS を起動したまま、試験用の小さなプログラムを新しい版に替えて実行し、元の版に戻す
- ファイルを保存し、再起動した後に読み戻す
- 「ファイル」の窓で、`/home` のファイルをコピー、移動、検索し、捨てたものを元に戻す
- QEMU の保存機能で、カーネルを読み込んだ起動直前の状態へ仮想マシンを戻し、そこから OS を起動し直す

OS を起動しなくても、ファイルの登録と復元、ブラウザで動く小さなデモを試せます。Apple Silicon の Mac では、デスクトップを[ブラウザで動く版](web/dawn-wasm/README.md)としてビルドし、画面、入力、メモの保存を確かめました。Linux アプリと、OS の部品を起動したまま更新する機能は開発の途中です。

## できないこと

- **ふだん使いや本番での利用**　大事なデータを置いたり、信頼できないプログラムを動かしたりしないでください。標準のビルドが信頼する署名鍵は、署名用の値まで公開しています。署名が通っても、だれが作ったかは分かりません（[SECURITY.md](SECURITY.md#署名の鍵)）。
- **実機での起動**　動かした記録がありません。
- **Linux や WSL でのデスクトップ**　デスクトップの起動は macOS だけに対応しています。Linux では、Ubuntu 24.04（Arm64）で OS のイメージをビルドし、Arm64 版を画面なしで起動するところまでを確かめました。Intel の Mac でのデスクトップは試していません。
- **x86_64 版の起動**　イメージは Linux でビルドできますが、この版を起動したことはありません。Linux アプリを動かす仕組みもありません。
- **外からの TCP 接続の待ち受け、IOMMU による保護、音の入出力**　IOMMU は、装置が読み書きできるメモリの範囲を制限する仕組みです。

確かめた日と方法、まだ確かめていない項目は[現状の一覧](STATUS.md)にあります。0.0.x の間は、カーネルとアプリの間の取り決め（ABI）やディスク形式を、予告なく変えることがあります。

## 最初のテスト

Python 3.11 以降と Git 2.28 以降があれば試せます。Rust、QEMU、仮想マシンは使いません。Apple の Command Line Tools に入っている Python は 3.9 なので、macOS では Homebrew の `brew install python` か [python.org](https://www.python.org/downloads/) で新しい版を入れてください。

```sh
git clone https://github.com/converghub/Kagiroi.git
cd Kagiroi
python3 dev.py
```

製品情報、ライセンス、同梱物のハッシュ、文書のリンクを調べます。最後に「初回テストに合格しました」と表示されれば成功です。GitHub の「Download ZIP」で取得したソースは Git の記録を含まないので、`setup` から先には使えません。

次に試せるものは下の表のとおりです。`setup` から先は、[必要なもの](#1-必要なものを入れる)を入れてから使います。

| コマンド | 内容 | 時間 | `out/` の容量 |
| --- | --- | --- | --- |
| `python3 dev.py` | 最初のテスト | 1秒 | なし |
| `python3 dev.py setup` | Rust で動かす準備 | 40秒 | 0.2 GB |
| `python3 dev.py example` | ファイルを登録し、削除してから復元する | 15秒 | 0.5 GB |
| `python3 dev.py pkg` | パッケージ形式と道具の全テスト | 20秒 | 0.6 GB |
| `python3 dev.py web` | Web 版 Dawn の[単体テスト](CONTRIBUTING.md#web-版のテスト) | 45秒 | 0.9 GB |
| `python3 dev.py demo` | [小さなデモ](web/wasm-web-demo/README.md)を `127.0.0.1:8080` で開く（macOS、Linux） | 1分半 | 4.8 GB |
| `python3 dev.py desktop` | [デスクトップ](#デスクトップを試す)を起動する（macOS）。先に `--prepare-only` を実行しておく | 4分半 | 17 GB |

`web` と `demo` を使う前に、`rustup target add wasm32-unknown-unknown` を1回実行します。`web` には Node.js 22.13 以降も必要です。Ubuntu 24.04 が配る Node.js は 18 なので、`web` には使えません。`demo` は Ctrl+C で止めるまで開いたままで、その間もほかのコマンドを使えます。

時間は、M4 Max の Mac で新しく複製したソースを使って測った目安です。容量は、上から順に実行したときの累計です。依存パッケージは取得済みだったので、初めての環境ではダウンロードの時間が加わります。起動用の書庫と Debian パッケージのキャッシュは `dist/compat/` にあり、表の容量には含みません。`out/` には生成物とデスクトップで保存したファイルの両方があります。消す前に必要なファイルを退避してください。消した後は `setup` からやり直します。

## Rust で動かす

### 1. 必要なものを入れる

Git、Python、Rustup、C/C++ コンパイラがそろっていれば、[Rust の版をそろえる](#rust-の版をそろえる)だけで済みます。Linux では、pkg-config と OpenSSL の開発用ファイルも使います。足りないときは、使っている環境のスクリプトを読んでから実行してください。

| 環境 | 準備 |
| --- | --- |
| macOS | Command Line Tools（`xcode-select --install`）と Homebrew を入れてから、`./scripts/setup_macos.sh --host-only` を実行します。 |
| Linux | 一般ユーザーで `./scripts/setup_linux.sh --host-only` を実行します。途中で `sudo` を使います。Arch Linux ではシステム全体も更新します。 |
| Windows | [WSL の手順（英語）](docs/howto/windows_setup.md#canonical-wsl-project-entrypoint)で Linux の環境を用意し、Linux と同じ手順で進めます。 |

どちらのスクリプトも、このフォルダに設定した `rustup override` を解除して、[決まった版の Rust](rust-toolchain.toml) を入れます。うまくいかないときは [Issue](https://github.com/converghub/Kagiroi/issues) で教えてください。

Linux の手順は、入れたばかりの Ubuntu 24.04（Arm64 の仮想マシン、6コア、メモリ 12 GB）で、準備から `demo` まで通して確かめました。`web` は試していません。かかった時間などは、ダウンロードを含めて次のとおりです。

| 手順 | 時間 | ダウンロード | 使ったディスク |
| --- | --- | --- | --- |
| `./scripts/setup_linux.sh --host-only` | 40秒 | 0.3 GB | 1.7 GB |
| `setup` | 30秒 | 0.04 GB | 0.3 GB |
| `example` と `pkg` | 20秒 | 0.01 GB | 0.5 GB |
| Wasm の追加と `demo` | 1分半 | 0.05 GB | 4.6 GB |

ほかのディストリビューション、x86_64 の Linux、WSL では、通して試していません。

#### Rust の版をそろえる

上のスクリプトを使わないときは、次の行で、決まった版の Rust と必要な部品を入れます。

```sh
rustup toolchain install nightly-2026-02-04 --profile minimal --component rustfmt,clippy,rust-src,llvm-tools-preview --target x86_64-unknown-none,x86_64-unknown-linux-gnu,aarch64-unknown-none
```

### 2. broker を入れる

broker は、Cargo や QEMU を起動し、使ったソースと条件を記録する道具です。このフォルダの中だけに入ります。初回はネット接続が必要です。

```sh
if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
python3 dev.py setup
```

1行目は、Cargo と Rustup を使えるようにする設定です。ターミナルを新しく開いたら、もう一度実行してください。

ソースを更新した後に `broker_entry_` で始まるエラーが出たら、`setup` をもう一度実行します。`broker_entry_install_inputs_dirty` と出たときは、[broker の材料になるファイル](xtask/support/broker-entry.v1.json)に未コミットの変更があります。コミットしてからやり直してください。

broker を通さない `cargo` や、エディタの rust-analyzer が同じソースをビルドしている間は、broker は始めずに止まるか、終わるのを待ちます。

### 3. ファイルを復元してみる

```sh
python3 dev.py example
```

[greeting.txt](tools/kagiroi_pkg_tool/examples/greeting.txt) をパッケージにして一時フォルダに登録し、削除してから以前の世代に戻します。戻した内容が元のファイルと同じなら成功です。操作を1つずつ試すときは[パッケージの道具の説明](tools/kagiroi_pkg_tool/README.md)を読んでください。

## デスクトップを試す

macOS だけで使えます。確かめたのは Apple Silicon の Mac だけです。ソースは、親フォルダも含めて空白のないパスに置いてください。`demo` も同じです。先に `./scripts/setup_macos.sh` を `--host-only` なしで実行し、QEMU とファームウェアを入れます。`python3 dev.py setup` も済ませておきます。

```sh
python3 dev.py desktop --prepare-only
python3 dev.py desktop
```

1つ目のコマンドは、Debian のパッケージを約 0.1 GB 取得し、起動に使う約 0.3 GB の書庫を作ります。2つ目は OS をビルドして QEMU の窓で起動します。窓が開くまで、初回は M4 Max の Mac で4分半ほどかかり、`out/` は約 17 GB になります。仮想マシンは Mac のメモリを約 2 GB 使います。保存したファイルは `out/desktop/disk.img` に残ります。

はじめて起動すると、場所、キーボードの配列、見た目を選ぶ案内が出ます。時計は、選んだ場所の時刻になります。後から変えるときは、ドックの「設定」を開いてください。

デスクトップは、ビルドを含めて4時間たつと自動で終わります。もっと長く使うときは、`python3 dev.py desktop --timeout-secs 28800` のように秒数を指定します。

- 画面の大きさや描画の方法を変えるときは、[表示と入力の手順](docs/ops/runbooks/qemu-input-runbook.md#デスクトップを人が使う起動)を読んでください。
- Dawn をブラウザで開くときは、[Web 版の手順](web/dawn-wasm/README.md#ビルドとローカル起動)を読んでください。追加の道具が必要です。
- Linux では、Ubuntu 24.04（Arm64）で OS のイメージをビルドし、Arm64 版を画面なしで起動するところまでを確かめました。[Linux でのビルドの手順（英語）](docs/ops/runbooks/build-and-run-runbook.md#build-on-linux)を読んでください。

## ソースの読み方

| フォルダ | 内容 |
| --- | --- |
| [boot](boot/src/main.rs)、[kernel](kernel/src/main.rs)、[abi](abi/src/lib.rs) | ブートローダー、カーネル、カーネルとアプリの間の取り決め |
| [libraryOS](libraryOS/README.md) | 画面、保存、通信などのサービスと、Linux アプリを動かすライブラリ |
| [apps](apps/)、[web](web/) | OS で動くアプリと、ブラウザで動く版 |
| [crates](crates/)、[tools](tools/) | 共通の部品と、パッケージや broker などの道具 |
| [xtask](xtask/)、[scripts](scripts/)、[gen](gen/) | ビルドと検査の道具、手順のスクリプト、`kxps.toml` から作った設定 |
| [tests](tests/)、[kagiroi_test](kagiroi_test/) | 試験の材料と、カーネル試験の補助 |
| [docs](docs/README.md) | 設計資料、仕様、開発と検査の手順 |

起動の流れは、[ブート](boot/src/main.rs)、[カーネル](kernel/src/main.rs)、[OrchestratorOS](libraryOS/orchestratoros/src/main.rs) の順に読むと追えます。全体の作りは[全体設計](docs/architecture/as-is/architecture.md)、コードに出てくる言葉は[用語集](docs/reference/glossary.md)にあります。`AGENTS.md` は AI の作業者向けの規則です。人は [CONTRIBUTING.md](CONTRIBUTING.md) を読んでください。

## ソース書庫から始める場合

Git で取得したなら、この節は不要です。`kagiroi-source.tar.gz` を受け取ったときは、渡した人が示す SHA-256 と照合してから、新しいフォルダに展開します。

```sh
shasum -a 256 kagiroi-source.tar.gz  # Linux では sha256sum も使えます
mkdir kagiroi-work &&
  tar -xzf kagiroi-source.tar.gz -C kagiroi-work &&
  cd kagiroi-work/kagiroi &&
  python3 -I -S -B scripts/public_source/checkout.py --init-git
```

最後のコマンドは、ファイルの過不足と内容を調べ、展開したソースだけの最初のコミットを作ります。`.git` や余分なファイルがあると止まります。検査だけなら `--init-git` を外します。終わったら、そのまま `python3 dev.py` を実行して[最初のテスト](#最初のテスト)に進んでください。

## Kagiroi が目指すもの

人の生活と仕事を支えながら、経験を記憶や技能として積み重ね、自分自身の機能も育てていく OS を目指しています。記憶を残すかどうかは使う人が決め、後から見直し、訂正、削除ができるようにします。これは目標で、まだ実現していません。考え方と道筋は[開発方針とロードマップ](docs/plans/exokernel-evolution-2026-09-05/exokernel-roadmap.md)にあります。

## 連絡先

- 不具合、質問、提案は [Issues](https://github.com/converghub/Kagiroi/issues) へ。日本語でも英語でも書けます。詳しくは [SUPPORT.md](SUPPORT.md) にあります。
- 脆弱性は公開の Issue に書かず、[非公開の報告](SECURITY.md)を使ってください。
- 変更を送る前に [CONTRIBUTING.md](CONTRIBUTING.md) を読んでください。

## ライセンスと名前

Kagiroi 本体のライセンスは [Apache License 2.0](LICENSE)（`Apache-2.0`）です。フォント、辞書、外部のソースや素材にはそれぞれの条件があります。[出典と告知](THIRD_PARTY.md)を見てください。

Apache License 2.0 は、Kagiroi の名前やロゴを使う許可を含みません（第6条）。改変したものを配るときは、別の名前を付けてください。文書に出てくるほかの製品名は、それぞれの持ち主の商標です。互換性や接続先を示すために使っていて、提携や公認を意味しません。
