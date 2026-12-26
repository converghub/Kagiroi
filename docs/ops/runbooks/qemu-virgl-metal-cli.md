---
doc_id: OPS-QEMU-VIRGL-METAL-CLI
type: runbook
status: active
owner:
  - xtask
  - displayos
version: 2026-12-26
source_of_truth: xtask/src/cmd/mac_graphics_workload.rs
applies_to:
  - xtask/support/toolchains/qemu-virgl-metal-v1/source-lock.json
  - xtask/support/toolchains/qemu-virgl-metal-native-v19/source-lock.json
  - xtask/src/cmd/mac_graphics_workload.rs
  - xtask/support/toolchains/qemu-virgl-metal-native-v19/prepare-fixed.py
  - xtask/support/toolchains/qemu-virgl-metal-native-v19/build-fixed.py
  - xtask/support/toolchains/native-provider-fixed-driver.py
  - scripts/build_compat_rootfs.py
related_tests:
  - libraryOS/displayos/tests/dawn_zero_contract_tests.rs
  - scripts/tests/kagiroi_native_provider_fixed_driver_test.py
supersedes: []
validated_at:
  commit: open-source-trim-2026-12-26
  ci_job: doc-lint
replaced_by: null
generated_from: null
---

# macOS 用の QEMU（VirGL と ANGLE Metal）の導入

Mac の GPU で Dawn を描くには、Metal につながる QEMU をこのリポジトリの中に用意します。使う版は **native-v19** です。
Homebrew の標準の QEMU や UTM.app は書き換えません。用意できていないときは、`desktop --renderer cpu` で CPU の描画を使えます。

この文書では、認定済みの入力を使う手順と、新しい Mac で候補を作って資格を確かめ直す手順を分けて説明します。
**clone しただけで全工程を再生する道具はありません。新しい Mac で最初から作り終えた実績も、まだありません。**

描画の役割は次のとおりです。

| 層 | 行うこと |
| --- | --- |
| DisplayOS / ゲストの VirGL | 窓と背景をゲストの GPU 命令で合成し、フレームとフェンスを出す |
| ホストの virglrenderer / ANGLE | ゲストの VirGL を、ANGLE の EGL/GLES から Apple Metal へつなぐ。Venus、Neptune、PVG は無効 |
| QEMU の Cocoa / Metal | 画面の切り出しと上下の向きを GPU で処理して、窓に表示する |

`--disable-gtk` は、QEMU のホスト側の GTK の画面だけを無効にします。ゲストの GTK アプリには影響しません。
構築と試験は `authority-free-local-diagnostic`、`dawn-virgl-shared capture` は `qemu-guest-contained` で実行します。
どちらの結果も、リリースの合格には使いません。

## 1. ホスト前提と入力の所在

