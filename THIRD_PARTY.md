# 同梱物と外部ソースの出典

Kagiroi 本体は [Apache License 2.0](LICENSE) で提供します。著作権の表示は [NOTICE](NOTICE) にあります。第三者の著作物には、それぞれのライセンスと告知が適用されます。

この文書では、リポジトリに収めたコードとデータ、他のソフトウェアへの差分、ビルドや実行の時に取得するソフトウェアの出典をまとめます。Cargo と npm の依存関係は [Cargo.lock](Cargo.lock)、[package-lock.json](package-lock.json) と各サブプロジェクトのロックファイルで版を確認できます。ビルドしたものを配布する時は、その構成に入るものの条件を確認してください。

## ソースツリーに含まれるコードとデータ

| 対象 | 内容と出典 |
| --- | --- |
| DisplayOS のフォント | Cantarell、Inter、Fira Mono、Noto Sans JP のファイル名・ハッシュ・ライセンス文書は[フォント一覧](libraryOS/displayos/assets/fonts/SOURCES.txt)にあります。`dawn-jp-16.bin` は [GNU Unifont Japanese 16.0.04 の一部](libraryOS/displayos/assets/fonts/dawn-jp-LICENSE.txt)です。いずれも SIL Open Font License 1.1 です。 |
| DisplayOS の立体画面 | 埋め込む素材の元、作り方、ハッシュは[素材の一覧](libraryOS/displayos/assets/spatial/SOURCES.txt)にあります。このうち Memory City に由来するものは[次の節](#memory-city-に由来する素材)で扱います。陸地の形は Natural Earth（パブリックドメイン）から作っています。 |
| DisplayOS の部品の名前 | [部品の項目表](libraryOS/displayos/src/ui/shell/parts/PARTS.md)にある186種類の名前（`avatar`、`badge` など）は、[affectUI](https://affectui.com) の公開の一覧から写しました。写したのは種類の名前だけです。DisplayOS の部品のコードと見た目は Kagiroi で作っています。 |
| 開発ワークベンチの画面 | [`apps/codex_app_server/web`](apps/codex_app_server/web/) の寸法、色、動きの長さは、[affectUI](https://affectui.com) の公開ページを測った値に合わせています。コードは写さず、Kagiroi で書いています。 |
| 空の画像 | [`cumulus.webp`](web/dawn-wasm/theater/cumulus.webp) は画像生成 AI（ChatGPT）で作った画像です。DisplayOS の `cumulus.kgs` と `cumulus.kgc` はこの画像から作っています。AI で作った画像に権利が生じるかどうかは国によって違います。Kagiroi の作者に権利がある範囲で、本体と同じ [Apache License 2.0](LICENSE) で提供します。 |
| 日本語入力 | `dawn-ime.dict` は[独自の語彙](libraryOS/displayos/assets/ime/NOTICE.txt)と [Mozc OSS 辞書の加工データ](libraryOS/displayos/assets/ime/mozc/MANIFEST.json)から生成しています。[Mozc の告知](libraryOS/displayos/assets/ime/mozc/NOTICE.txt)に加工内容と IPAdic・沖縄辞書の表示を、[生成手順](libraryOS/displayos/assets/ime/SOURCES.txt)に配布用の検査方法を収めています。`tools/ime_mozc/` の [`classes.tsv`](tools/ime_mozc/classes.tsv)（単語の種類）、[`connections.tsv`](tools/ime_mozc/connections.tsv)（つながりやすさ）、[`everyday.tsv`](tools/ime_mozc/everyday.tsv)（ふだんの言葉の調整）も Mozc の辞書から作ったもので、同じ告知が適用されます。 |
| hello_world | s2n-bignum の AArch64 用 [`bignum_add.S`](apps/hello_world/vendor/s2n-bignum/bignum_add.S) とヘッダーを同梱しています。[取得したコミットと各ファイルのハッシュ](docs/plans/evidence/issue508/bignum/upstream.json)、[LICENSE](apps/hello_world/vendor/s2n-bignum/LICENSE)、[NOTICE](apps/hello_world/vendor/s2n-bignum/NOTICE) を参照できます。 |
| IOOS | [AArch64 用 SHA-256 実装](libraryOS/ioos/src/elf/sha256_aarch64.rs)の圧縮処理と定数は RustCrypto `sha2` 0.11.1 由来です。ファイル冒頭に著作権表示と許諾文があります。Mbed TLS を基にしたという注記は [RustCrypto の該当ファイル](https://github.com/RustCrypto/hashes/blob/138dc5a05b93f8e49cda177fc6cfd7cc43673e5d/sha2/src/sha256/aarch64_sha2.rs)にもあり、Mbed TLS の版は記載されていません。 |
| Windows 互換ランナー | 本体と違って [MIT ライセンス](libraryOS/windows_compat/runner/LICENSE)です。取得した [Browser86](https://github.com/SamG-Coder/Browser86) に組み込んで使います。[Shift_JIS 変換表](libraryOS/windows_compat/runner/shiftjis-table.js)の元データには [iconv-lite の MIT ライセンス](libraryOS/windows_compat/runner/licenses/iconv-lite-MIT)が適用されます。 |
| kagiroi-pkg | Jw_cad カタログ用 AArch64 バイナリにリンクする [crate ごとの告知](apps/pkg/licenses/kagiroi-pkg)は、[イメージ作成時](scripts/kagiroi_pkg_image.py)に `/usr/share/doc/kagiroi-pkg/copyright` へ配置します。 |

DisplayOS ではシェルの [`licences all`](libraryOS/displayos/src/shell/licences.rs) でフォントと日本語入力の告知を読めます。

自作のコードのうち次の 2 つは、他のソフトウェアとまとめて使うため、もう一方のライセンスも選べます。

- [`web/dawn-wasm/linux/cpu.c`](web/dawn-wasm/linux/cpu.c) は Apache-2.0 または GPL-2.0-or-later です。GPL の kwemu と 1 つの WebAssembly にまとめます。
- [`scripts/wine/processprng.c`](scripts/wine/processprng.c) は Apache-2.0 または LGPL-2.1-or-later です。Wine の組み込み DLL にします。

## Memory City に由来する素材

Memory City（記憶を編む街）は、Kagiroi の作者が別に作っている作品です。Kagiroi の街の画面では、その 2.3.1（ビルド 16）から書き出した街と折り鶴の形、色、動きを使っています。

**このリポジトリに収めた Memory City 由来のデータとコードは、作者の許諾により、本体と同じ [Apache License 2.0](LICENSE) で提供します。** 許諾の対象は、このリポジトリにあるものです。Memory City のアプリとソースツリーは含みません。

### DisplayOS に埋め込むデータ

`libraryOS/displayos/assets/spatial/` の `crane.f32le`、`districts.txt`、`nexus.kg3`、`corridor.kg3`、`ink.kg3`、`nexus-tour.f32le`、`corridor-tour.f32le`、`ink-tour.f32le`、`world.kgv` は Memory City のデータから、`paper-dawn.f32le` と `dawn.kga` の折り鶴は `crane.f32le` から作っています。どれも `web/dawn-wasm/native/` のスクリプトで作り直せます。

### Dawn の Web 版の素材

`web/dawn-wasm/` にある次のファイルです。

- `native/build-ink.py` は `site/city/ink-native.mesh.gz` を生成し、`shaders/Kernel.glsl` の本文を `site/city/ink-source.mjs` に埋め込みます。入力ファイルとハッシュは `native/ink-source.json` にあります。
- `native/build-night.py` は `site/city/nexus.mesh.gz` と `site/city/corridor.mesh.gz` を生成します。入力ファイルとハッシュは `native/night-source.json`、出力のサイズとハッシュは `site/city/night-source.mjs` にあります。
- `native/build-light.py` は `site/spatial/` の光のデータを生成します。
- `site/city/ink-atlas.mjs` の地区の座標・半径・索引は `Kagiroi.cpp` と `Weave.cpp`、`site/city/ink-crane.mjs` の折り鶴は `Crane.cpp` を参照しています。`site/city/ink-gl.mjs` には Metal 版の素材との対応があります。
- 住人のシオとコハクも Memory City の登場人物です。

`build-ink.py`、`build-night.py`、`build-light.py` で作り直すには、公開していない Memory City の `soranowa/memory/native` と、Apple Silicon 向けのビルド環境が必要です。できたデータは収めてあるので、ビルドには要りません。

## 第三者のソフトウェアへの差分

差分とパッチには、本体の Apache License 2.0 ではなく、変更先のファイルのライセンスが適用されます。パッチで新しく加えるファイルは、下の表のライセンスに従います。変更先のソースツリーは同梱していません。

| 変更先 | 差分の場所 | ライセンス |
| --- | --- | --- |
| QEMU | [`xtask/support/toolchains/`](xtask/support/toolchains/) の `qemu-virgl-metal-*` | 全体は GPL-2.0（[本文](LICENSES/GPL-2.0.txt)）。`ui/cocoa.m` など、ファイルごとに MIT や GPL-2.0-or-later の表示があるものは、その表示に従います。新しいファイルは GPL-2.0-or-later です。 |
| virglrenderer | 同上 | MIT（[本文](LICENSES/virglrenderer.txt)）。新しいファイルも同じです。 |
| ANGLE（WebKit に同梱の版） | 同上 | BSD-3-Clause（[本文](LICENSES/ANGLE.txt)） |
| Wine 8.0 | [`scripts/wine/kagiroi-arm64.patch`](scripts/wine/kagiroi-arm64.patch) | LGPL-2.1-or-later（[本文](tools/compat_glibc/COPYING-LGPL-2.1)） |
| GNU libc 2.36 | [`tools/compat_glibc/`](tools/compat_glibc/README.md) の `getpid.c` とバイナリ差分 | LGPL-2.1-or-later（[本文](tools/compat_glibc/COPYING-LGPL-2.1)） |

virglrenderer と ANGLE の本文は、パッチを当てるコミットにある `COPYING` と `LICENSE` をそのまま写しました。

それぞれの元のソースと適用方法は次のとおりです。

- **QEMU と virglrenderer** の Metal 対応では、[ビルド手順](docs/ops/runbooks/qemu-virgl-metal-cli.md)とパッチを収録しています。[v1 の記録](xtask/support/toolchains/qemu-virgl-metal-v1/source-lock.json)には ANGLE と libepoxy の取得元も含まれます。[v19 の記録](xtask/support/toolchains/qemu-virgl-metal-native-v19/source-lock.json)から QEMU と virglrenderer のコミット、パッチの適用順とハッシュを追えます。
- **Wine** は [ビルド用スクリプト](scripts/kagiroi_wine_arm64.py)が、上流の 8.0 のソースと Debian の `8.0~repack-4` のパッチをハッシュで確かめてから、この差分を当てます。
- **GNU libc** は Debian bookworm の arm64 版 `2.36-9+deb12u14` を基に、追加ソース `getpid.c` と [互換ルートファイルシステムの作成時](scripts/build_compat_rootfs.py)に適用する `libc.so.6` のバイナリ差分を収録しています。[再ビルド手順](tools/compat_glibc/README.md)があります。

## ビルドや実行の時に取得するもの

次のソフトウェアは同梱していません。使う機能に応じて、スクリプトが取得するか、使う人が用意します。版とハッシュは「使う場所」のファイルにあります。ライセンスは取得したものに付いている文書が優先します。

| ソフトウェア | 使う場所 | ライセンス |
| --- | --- | --- |
| [unkernel / kwemu](https://github.com/pithings/unkernel/tree/83c65c3cb496737390ed002eceac18de0db1f6a8) | [Dawn の Web 版の Linux](web/dawn-wasm/linux/build_cpu.py) | `cpu.wasm` は GPL-2.0-or-later、`kwemu-jit.mjs` は MIT。[ビルドの時](web/dawn-wasm/README.md#ビルドとローカル起動)にそれぞれの本文を出力先へコピーします。 |
| [remu64](https://github.com/trumank/remu64) と crate の iced-x86、sha2、bitflags、bit-vec、lazy_static | [Dawn の Web 版の x86-64 CPU](web/dawn-wasm/x64/prepare.py) | crate は MIT（どちらかを選べるものは MIT を選んでいます）。remu64 は取得した書庫の `LICENSE` に従います。 |
| [CppPlaygroundSelfHosted](https://github.com/simfeo/CppPlaygroundSelfHosted) 1.4.1（Clang、LLD、ライブラリ） | [Dawn の Web 版の C++](web/dawn-wasm/site/cpp/sdk.mjs) | 使う人が書庫を渡します。LLVM の部分は Apache-2.0 WITH LLVM-exception、ほかは書庫の文書に従います。 |
| [Browser86](https://github.com/SamG-Coder/Browser86)、[QuickJS](https://bellard.org/quickjs/)、[stb_truetype](https://github.com/nothings/stb)、[DOS フォント](https://github.com/hurss/fonts) | [Windows 互換ランナー](scripts/kagiroi_windows_guest.py) | MIT。stb_truetype は MIT とパブリックドメインから MIT を選んでいます。告知はアプリの束に入れます。 |
| [MD4C](https://github.com/mity/md4c) 0.6.0 | [Windows 用コマンドの例](scripts/kagiroi_windows_web_tool.py) | MIT |
| Jw_cad 10.03.8 | [取得処理](apps/jwcad/prepare.py) | 独自の利用条件。配布元、利用条件へのリンク、ハッシュは [source.json](apps/jwcad/source.json) にあります。[展開処理](apps/jwcad/inno.py)は Inno 形式と x86 フィルターについて russellbanks/inno v0.7.6（[MIT](apps/jwcad/licenses/inno-MIT)）を参照しています。 |
| [Assemblium](https://github.com/abedelez/assemblium) 0.10.1 | [保存済みの HTML を読む棚のアプリ](scripts/kagiroi_assemblium.py) | MIT。告知はアプリの束に入れます。 |
| [SmolLM2-135M-Instruct](https://huggingface.co/HuggingFaceTB/SmolLM2-135M-Instruct) と [Qwen2.5-Coder-0.5B-Instruct](https://huggingface.co/Qwen/Qwen2.5-Coder-0.5B-Instruct) の重み | [OS の中で2つの言語モデルを動かす実験](tools/kagiroi_resident_client/lab_pack.py) | どちらも Apache-2.0。使う人が用意します。 |
| Debian bookworm のパッケージ | [互換ルートファイルシステム](scripts/build_compat_rootfs.py)、[ブラウザの追加](scripts/kagiroi_debian_browser.py) | パッケージごとの `copyright` に従います。 |
| Google Chrome と Chromium | [Linux 版](scripts/kagiroi_debian_browser.py)、[Windows 版](scripts/kagiroi_windows_chrome.py) | Google Chrome は独自の利用条件です。使う人が Google の条件に同意して取得します。 |
| [Claude Agent SDK](https://www.npmjs.com/package/@anthropic-ai/claude-agent-sdk) 0.3.319 と環境別のパッケージ | [Claude の補助プロセス](crates/kagiroi_task_runtime/claude_sidecar/package-lock.json) | オープンソースではありません。使う人が Anthropic の利用条件に同意して取得します。 |
| [Containerization](https://github.com/apple/containerization) 0.42.0 と Swift のパッケージ | [macOS の仮想マシンでの実行](tools/mac_vz_execution_domain/containerization_controller/Package.resolved) | パッケージごとの文書に従います。 |
| Linux カーネル 6.18.5、[Kata Containers](https://github.com/kata-containers/kata-containers) 3.32.0 のカーネル | [同じ機能の起動の検査](tools/mac_vz_execution_domain/containerization_controller/Sources/KagiroiContainerizationBootInputDiagnostic/BootInputDiagnostic.swift) | Linux カーネルは GPL-2.0-only WITH Linux-syscall-note |

## 同梱ファイルの照合

リポジトリのルートで実行します。1 行目はフォント、立体画面の素材、同梱ソース、QEMU 関連のパッチを記録されたハッシュと照合し、出典へのリンクと、配布用のソース書庫に個人の情報や鍵が入らないことも調べます。2 行目は Mozc 由来の表、告知文、埋め込み辞書の整合性を確認します。これらの検査は手元のファイルを対象にします。

```sh
python3 -I -S -B scripts/tests/kagiroi_source_attribution_test.py
python3 -I -S -B scripts/kagiroi_ime_mozc.py check --distribution
```

Dawn の Web 版の街は `node --test web/dawn-wasm/tests/city-ink.test.mjs` で検査します。