全commandのcwdはKagiroi repository rootとする。編集/構築前にAGENTS.md、
[Execution custody](agent-contracts.md#execution-custody)、
[固定の GPU 試験の条件](workflow-gates.md#fixed-mac-graphics-guest-workload)を確認する。
同じcheckoutのbuild/test/runは単一ownerで直列実行する。

| 項目 | 実行済み環境 / 必要な確認 |
| --- | --- |
| host | macOS arm64、既存ログはmacOS27.0.1 (26A434)、Apple M4 Max / Metal4 |
| Xcode | Xcode27.0 (27A266a)。selected developer directoryとmacOS SDKを確認する。Command Line ToolsだけでANGLE archiveは閉じない |
| Metal Toolchain | 公式componentが必要。`xcrun --find metal` を確認。現SDKの `xcodebuild -help` は `-downloadComponent MetalToolchain` を提供する |
| native build tools | `/opt/homebrew/bin/meson` 1.12.1、Ninja1.13.2、pkg-config、Git、clang、make。QEMUはglib、専用epoxy/virgl/libfdt等をconfigureで解決する |
| Python環境 | Homebrew Python3.14.7で作ったv1の専用venv（所在は入力表）、PyYAML6.0.3。macOS system Python3.9をこのvenvの代わりにしない |
| Rust | repositoryの `rust-toolchain.toml` とsetup scriptに従う。固定BuildのPATHにはCargoと選択toolchainの `llvm-tools-preview`（llvm-objcopy等）を含める |
| UI / capture | own-windowがvisible/nonmini/occlusion-visible/on-screenであること。SCK current-process APIはmacOS14.4以降、他app captureやTCC promptを使わない |

上のversionは既存環境の記録であり、`brew install` が同じversion/hashを供給する保証ではない。
`scripts/setup_macos.sh` は一般host依存のbootstrapで、専用ANGLE/QEMUを構築しない。
Xcodeの初回設定/licenseと必要componentを通常のhost setupで完了し、Metal componentの
導入が必要ならAppleの `xcodebuild -downloadComponent MetalToolchain` を使う。
このrunbookによる新しいMacでのdownload/構築実行結果はまだない。

既存v19 QEMUの `otool -L` に現れるHomebrew直接依存はcapstone、gnutls、pixman、libpng、
jpeg-turbo、sdl2-compat、glib、zstd、libslirp、libusb、libsshで、専用renderer/epoxyに加えて
これらのformulaとgmp/libtasn1等の推移依存が必要である。
`build/qemu/meson-info/intro-dependencies.json` の実configure inventoryと合わせて照合する。
既存記録のglibは2.90.0、pixmanは0.46.4、専用epoxyは1.5.11、rendererは1.3.0。
optional auto-detectionも含む構成なので、prefixだけのコピーやsetup_macosの標準QEMU導入で
同一構成になるとは断定しない。Homebrew依存は4libraryの専用pinとは別に記録/復元する。
初期環境ではMeson/Ninjaのbottle導入が成功した。新hostで使う場合も次のAF broker内の
host bootstrapとして実施し、実versionと推移依存を再確認する。

```bash
out/broker/bin/kagiroi-broker --scope qvm-host-meson-ninja --execution-class authority-free-local-diagnostic --timeout-secs 600 -- brew install --force-bottle meson ninja
```

| 認定入力 | 所在 / clean cloneで不足するもの |
| --- | --- |
| base v1 | `out/toolchains/qemu-virgl-metal-v1/` のWebKit ANGLE headers、prefix/include、epoxy/ANGLE/libfdt、Python venv。Gitには入らない |
| QEMU Git store | `out/toolchains/qemu-virgl-metal-readback-v2/sources/qemu/` とその3subprojectのGit objects。v2 binaryを起動する必要はない |
| 現行provider | `out/toolchains/qemu-virgl-metal-native-v19/{sources,build,prefix}` とprepare/subproject/build/link/object/corpus receipts |
| ソース契約 | checked-inのv1/v19 `source-lock.json`、v19 `provenance.json` / `*-corrections.json` / `patches/` |
| ゲスト入力 | Git の管理外の `dist/compat/rootfs.cpio` と、今の source から作った Kernel とローダー。rootfs は[作成の手順](build-and-run-runbook.md#materialize-the-external-compat-rootfs)で用意する |

### 既存認定環境のhash

現行[source-lock](../../../xtask/support/toolchains/qemu-virgl-metal-native-v19/source-lock.json)と
[Build/Seal実装](../../../xtask/src/cmd/mac_graphics_workload.rs)が基準である。
既存prefixを新しい構築出力で上書きしない。

| installed file（v19 prefix相対） | SHA256 |
| --- | --- |
| `bin/qemu-system-aarch64`（34521424B） | `b113630eb2b80b7534cfeddeb8292962255d18beab1358fe52058528d8bb034a` |
| `lib/libvirglrenderer.1.dylib` | `2f27505e897128ea12296f20fa1113e02f2bbe9b7dc0a7d806f75a882a75bc94` |
| `lib/libepoxy.0.dylib` | `fd3138decc94b6e2572b5ae1db0e4aa36198650c42b7e14e5f3a6e9b18eba9c9` |
| `ANGLE.xcarchive/Products/usr/local/lib/libEGL.dylib` | `b93c5bd448f2fda21b36420f3169c349d3e87c87ab2357ee5d461fc015b08241` |
| `ANGLE.xcarchive/Products/usr/local/lib/libGLESv2.dylib` | `c59a2c7dfbd607e9b3f53627a24140a0df6bfa3d5f4f94e75c19888c9fd9b67b` |
| baseから引き継ぐ `lib/libfdt.a` | `3e01433b7dab62cdd89ddac63d92a96db550f102eb9d3d6304efb1276d42007a` |

別repository pathはMach-Oのinstall name/codesign後SHAを変え得る。別SDK/compiler/host GPU
での再buildも同一SHAを保証しない。異なるhashをコピーで合わせたり検査を外したりせず、
候補source/依存/署名/actual corpusを束縛した新receiptとpinsのreviewを先に行う。
再資格対象はv19 prepare/buildの依存pins、source-lock、broker/xtaskのQEMU/library pins、
actual GPU corpusのdevice registry条件と関連負例である。現run-metal-corpusは
registry ID4294968567を要求し、任意Mac/GPU向けの無条件テストではない。

## 2. Dawn の固定 GPU 起動

人が画面を見て操作するときは、[デスクトップを人が使う起動](qemu-input-runbook.md#デスクトップを人が使う起動)の `desktop` を使います。
同じ QEMU と同じ PCI/IOMMU の構成で起動します。

`dawn-virgl-shared` は、アプリの共有メモリのページを GPU がコピーなしで読む経路を、決まった操作で確かめる試験です。
`dev_cycle` は、この経路に関わる変更があると自動で実行します。手で実行するときの順序は次のとおりです。

```bash
env KAGIROI_FAST_BUILD=1 ORCHESTRATOROS_FEATURES=embed-display-kex DIAGNOSTICSOS_FEATURES='' DISPLAYOS_FEATURES=dawn-virgl-shared KAGIROI_KERNEL_FEATURES=aarch64-run-orchestrator,aarch64-use-virtual-timer KAGIROI_FEATURES=aarch64-run-orchestrator,aarch64-use-virtual-timer KAGIROI_AARCH64_RUN_ORCHESTRATOR=1 KAGIROI_AARCH64_RUN_DISPLAYOS=1 KAGIROI_AARCH64_USE_VIRTUAL_TIMER=1 KAGIROI_QEMU_ACCEL=hvf KAGIROI_FB_MIN_W=1280 KAGIROI_FB_MIN_H=720 out/broker/bin/kagiroi-broker --scope dawn-graphics-build --execution-class authority-free-local-diagnostic --timeout-secs 1200 -- cargo run --package xtask -- --arch aarch64 dawn-virgl-shared build --artifact-dir "$QVM_SESSION/build"
out/broker/bin/kagiroi-broker --scope dawn-seal --execution-class authority-free-local-diagnostic --timeout-secs 300 -- cargo run --package xtask -- --arch aarch64 dawn-virgl-shared seal --build-root "$QVM_SESSION/build" --build-terminal "$QVM_BUILD_TERMINAL" --artifact-dir "$QVM_SESSION/workload"
out/broker/bin/kagiroi-broker --scope dawn-producer --execution-class authority-free-local-diagnostic --timeout-secs 300 -- cargo build --package xtask --bin xtask
out/broker/bin/kagiroi-broker --scope dawn-budget --execution-class authority-free-local-diagnostic --timeout-secs 60 -- python3 -B scripts/kagiroi_storage_budget.py --limit-bytes "$QVM_STORAGE_LIMIT_BYTES" --reserve-bytes 3000000000 --artifact-dir "$QVM_SESSION/budget"
out/broker/bin/kagiroi-broker --scope dawn-capture --execution-class qemu-guest-contained --timeout-secs 900 -- out/cargo/debug/xtask --arch aarch64 dawn-virgl-shared capture --workload-root "$QVM_SESSION/workload" --manifest-sha256 "$QVM_MANIFEST_SHA" --evidence-root "$QVM_SESSION/run"
```

- `QVM_SESSION` は `out/review/` の下の、まだ使っていない絶対パスです。
- `QVM_BUILD_TERMINAL` は今回の build の `terminal.json`、`QVM_MANIFEST_SHA` は今回の seal が出した manifest の SHA-256 です。
- `QVM_STORAGE_LIMIT_BYTES` には、使ってよい容量の上限を入れます。
- seal の後に source を変えたら、新しい `QVM_SESSION` で build からやり直します。

ゲストは180秒以内に終わります。[決まった操作](../../../xtask/fixtures/dawn/shared-pages.json)は、Wayland のクライアントの窓と、
そのクライアントがカーソルに指定した別の面を表示します。結果は `run/dawn-scanout.json` に残ります。確かめるのは次の点です。

- ホストが保存した画面の全画素が、ゲストが GPU から読み戻したフレームの SHA-256 と一致すること
- 窓とカーソルの共有ページを、GPU が読み取り専用の IOMMU の割り当てで読んだこと（`stream.shared_pages` の kind 1 が窓、kind 2 がカーソル）
- 窓の画素を途中の領域にコピーしていないこと

## 3. 新Macでbase v1を構築する際の候補生成

以下は既存成功argv/checked-in lockから復元した順序で、新Macで実行済みではない。
v1全構築を自動化するchecked-in helperはない。各fresh stageをbrokerで実行し、
new binary/library/SDK/cwd/public env/command/Terminalを保存して再資格する。

### 3.1 四つのupstream pinとANGLEの八patch

[v1 source-lock](../../../xtask/support/toolchains/qemu-virgl-metal-v1/source-lock.json)のpinを使う。
`latest` /branch HEADやHomebrew QEMUへ置き換えない。

| upstream | repository | commit |
| --- | --- | --- |
| WebKit / ANGLE | `https://github.com/utmapp/WebKit.git` | `6a7f464047e2f6f2b65fe315aaad5d1ff3229cb7` |
| libepoxy | `https://github.com/utmapp/libepoxy.git` | `15d904dcb1d5a8d626ffe11e8f3339499d6f7b09` |
| virglrenderer | `https://github.com/utmapp/virglrenderer.git` | `d3c970599eb0bfbfe417b86d87fc0e0641da9512` |
| QEMU | `https://github.com/utmapp/qemu.git` | `fdaf37123a5cf6d74a9da7cd97d1b5b18eadd305` |

新しい `out/toolchains/qemu-virgl-metal-v1/sources/<name>` へ各repositoryをcloneし、
表のcommitをdetached checkoutして `git rev-parse HEAD` を照合する。
WebKitのsparse集合は `Source/ThirdParty/ANGLE`、`Configurations`、`Tools/ccache`。
例はWebKit。他3件も同じbroker形式で各URL/commit/nameを明示する。

```bash
QVM_BASE="$PWD/out/toolchains/qemu-virgl-metal-v1"
QVM_BASE_PREFIX="$QVM_BASE/prefix"
QVM_ANGLE_INCLUDE="$QVM_BASE/sources/WebKit/Source/ThirdParty/ANGLE/include"
QVM_ANGLE_LIB="$QVM_BASE_PREFIX/ANGLE.xcarchive/Products/usr/local/lib"
out/broker/bin/kagiroi-broker --scope qvm-source-webkit --execution-class authority-free-local-diagnostic --timeout-secs 600 -- git clone --filter=blob:none --no-checkout https://github.com/utmapp/WebKit.git "$QVM_BASE/sources/WebKit"
out/broker/bin/kagiroi-broker --scope qvm-source-webkit-sparse --execution-class authority-free-local-diagnostic --timeout-secs 180 -- git -C "$QVM_BASE/sources/WebKit" sparse-checkout set Source/ThirdParty/ANGLE Configurations Tools/ccache
out/broker/bin/kagiroi-broker --scope qvm-source-webkit-pin --execution-class authority-free-local-diagnostic --timeout-secs 600 -- git -C "$QVM_BASE/sources/WebKit" checkout --detach 6a7f464047e2f6f2b65fe315aaad5d1ff3229cb7
```

`source-lock.json.patches` の配列順に、各patch自体のSHA、対象fileのpreimage、適用後SHAを
照合してから次へ進む。各 `git -C <fresh WebKit> apply --check <absolute patch>` と `apply` は
broker内で行う。patch rootは `xtask/support/toolchains/qemu-virgl-metal-v1/patches/`。
順序はfinal-fence → descriptor-bytecopy → scalar-state-bytecopy → ShaderLang-bytecopy →
Uniform-bytecopy → GLES1Renderer-bytecopy → ShaderLang-resources-incremental → blit-base-assignment。
resources patchのpreimageは直前ShaderLang修正後で、clean upstreamへ直接適用しない。
scalar/padding byte-copyとowning BlitParamsのtyped base assignmentを区別し、Werrorを全体無効化しない。

### 3.2 ANGLE → epoxy → Python/PyYAML → renderer → QEMU

実成功はANGLE4890、epoxy4891–93、venv/PyYAML4895–96、renderer4897–99、QEMU4900–02。
先行失敗archiveやvirgl setupを反復する必要はない。
`build/{angle,libepoxy,virglrenderer,qemu}` とprefixはfreshで、構築時だけ次の公開envを使う。

```bash
QVM_BASE_PKG_CONFIG="$QVM_BASE_PREFIX/lib/pkgconfig:/opt/homebrew/lib/pkgconfig:/opt/homebrew/share/pkgconfig"

out/broker/bin/kagiroi-broker --scope qvm-base-angle --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- /usr/bin/xcodebuild archive -project "$QVM_BASE/sources/WebKit/Source/ThirdParty/ANGLE/ANGLE.xcodeproj" -archivePath "$QVM_BASE_PREFIX/ANGLE.xcarchive" -derivedDataPath "$QVM_BASE/build/angle" -scheme ANGLE -sdk macosx -arch arm64 -configuration Release -jobs 8 WEBCORE_LIBRARY_DIR=/usr/local/lib NORMAL_UMBRELLA_FRAMEWORKS_DIR= CODE_SIGNING_ALLOWED=NO MACOSX_DEPLOYMENT_TARGET=12.0

PKG_CONFIG_PATH="$QVM_BASE_PKG_CONFIG" out/broker/bin/kagiroi-broker --scope qvm-base-epoxy-configure --execution-class authority-free-local-diagnostic --timeout-secs 180 -- /opt/homebrew/bin/meson setup "$QVM_BASE/build/libepoxy" "$QVM_BASE/sources/libepoxy" --prefix="$QVM_BASE_PREFIX" --buildtype=release -Dc_args="-I$QVM_ANGLE_INCLUDE" -Degl=yes -Dglx=no -Dx11=false
out/broker/bin/kagiroi-broker --scope qvm-base-epoxy-build --execution-class authority-free-local-diagnostic --timeout-secs 600 -- /opt/homebrew/bin/meson compile -C "$QVM_BASE/build/libepoxy" -j 8
out/broker/bin/kagiroi-broker --scope qvm-base-epoxy-install --execution-class authority-free-local-diagnostic --timeout-secs 180 -- /opt/homebrew/bin/meson install -C "$QVM_BASE/build/libepoxy" --no-rebuild

out/broker/bin/kagiroi-broker --scope qvm-base-python --execution-class authority-free-local-diagnostic --timeout-secs 180 -- /opt/homebrew/bin/python3 -m venv "$QVM_BASE/python-venv"
```

PyYAMLの[公式wheel](https://files.pythonhosted.org/packages/bd/9c/4d95bb87eb2063d20db7b60faa3840c1b18025517ae857371c4dd55a6b3a/pyyaml-6.0.3-cp314-cp314-macosx_11_0_arm64.whl)は
`pyyaml-6.0.3-cp314-cp314-macosx_11_0_arm64.whl`、173809B、SHA
`34d5fcd24b8445fadc33f9cf348c1047101756fd760b4dacb5c3e99755703310`。
公式PyPIのこのwheelをfresh dependency-inputへ取得してSHAを照合し、fresh requirements fileへ
absolute wheel pathと `--hash=sha256:<上記SHA>` を記載する。既存private requirements pathを必須にしない。

```bash
out/broker/bin/kagiroi-broker --scope qvm-base-pyyaml --execution-class authority-free-local-diagnostic --timeout-secs 180 -- "$QVM_BASE/python-venv/bin/python3" -m pip install --no-index --no-deps --require-hashes --disable-pip-version-check -r "$QVM_PYYAML_REQUIREMENTS"

PATH="$QVM_BASE/python-venv/bin:$PATH" PKG_CONFIG_PATH="$QVM_BASE_PKG_CONFIG" out/broker/bin/kagiroi-broker --scope qvm-base-renderer-configure --execution-class authority-free-local-diagnostic --timeout-secs 180 -- /opt/homebrew/bin/meson setup "$QVM_BASE/build/virglrenderer" "$QVM_BASE/sources/virglrenderer" --prefix="$QVM_BASE_PREFIX" --buildtype=release -Dc_args="-I$QVM_ANGLE_INCLUDE" -Dc_link_args="-L$QVM_ANGLE_LIB" -Dplatforms=egl -Dvenus=false -Dneptune=false -Dvtest=false -Dcheck-gl-errors=true --pkg-config-path="$QVM_BASE_PREFIX/lib/pkgconfig"
PATH="$QVM_BASE/python-venv/bin:$PATH" out/broker/bin/kagiroi-broker --scope qvm-base-renderer-build --execution-class authority-free-local-diagnostic --timeout-secs 600 -- /opt/homebrew/bin/meson compile -C "$QVM_BASE/build/virglrenderer" -j 8
out/broker/bin/kagiroi-broker --scope qvm-base-renderer-install --execution-class authority-free-local-diagnostic --timeout-secs 180 -- /opt/homebrew/bin/meson install -C "$QVM_BASE/build/virglrenderer" --no-rebuild
```

v1のQEMU configureは別build cwdから、`--prefix=<v1 prefix>`、
`--target-list=aarch64-softmmu --enable-opengl --enable-virglrenderer --enable-cocoa --enable-hvf
--disable-pvg --disable-gtk --disable-docs`、ANGLE include/lib、v1 Pythonを明示した。
broker自体のcwdはrepo rootで、child helperがconfigureのcwd/argvを固定する。
当時の `out/review/.../run_qemu_configure.py` は歴史原本であり、clean cloneの正規依存ではない。
現行v19はchecked-in `build-fixed.py qemu-configure` がこの役割を持つ。
v1全binaryの候補構築が必要なら、上記exact argv/cwdをreviewしたtask-local helperへ保存し、
configure600、`make -C <v1 build/qemu> -j 8` /1800、install600を各brokerで行う。
QEMU時だけ `DYLD_FALLBACK_LIBRARY_PATH=<ANGLE lib>:<v1 prefix/lib>` をtask envへ固定する。

**libfdtは別の未自動化入力**。現v1 `libfdt.pc` はVersion1.6.0だが、4upstream lockに
独立のlibfdt source/build provenanceはない。v19 prepareは前記exact `libfdt.a` と
prefix/include / `libfdt.pc` をbaseから引き継ぐ。認定保管入力を検証して復元するか、
別候補としてsource/header/build/actual SHAを再資格する必要があり、Homebrewの任意dtcを
置けば同じpinになるとは書かない。欠けたままv19へ進めない。

## 4. v19のprepare、build、署名と検証

### 4.1 入力をmaterializeし、全correctionを順に適用する

v19はv1のvirglrenderer Git storeと、readback-v2のQEMU Git storeから各固定commitを
`git archive` する。新Macではreadback-v2の指定pathへ同QEMU commitのGit storeを用意する。
さらに下記3件をその `sources/qemu/subprojects/<name>` へ固定commitでcloneし、
v19 helperが `.wrap` revision、archive/overlay/all-file SHAを検査する。
v2 executableを起動したり、v1 renderer/QEMUをv19としてコピーしたりしない。

| subproject | repository | commit |
| --- | --- | --- |
| keycodemapdb | `https://gitlab.com/qemu-project/keycodemapdb.git` | `f5772a62ec52591ff6870b7e8ef32482371f22c6` |
| berkeley-softfloat-3 | `https://gitlab.com/qemu-project/berkeley-softfloat-3.git` | `b64af41c3276f97f0e181920400ee056b9c88037` |
| berkeley-testfloat-3 | `https://gitlab.com/qemu-project/berkeley-testfloat-3.git` | `e7af9751d9f9fd3b47911f51a5cfd08af256a9ab` |

fresh `out/toolchains/qemu-virgl-metal-native-v19` にだけprepareできる。occupiedなら停止し、
旧prefixやsourceを削除して再prepareしない。driverはprepare/subprojects/corrections/
final-source validationを一つのbrokerの中で順に実行する。作る量は約3GBで、空き容量はbrokerが確かめる。

```bash
QVM_SUPPORT="$PWD/xtask/support/toolchains/qemu-virgl-metal-native-v19"
out/broker/bin/kagiroi-broker --scope qvm-v19-prepare --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- python3 -B xtask/support/toolchains/native-provider-fixed-driver.py
```

v19既存sourceだけの検査は後述の `build-fixed.py --validate-only` を使う。
prepareはv5のreadback baseline patch（SHA085809da…）をQEMUへ適用した後にprovenanceの
0001(renderer)/0002(QEMU)、残り16correctionsを順に適用する。全patch rootはv19 `patches/`、
各manifestがpatch SHAとpre/postimageを持つ。番号順を省略しない。

| patch番号 | driver段階 / manifest |
| --- | --- |
| 0001 / 0002 | prepare / `provenance.json` |
| 0003 | corrections / `corrections.json` |
| 0004 | feature / `feature-corrections.json` |
| 0005 | cocoa / `cocoa-corrections.json` |
| 0006 | ledger / `ledger-corrections.json` |
| 0007 | initial / `initial-corrections.json` |
| 0008 | retire / `retire-corrections.json` |
| 0009 | display / `display-corrections.json` |
| 0010 | display-type / `display-type-corrections.json` |
| 0011 | present / `present-corrections.json` |
| 0012 | scanout / `scanout-corrections.json` |
| 0013 | observer / `observer-corrections.json` |
| 0014 | content / `content-corrections.json` |
| 0015 | metal-scanout / `metal-corrections.json` |
| 0016 | startup-window / `startup-corrections.json` |
| 0017 | visible-startup / `visible-startup-corrections.json` |
| 0018 | front-regardless / `front-regardless-corrections.json` |

baselineはchecked-in `qemu-virgl-metal-readback-v5/patches/qemu-cocoa-scanout-readback.patch`。
prepare receipt、subprojects receipt、各driver stage receiptとouter Terminalを保持する。
preimage/patch/dependency SHA、freshness、source-generationが違えば次のchildへ進めない。

### 4.2 六つの固定build stage

次の順で独立brokerを実行する。helperがv1 Python PATH、v19 pkg-config、ANGLE include/library
pathを設定し、ambient CFLAGS/LDFLAGS/DYLD_LIBRARY_PATH等を除いて実argv/cwdをreceiptへ保存する。
configureはfresh build dirを要求する。renderer-installがnative headerを供給してから
QEMU configureする。`--wrap-mode=nodownload` / `--disable-download --enable-fdt` を維持する。

```bash
out/broker/bin/kagiroi-broker --scope qvm-v19-renderer-configure --execution-class authority-free-local-diagnostic --timeout-secs 180 -- python3 -B "$QVM_SUPPORT/build-fixed.py" renderer-configure
out/broker/bin/kagiroi-broker --scope qvm-v19-renderer-build --execution-class authority-free-local-diagnostic --timeout-secs 600 -- python3 -B "$QVM_SUPPORT/build-fixed.py" renderer-build
out/broker/bin/kagiroi-broker --scope qvm-v19-renderer-install --execution-class authority-free-local-diagnostic --timeout-secs 180 -- python3 -B "$QVM_SUPPORT/build-fixed.py" renderer-install
out/broker/bin/kagiroi-broker --scope qvm-v19-qemu-configure --execution-class authority-free-local-diagnostic --timeout-secs 600 -- python3 -B "$QVM_SUPPORT/build-fixed.py" qemu-configure
out/broker/bin/kagiroi-broker --scope qvm-v19-qemu-build --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- python3 -B "$QVM_SUPPORT/build-fixed.py" qemu-build
out/broker/bin/kagiroi-broker --scope qvm-v19-qemu-install --execution-class authority-free-local-diagnostic --timeout-secs 600 -- python3 -B "$QVM_SUPPORT/build-fixed.py" qemu-install
```

各 `out/toolchains/qemu-virgl-metal-native-v19/build-receipts/<stage>-<time>.json` のcomplete/exit0と
実tools/header/source/dependency SHAを確認する。既存providerではこのstageを反復しない。
構築済みのsnapshotを検査するだけなら次を使う（build/guestは行わない）。

```bash
out/broker/bin/kagiroi-broker --scope qvm-v19-source-validation --execution-class authority-free-local-diagnostic --timeout-secs 180 -- python3 -B "$QVM_SUPPORT/build-fixed.py" --validate-only
```

### 4.3 link normalizationとHVF署名

freshにinstallしたrenderer→QEMUの順で、checked-in helperを一度だけ実行する。
v1 epoxyや未束縛 `@loader_path/../../../libEGL/GLESv2` のimportをv19 prefixへ正規化し、
`install_name_tool` 後にad-hoc codesignする。QEMUは実sourceの
`accel/hvf/entitlements.plist` を付けて再署名し、`codesign --verify` を通す。
署名後のSHAが実行pinであり、署名前SHAやUTM.appの署名を代用しない。

```bash
out/broker/bin/kagiroi-broker --scope qvm-v19-renderer-links --execution-class authority-free-local-diagnostic --timeout-secs 180 -- python3 -B "$QVM_SUPPORT/normalize-links.py" renderer
out/broker/bin/kagiroi-broker --scope qvm-v19-qemu-links --execution-class authority-free-local-diagnostic --timeout-secs 180 -- python3 -B "$QVM_SUPPORT/normalize-links.py" qemu
```

`renderer-link-receipt.json` / `qemu-link-receipt.json` のimports/changes/実SHAを保持する。
旧prefix import残存、framework link欠落、HVF entitlement不足、署名失敗は停止条件。

### 4.4 production corpusとactual object検証

下表の各checked-in helperを独立AF brokerで実行する。例のhelper pathだけを表の各行へ
置き換え、scopeも各stage固有にする。timeoutは120秒、objectは180秒。
resultが無い/foreign/partialの場合をpassへ変換しない。

```bash
out/broker/bin/kagiroi-broker --scope qvm-v19-native-corpus --execution-class authority-free-local-diagnostic --timeout-secs 120 -- python3 -B "$QVM_SUPPORT/run-native-corpus.py"
out/broker/bin/kagiroi-broker --scope qvm-v19-cocoa-object --execution-class authority-free-local-diagnostic --timeout-secs 180 -- python3 -B "$QVM_SUPPORT/verify-cocoa-object.py" --self-test
```

| helper | 既存v19結果 | 拒否を確かめる入力 |
| --- | --- | --- |
| [run-native-corpus.py](../../../xtask/support/toolchains/qemu-virgl-metal-native-v19/run-native-corpus.py) | 15 | なし |
| [run-ledger-corpus.py](../../../xtask/support/toolchains/qemu-virgl-metal-native-v19/run-ledger-corpus.py) | 20 | patch 0008 の前の `ui/cocoa-native-context-ledger.h` |
| [run-initial-corpus.py](../../../xtask/support/toolchains/qemu-virgl-metal-native-v19/run-initial-corpus.py) | 8 | なし |
| [run-display-corpus.py](../../../xtask/support/toolchains/qemu-virgl-metal-native-v19/run-display-corpus.py) | 2 | なし |
| [run-present-corpus.py](../../../xtask/support/toolchains/qemu-virgl-metal-native-v19/run-present-corpus.py) | 42（C＋Blocks） | なし |
| [run-scanout-corpus.py](../../../xtask/support/toolchains/qemu-virgl-metal-native-v19/run-scanout-corpus.py) | 4 | patch 0012 の前の `hw/display/virtio-gpu-virgl.c` |
| [run-content-corpus.py](../../../xtask/support/toolchains/qemu-virgl-metal-native-v19/run-content-corpus.py) | 13 | なし |
| [run-metal-corpus.py](../../../xtask/support/toolchains/qemu-virgl-metal-native-v19/run-metal-corpus.py) | 12 / actual GPU | 固定M4 registry4294968567 |
| [run-startup-corpus.py](../../../xtask/support/toolchains/qemu-virgl-metal-native-v19/run-startup-corpus.py) | 5 | patch 0017 の前の `ui/cocoa-startup-window.h` |
| [verify-cocoa-object.py](../../../xtask/support/toolchains/qemu-virgl-metal-native-v19/verify-cocoa-object.py)（引数 `--self-test`） | actual method/relocation＋負例 | 必要なsymbolを1つ欠く今のobjectの写し |
| [verify-display-object.py](../../../xtask/support/toolchains/qemu-virgl-metal-native-v19/verify-display-object.py) | actual config/compile entry/API＋負例 | 正しいAPIを欠く写しと、禁止したAPIを呼ぶ写し |
| [verify-present-object.py](../../../xtask/support/toolchains/qemu-virgl-metal-native-v19/verify-present-object.py) | actual GPU encode/Blocks/present/commit/startup＋負例 | 必要なsymbolかAPIを1つ欠く今のobjectの写し |

拒否を確かめる入力は、v19のsourceとobjectから作業用のフォルダに作る。前の版のbuildは要らない。
patchの前のsourceは、v19の `patches/` を番号の逆順に外して作り、各manifestのpre/postimageの
SHAと照合する。objectの写しはsymbolの名前を1つだけ替えたもので、決まった理由で拒否されなければ
検査は失敗する。
九corpus合計121件はnative診断で、12件だけがshared production helperの実GPU試験。
全1280×720 RGBA、両Y flag、非0crop、bounds/overflow、旧直線blit拒否を含む。
native/objectの合格はゲストの描画の成功を示さない。描画は第2節の試験で別に確かめる。

### 4.5 source-lockと移植の再資格

現行source-lockは構築済み環境のreceipt索引で、単独installerでも新Mac用generatorでもない。
既存の組立scriptはprivate evidence helperで、正規手順の必須依存にはしない。
組立/reviewではprovenance→16correction manifestsを `(project,relative_path)` の後勝ちでfoldし、
実28sourceのSHAが最終postimageと一致することを確認する。prepare/subprojects、3actual object、
6complete/exit0 build receipts、renderer/QEMU link receipt全文、署名後4library＋QEMU size/SHA、
九corpus resultの121件を今回の実ファイルへbindする。過去corpus/失敗receiptを現passに数えない。
現v19は28source＋4library＋executable＋6build＋9corpusの48参照を持つ。

新path/SDK/依存/GPUでhashが変わる場合、旧v19 source-lockを手製successとして流用しない。
元manifestとnegative controlを保全し、新候補のreceipt/pinsをreviewする別の実装段階が必要。
今回文書化ではpins/実行class/profile/コードは変更せず、provider再構築/VM再実行もしていない。
strict boundary の `containerization_lifecycle_command_shape_invalid` は既知の停止条件として残る。
