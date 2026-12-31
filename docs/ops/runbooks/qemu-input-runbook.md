---
doc_id: OPS-RUNBOOK-QEMU-INPUT
type: runbook
status: active
owner:
  - xtask
  - displayos
version: 2026-04
source_of_truth: docs
applies_to:
  - xtask/src/**
  - libraryOS/displayos/**
  - docs/ops/runbooks/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: local-docs-governance-2026-04-29
replaced_by: null
generated_from: null
---
# QEMU Input Runbook

## Trigger
- macOS/aarch64 で QEMU 入力、virtio-input、screendump、Wayland/DisplayOS 表示を確認するとき
- AGENTS.md の必須チェックから具体コマンドへ降りるとき

## Defaults
- `KAGIROI_QEMU_INPUT_DISPLAY=video0`
- `KAGIROI_VIRTIO_POINTER=mouse`
- `KAGIROI_QEMU_ACCEL=hvf`
- QMP `input-send-event` の `device` は qdev id を使う。標準は `video0`。

## Standard Command
通常AArch64開発では、既存`--virtio-input`はMMIO入力を選ぶ。
IOMMU inventoryのPCI endpointへ対応する入力を準備する場合は、明示的な
`--pci-iommu-input`を選ぶ。modern PCI keyboard/mouse、`iommu_platform=on`、
virtio-IOMMU（boot-bypass off/4K granule）を固定し、MMIO/USBの自動追加を止める。
`--virtio-input`、`--no-iommu`、input/IOMMUのcustom overrideとの混在は拒否する。
固定capture・strict collaboration profileでは新flagを拒否するため、既存hello-hotload/surface-captureの
承認や実行分類を流用して起動しない。対応する正規実行入口が未対応なら停止する。
このworkload準備やQEMU property queryはactivation、実入力、GPU加速のproofではない。

## デスクトップを人が使う起動

DisplayOS が初期化する表示デバイスは、virtio-IOMMU 配下の PCI virtio-gpu（`addr=0x5`）だけである。素の `xtask run` が付ける MMIO の `virtio-gpu-device` はこの経路に乗らず、ゲストは起動するが QEMU の画面は inactive のままになる。人が画面を見て操作するときは、開発 CLI の `python3 -I -S scripts/kagiroi_dev_cycle.py desktop` を使う。この入口は provider の導入を試みてから、次の起動を broker で実行する（時間は既定で 14400 秒）。

```bash
KAGIROI_QEMU_ACCEL=hvf out/broker/bin/kagiroi-broker --scope desktop --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- --arch aarch64 run --desktop
```

`--desktop` は `--pci-iommu-input` の入力一式、PCI の GPU、checkout ごとのディスク（[下記](#ディスクと構成の保存)）を付け、描画経路を選ぶ。

| `--renderer` | QEMU と表示 | DisplayOS | 選ばれる条件 |
| --- | --- | --- | --- |
| `auto`（既定） | 下の 2 行のどちらか | 同左 | 固定の Mac provider の 5 ファイルがこの checkout にあり pin と一致し、窓を出す起動なら GPU。それ以外は CPU |
| `gpu` | provider の QEMU、`virtio-gpu-gl-pci`、`cocoa,gl=es`、`-nic none` | `dawn-virgl` を加えてビルド | 使えなければ `DESKTOP_GPU_UNAVAILABLE` と理由を出して止まる |
| `cpu` | PATH の QEMU、`virtio-gpu-pci`、既定の cocoa | 既定の feature | 常に選べる |

起動時にホストが `desktop: renderer=…` と理由を表示する。実際に使われている経路は、ゲストの Frame パネル、`shell fps`、KLog2 の `DawnRendererSelected` が示す。provider は `scripts/kagiroi_dawn_provider.py` がユーザー単位のキャッシュから入れる（開発 CLI の `desktop` は GPU を選べる起動の前にこれを試す）。provider の QEMU には option ROM がないので、`--with-net` を付けない GPU の起動では既定の NIC を外す。broker は有限の時間で終える（既定 14400 秒、`--timeout-secs` で変える）。

`--desktop` は `--virtio-input`、`--pci-iommu-input`、`--no-iommu`、capture の指定、表示・入力・IOMMU・block デバイスの `--qemu-extra`、`--virtio-blk` と併用できない。GPU の起動では `--qemu-binary` と `--display-backend` も指定できない。これは開発診断の入口である。画面、窓、host の成功は live / release の合格根拠にならない。GPU の証跡は [Dawn の固定 GPU 起動](qemu-virgl-metal-cli.md#2-dawn-の固定-gpu-起動) の封印済み workload で集める。

### 画面の大きさ

通常の Dawn と開発用の録画は、既定で 4K（3840×2160、表示倍率 2 倍）。別の大きさにするときは、開発 CLI の `desktop` に `--res 1920x1080` のように渡す（`xtask run --desktop --res <幅>x<高さ>` と、録画の `record --res <幅>x<高さ>` も同じ）。イメージはこの大きさ用にビルドされ（Kernel と OrchestratorOS がフレームバッファをこの大きさで確保する）、表示デバイスの `xres` / `yres` にも同じ値が入る。大きさを変えると再ビルドになる。

- 上限は 3840×2160（フレームバッファ約 32 MiB）。超える指定は、起動の前に `DESKTOP_SIZE_UNSUPPORTED` と理由を出して止まる。CPU の描画と GPU の描画のどちらも 3840×2160 まで起動する。
- デスクトップは、画面の大きさによらず `aarch64-large-user-images` 構成を使う。4K でデバイスの領域と各サービスの画面を同時に保持し、どの大きさでもプログラムを多く開けるように、システム全体の資源表に余裕を取る（65,536 件の表は、1920×1080 で窓を 10 個開くと尽きた）。Kernel のヒープは、足りなくなると空いている RAM を 16 MiB ずつ取って広がる。RAM の 64 分の 1 はこのために残し、プログラムのページには渡さない。GPU 用の DMA 登録は 1 つのまま、DisplayOS は一度に最大 1,024 ページずつ CPU から参照できるようにする。すべて成功するまで描き始めない。
- 上限を決めているもの: GPU の描画は、スキャンアウトの転送元・デスクトップのテクスチャ・窓のアトラス（それぞれフレームバッファ 1 枚分）と粒・起動時のテクスチャ・制御リングを 1 つの連続した DMA 領域に置く（3840×2160 で 26,826 ページ）。この領域は 1 回の確保（`EXO_ALLOC_UNMAPPED_RAM_MAX_PAGES_V1` = 32,768 ページ、128 MiB）と 1 回の IOMMU 登録（同じ 32,768 ページ）に収まる必要がある。DisplayOS が持てる RAM の capability は 1 ページに 1 つで 65,280 まで（Kernel が位置を 16 bit で記録するため、これ以上は増やせない）。3840×2160 の GPU の描画は、クライアントのバッファを除いて約 44,000 を使う。窓の画素プールの予約と DisplayOS のヒープの窓（384 MiB）も 3840×2160 を前提にしている。これより大きい画面には、DMA 領域を分ける変更と、capability を複数ページで 1 つにする変更が要る。
- `--res` 単独は指定した大きさで固定する。窓に追従させるには `python3 -I -S scripts/kagiroi_dev_cycle.py desktop --res 2560x1440 --start-res 1280x720` とする。xtask の入口は `run --desktop --res 2560x1440 --desktop-start-res 1280x720`。この例では 2560×1440 分のフレームバッファを起動時に予約し、1280×720 から始める。CPU の描画も GPU の描画も追従する（`--renderer` / `--desktop-renderer` を省くと、開始寸法を付けた起動は CPU を選ぶ。GPU で追従させるには `gpu` を明示する）。
- 追従時はスクリーンの幅・高さ、シェルの配置、ポインタの可動範囲、Wayland クライアントの出力モードが変わる。予約より大きい要求は軸ごとに予約の端に収め、640×400 に満たない要求は現在の表示を維持する。QEMU の Cocoa ウィンドウは Retina のバッキング画素数を通知する。窓を変えてから画面が追従するまで、GPU の描画の実測で 1.4〜1.8 秒かかる（QEMU は寸法の通知をまとめてからゲストに伝える）。窓つきで起動した直後の Cocoa の窓は 320×240 pt で、GPU の描画はその寸法（640×480）で始まり、CPU の描画は開始寸法をその窓に縮めて表示する。どちらも窓を広げると追従する。
- CPU の描画は、予約した 1 つのリソースのうち表示する範囲（`SET_SCANOUT` の矩形）だけを変える。GPU の描画は、行の長さが幅と同じ出力を 1 つ前提にしたパイプラインで描くので、寸法ごとに出力を作り直す: 描画中のフレームの完了を待ち、古い出力のパイプライン（コンテキストとテクスチャ）を閉じ、新しい寸法の出力をもう一方の ID（1 と 11 を交互に使う）で作って、次のフレームからパイプラインを始め直す。画面は新しい出力の最初のフレームが描けるまで古い出力を表示し続け、描けた時点で `SET_SCANOUT` を切り替えてから古い出力を解放する。新しい出力の転送元は、予約済みの DMA 領域の先頭をそのまま使う（確保・登録・解放はしない）。窓をドラッグしている間は寸法の要求が続くので、GPU の描画は最後の要求から 120 ms 変化がなかった寸法だけを採る（CPU の描画は要求ごとに追従する）。切り替えの経過はシリアルの `[GUI][GPU] display mode … output=… shown=…` と `[GUI][GPU] output … on scanout, output … released` に出る。
- 窓の画素プールは画面の画素数に比例して確保され、端末 4 つまで開ける点は大きさによらない。
- GPU の描画が確保できた配置は、シリアルの `[GUI][GPU] dawn backing layout=… index=…` に出る。`complete` がすべての部品（デスクトップのテクスチャ、窓のアトラス、粒、起動時のテクスチャ、カーソルの行）を持つ配置で、3840×2160 までこの配置になる。それ以外の名前は、足りなかった部品を示す。
- 幅 2048 を超える画面でも、文字のコンソールは画面の幅まで使う（1 行 512 桁まで）。
- 通常のデスクトップは `xtask/src/cmd/desktop_run.rs` の `DEFAULT_DISPLAY` を使う。明示した `--res`、両方指定した `KAGIROI_FB_MIN_W` と `KAGIROI_FB_MIN_H`、既定の順に選ぶ。表示デバイスとビルドに同じ値を渡す。録画の `RECORD_DISPLAY` との一致も xtask の試験で確認する。
- 通常のデスクトップ以外で使う基準は `libraryOS/common/src/display_size.rs` の `DisplaySize::DEFAULT`（1280×720）。xtask、DisplayOS と OrchestratorOS、ホスト側の検証器はこれを使う。依存できないソース（Kernel の entry、Cargo の metadata、broker、Python のツール）は同じ値を書き、xtask のテスト `default_display_size_mirrors` が全部の写しを照合する。x86 の `boot/build.rs` だけは、環境変数なしで直接ビルドしたときの既定が 1024×768 のまま（xtask 経由では常に大きさが渡る）。
- [Dawn の開発用入力台本と連続撮影](#dawn-の開発用入力台本と連続撮影)（`--initial-export-dawn-visual`）は `--res` で大きさを指定できる。
- 封印済みの検証用プロファイル（[Dawn の固定 GPU 起動](qemu-virgl-metal-cli.md#2-dawn-の固定-gpu-起動)と、入力 VM の capture）は、1280×720 で取った基準と比べるので、プロファイルごとに基準の大きさを 1 つ持ち、デバイスの `xres` / `yres`、ビルドの `KAGIROI_FB_MIN_W/H`、検証する画素数と読み取り上限をそこから決める。別の大きさは理由を出して断る（xtask は `MAC_GRAPHICS_DISPLAY_SIZE_FIXED`、broker は `native_qemu_manifest_display_size_fixed`、検証スクリプトは `INPUT_RENDER_WORKER_DISPLAY_SIZE_FIXED`）。
- OrchestratorOS を dev-service hotload で差し替える起動は、フレームバッファの大きさがビルド署名に入らない。hotload の capsule の manifest が `framebuffer` にビルド時の大きさを記録し、起動時の大きさと違えば `hotload capsule framebuffer size mismatch` を理由に作り直しになる。

### 表示の倍率

表示領域が幅 3200 画素以上かつ高さ 1800 画素以上なら標準で 2 倍、それ以外は 1 倍。4K では 1920×1080 単位の配置を使い、端末の 1 文字は 18×32 画素になる。開発 CLI の `desktop`、`xtask run --desktop` と録画の `record` に `--scale 1` などを指定して上書きできる。選択肢は 1、1.25、1.5、1.75、2、3、4。DisplayOS は起動時の倍率用にビルドする。倍率の変更は同じ解像度でも再ビルドの対象になり、`--no-build` での古いイメージの再利用も区別する。`KAGIROI_UI_SCALE_QUARTERS` は 1 倍のビルドでは未指定にする。換算の定義は `libraryOS/common/src/display_scale.rs` にある。

- 倍率は「1 単位が何画素か」を決める。画面は `--res` の画素数のままで、1.5 倍の 1920×1080 は 1280×720 単位ぶんの広さになる。デスクトップは 640×400 単位以上の画面に置けるので、足りない組み合わせ（1280×720 の 2 倍など）は起動の前に `DESKTOP_SCALE_TOO_LARGE_FOR_DISPLAY` と必要な大きさを出して止まる。1〜2 の 1/4 刻みと整数 3、4 以外の値は `DESKTOP_SCALE_INVALID`。
- 1 倍と 2 倍は GPU と CPU の両方を使える。1.25、1.5、1.75、3、4 倍は CPU に限る。CPU 専用の倍率で `--renderer auto` は CPU を選び、`gpu` の指定は `DESKTOP_SCALE_NEEDS_CPU_RENDERER` で断る。
- シェル（上下のバー、パネル、検索、メニュー、通知）は配置も文字も単位で持ち、描くときに画素へ換算する。文字と図形は拡大後の大きさで輪郭から描くので、中間の倍率でもにじまない。1 単位の線は 1.25 倍で 1 画素、1.5〜2 倍で 2 画素。3 倍と 4 倍では各 3、4 画素。起動の表がデスクトップへ変わる演出と、窓の出入りの粒の演出は倍率 1 のときだけ動き、倍率があるときはすぐ表示する。
- 端末の 1 文字は 9×16 単位で、画素では 1.25 倍 11×20、1.5 倍 14×24、1.75 倍 16×28、2 倍 18×32、3 倍 27×48、4 倍 36×64。文字は輪郭からその大きさで描く。
- Wayland のクライアントには `wp_fractional_scale_v1` で実倍率を、`wl_output` の scale で切り上げた整数を、`zxdg_output_v1` で単位での画面の広さを伝える（倍率 1 ではどれも広告しない）。クライアントは `wp_viewport` で面の大きさを単位で指定し、バッファを画素の大きさで描く。窓の大きさ・位置・ポインタの座標は、DisplayOS の中では画素のまま扱い、クライアントとのやり取りのときだけ単位に換算する。倍率に追従しないクライアントは、自分で指定した整数の `buffer_scale` の大きさでそのまま表示される（拡大縮小はしない）。
- 封印済みの検証用プロファイルは倍率 1 で取った基準と比べるので、倍率の指定を断る（xtask は `MAC_GRAPHICS_DISPLAY_SCALE_FIXED`、capture と strict の環境検査は `KAGIROI_UI_SCALE_QUARTERS` を禁止する）。DisplayOS も封印済み workload と 1 倍以外の組み合わせや、GPU と端数のある倍率の組み合わせをビルド時に止める。

#### 4K の表示と録画

4K 画面で文字を読みやすくするには、開発 CLI の `desktop --renderer cpu --res 3840x2160 --scale 3` を使う。3 倍なら 1280×720 単位、4 倍なら 960×540 単位の広さになる。4 倍は小さい動画プレーヤーで操作を見せるときに向く。実際の描画と録画はどちらも 3840×2160 画素のまま。表示領域を広く取りたいときはゲストの端末で `shell side hidden` を使う。戻すには `shell side right` を使う。

`scripts/kagiroi_dawn_record.py record` にも `--renderer cpu --res 3840x2160 --scale 4` を渡せる。入力台本は倍率にかかわらず物理画素で座標を指定する。録画時の倍率はビルドで決まるため `--no-build` と明示的な倍率指定は併用できない。原寸の PPM は 1 枚約 24.9 MB になるため、記録する時間と取り込み頻度に合わせて容量を確保する。検証では原画の時刻と表示中の点滅の両方を確認する。

### ディスクと構成の保存

`--desktop` はディスクも付ける。既定はこの checkout の `out/desktop/disk.img` で、最初の起動が 8 MiB のゼロの raw image を作り、以後の起動は同じ image をそのまま使う（xtask は既存の image を書き換えない）。StorageOS はゼロのディスクをそのまま使い始め、名前付きファイルの表とデータを最初の保存で書く。ディスクは GPU と同じ virtio-IOMMU 配下の modern `virtio-blk-pci`（`addr=0x6,iommu_platform=on,disable-legacy=on`）として付き、OrchestratorOS が入力 2 台・GPU・ディスクを一つの cohort として検査してから StorageOS に渡す。slot を 6 に固定するのは、virt の INTx が slot と pin から 4 本に割り振られ、cohort の各 member が自分の線を受け取るためである（既定の NIC を外す GPU の起動で QEMU に任せると slot 1 になり、GPU と同じ線を共有して StorageOS の作成が BootInfo の結合で止まる）。起動時にホストが `desktop: disk=…` と、新しく作ったか前の image を使うかを表示する。

- `--desktop-disk <path>` は別の image を使う。無ければ同じ大きさで作る。8 MiB より小さいもの、通常のファイルでないもの、`,` や改行を含むパスは起動前に拒否する。
- `--desktop-disk none` はディスクを付けない。Storage 行は `no disk` で、`shell save` はその起動の間だけ有効と表示する。
- `--virtio-blk`、`--virtio-blk-extra`、block デバイスを足す `--qemu-extra` は `--desktop` と併用できない（`DESKTOP_OWNS_THE_DISK`。cohort が受け入れるディスクは 1 台）。
- 同じ image を使う起動を同時に 2 つ動かさない。
- `out/desktop/` は storage-lifecycle の出力回収（`out/images` など）と bulk 圧縮（`out/review`、`out/run`）の対象外である。構成を初めに戻すには、起動していないときに image を消す。

`shell save` は構成を StorageOS の名前付きファイルとしてディスクに書き、書けたら「設定をディスクに保存しました」と知らせる。設定の画面、検索、右クリックのメニューで人が変えたことは、`shell save` を打たなくても、その変更だけが同じファイルに残る。次の起動は保存された設定を読み込む。読めたことは知らせず、読めないとき、戻せないときだけ知らせる。Services パネルの Storage 行は、この名前付きファイルの channel で StorageOS が答えた内容を表す。ディスクから答えれば `mounted`、ディスクがなければ `no disk`、満杯なら `full`、書込みの失敗や結果不明なら `error`（この2つは注意）。起動の 10 秒の間は答えを待つ `starting` / `waiting` で、その後も StorageOS が channel に付かなければ `not attached`（注意）になる。DisplayOS の旧 LogFS の mount はこの起動の BootInfo にない旧共有キューを必要とするので、channel のある起動では待たずに省く（以前は約 5 秒待って `no device` を出していた）。

### 起動したまま更新する

デスクトップを動かしたまま、サービスやプログラムの新しい版を入れられる。開発 CLI の `desktop` は起動の前に、ディスクの `/home` の後ろへ更新の置き場（パッケージの像と、書き足すための空き 1 GiB。空きは実際の容量を使わない）を用意する。ディスクの元の中身は変えない。Mac 側の控えは `out/desktop/disk.packages`。

新しい版は、Mac の端末から `python3 -I scripts/kagiroi_update.py push apps/live_swap/packages/counter-1.0.0` のように届ける。デスクトップに「更新が届きました」と出る。札の「入れる」を押すと、その札が告げた更新だけが入る。権限が増える、何かを外すなど、先に見てほしいものの札は「開く」になる。端末では次を使う。

| 端末のコマンド | すること |
| --- | --- |
| `update` | 届いた更新、入り方、確認する理由、いまの版と動いているサービスを見る |
| `update status` | 導入した版と、実際に動いていると確認できた版を見る。更新の確認や適用はしない |
| `update status --name kagiroi-desktop --json` | デスクトップ本体だけを機械向けに調べる。`--name 名前` を省くと全件、`--json` を省くと人向け |
| `update apply` | 見た内容をそのまま入れる。見たあとに別の更新へ変わっていたら、もう一度見せる |
| `update undo` | 最後の変更の一つ前に戻す |
| `update auto on` | 確認なしで入れる（次に起動するまで）。権限が増えるもの、再起動が要るもの、一度戻したもの、外すものは、それでも確認する |

AIが更新を見守るときは `update status --json` を使う。届いた更新を確認済みにはせず、前に人が確認した内容も変えない。現在のシステムと利用者の領域が対象で、棚や届いただけの候補は含めない。名前で絞って該当しなければ空の配列になる。パイプの上限（256 KiB）を超える一覧は途中まで出さず、名前で絞るよう案内する。

- `kagiroi.update.status.v1` の `packages` には、領域、世代、パッケージID、導入版（`installed`）、状態（`state`）、判明した稼働版（`running`）と理由が入る。稼働版を確認できなければ `null`。監督が動いていてもその版は推定しない。両領域に同名のものがある場合は `ambiguous`、通常のアプリなどで稼働を観測していない場合は `unobserved`。
- 読み込み中は `loading` と千分率、試用中は `trial` と判明している場合の期限（起動からのミリ秒）を返す。`running` は稼働中、`different` は別の版で稼働中、`refused` は適用できなかった版、`stopped` は停止中、`failed` は前回異常終了したもの。読み取り専用の診断で、承認や起動検査、リリースの証明には使わない。

画面で見るときは、左の列の「更新」（下向きの矢印）を押すか、札の「開く」を押す。デスクトップ、カーネル、サービス、プログラムが段に分かれて並び、いまの版、届いた版、試している残り秒数、Mac で作っている途中かどうかが見える。その場で入れ、下の時点の列から前の状態へ戻せる。

- 入り方は説明書きの `apply` で決まる。`live-swap` は動かしたまま入れ替わり、新しい版がうまく動かなければ前の版へ自動で戻る。`next-launch` は次に開いたときから（端末では `pkg run <名前>`）、`reboot` は再起動のあと。
- サービスの監督（`kagiroi-live-swap`）は、置き場にサービスがあるときだけ DisplayOS が裏で起動する。止まれば起動し直し、サービスは確定していた途中結果から続ける。途中結果は `/home/.kagiroi/services` に 2 秒に 1 回まで控えるので、OS を起動し直しても続きから始まる（ディスクのない起動では `/tmp` に置き、残らない）。ただし、外への作用の途中だったサービスは、同じ作用を 2 度しないよう自動では続けない。監督そのものも、サービスを止めずに入れ替わる。出力はシリアルの `[LIVE]` に出る。
- 中身を変えて版の名前を変えなかったときは、`1.0+2` のような版にして送る。
- 説明書きに `news = "絵をファイルに残せます"` のように書くと、変わったことが、届いた知らせ、更新の画面、棚の「新しくする」に出る（1 行、60 文字まで）。デスクトップ本体とカーネルは `python3 -I scripts/kagiroi_update.py desktop --news "…"` で付ける。`watch` は、直したファイルの名前を自分で付ける。
- `remove <名前>` は外す更新を届け、`status` はディスクの今の版を並べる。デスクトップが動いていないときに届けたものは、次の起動で知らせる。
- `push` は `prepare` が作った道具を使う。デスクトップが動いている間はその checkout の broker が空かないので、Rust のプログラムは先に作っておくか、別の checkout で作る。
- 予約サービス（MemoryOS、IoOS など）は、まだこの方法では替わらない。

#### 保存するたびに届ける

`python3 -I scripts/kagiroi_update.py watch` は、ソースを保存するたびに新しい版を作って届ける。名前を付けなければデスクトップ本体とカーネルが対象で、`watch desktop apps/live_swap/packages/counter-1.0.0` のようにパッケージのフォルダーも並べられる。起動と一緒に始めるなら `python3 -I -S scripts/kagiroi_dev_cycle.py desktop --watch`。何を見張るかは、Cargo が前のビルドで読んだと言ったファイルで決まる。作っている間と作れなかったときは、更新の画面にも出る。入れるのはいつもデスクトップの側で、`update auto on` にしておくと保存だけで替わる。

#### 棚からプログラムを入れる

更新の画面の「棚」に、入れられるプログラムが並ぶ。Ctrl+P で「棚」と打っても開く。カードを選ぶと、上の舞台に絵と説明、触れる物が出る。「入れる」を押すとその場で入り、「開く」で使える。「外す」でいつでも戻せて、書いた物は残る。待っている更新があっても、そのまま待ち続ける。

キーボードでは、Tab でカードへ移り、← → で選び、Enter で「入れる」か「開く」を押す。入れてある物は、カードから Tab を 2 回押すと「外す」に移る。

下の「セーブポイント」には、これまでの世代が並ぶ。前の点を選ぶと、戻したときに変わる物が先に出て、確かめてから戻せる。

| したいこと | 端末での書き方 |
| --- | --- |
| 並んでいる物を見る | `pkg shelf` |
| 入れる・外す | `pkg install <名前>`、`pkg remove <名前>`。先に中身を示し、表示された `--confirm` を付けると進む |

- 並ぶのは [apps/shelf](../../../apps/shelf) のフォルダー。1 つが 1 つのパッケージで、`lib` の部品と日本語のフォントは詰めるときに加わる。足したり直したりした物は、次に `desktop` で起動したときに並ぶ。
- 説明書きに `display = true` と書いたプログラムは、自分の窓で開く。端末はすぐ次に使えるので、続けて別の物も開ける。
- 中身を変えて版を変え忘れても、`1.0+2` のように別の版として並ぶ。入れてある物より新しければ「新しくする」が出る。
- 棚の絵は、説明書きの `icon` に書いた PNG から粒で描く。書かなければ、名前から決まる形になる。
- 窓は、ゲストのメモリ（既定 2 GiB）が許すだけ開ける。1920×1080 では 13 個まで開いた。足りないときは開かずに、端末と画面の知らせで「使っていない窓を閉じてください」と出る。
- 開いたプログラムが途中で止まると、わけを添えた札が出る。エラーを書いて終わったときは、その最後の 1 行が「最後の言葉」として出る。「もう一度開く」で開き直せる。止まる前の変更がそのプログラムの更新だけなら、「前の版に戻す」も出て、押すと前の版で開き直す。自分で閉じたときは何も出ない。
- OS を起動し直すと、その前に窓を開いていたプログラムを知らせる札が出る。「開き直す」を押すと、まとめて開く。自分で閉じたもの、外したパッケージのものは入らない。開いていた文書までは戻さず、覚えるのは 6 個まで。`history = off` のときは覚えない
- 棚に並ぶだけでは何も動かない。ディスクには起動のたびに最新の 1 組だけを置く。
- `pkg install jwcad` のように配布元の一覧にある名前は、これまでどおり配布元から取る。

**Assemblium で保存済みの HTML を読む**

1. 初回だけ、Mac 側で Python 3.11 以降、broker と Rust の `aarch64-unknown-linux-musl` を用意する。[準備スクリプト](../../../scripts/kagiroi_assemblium.py) を Python の `-I -S` 付きで実行する。`--fetch` を指定したときだけ、[公式の Linux x86-64 版 v0.10.1](https://github.com/abedelez/assemblium/releases/tag/v0.10.1) と不足している互換実行器の材料を取得し、照合する。通常の起動では取得しない。
2. オフラインで準備する場合は、代わりに `--archive <配布物の.tar.gz>` と、保存済みの材料 `out/compat/x64-src` を使う。同じソースから作った実行器を再利用する場合だけ `--prepared <準備済みディレクトリ>` を足す。
3. 次にデスクトップを起動したら「更新」→「棚」→「Assemblium」で「入れる」「開く」と進む。端末では `pkg install assemblium` を確認してから `pkg run assemblium`。見本のほか、入力欄に貼った HTML や `pkg run assemblium /workspace/page.html` で指定した文書を開ける。
4. 「CSS 見本」で描画を試せる。プレビューは 664 × 302 で、日本語が「?」になる場合は「本文」に切り替える。Markdown、リンク一覧、読み上げ用の構造も取り出せる。URL や外部素材は取得しない。
5. 「外す」または `pkg remove assemblium` でアンインストールする。準備スクリプトの `--disable` は次の棚への掲載だけを止め、導入済みの版とキャッシュは残す。

読み込みは `/home` または `/workspace` 以下にある 1 MiB 以内の通常ファイル（.html、.htm）に限る。リンクを含むパスは使えない。互換実行器には選んだ文書の写しだけを渡す。変換は 15 秒までで、画像を含む標準出力と標準エラーの合計が 64 KiB を超えると表示できない。

#### プログラムが触れてよいファイル

ユーザーのパッケージとサービスは、説明書きの `[caps] fs` に書いた場所だけに触れられる。書いていない場所は、見ることも変えることもできない。システムのファイルは読めるが、変えられない。

| したいこと | 書き方 |
| --- | --- |
| 説明書きのとおりに開く | 更新の画面で三角の付いたプログラムを押すか、Ctrl+P で名前を探す。端末では `pkg run <名前>`。触れられる場所を先に表示する |
| 今回だけ広げる | `pkg run --allow home:rw <名前>` |
| どのプログラムでも絞って開く | `run --only home:ro,tmp:rw <プログラム>`。`none` はどこにも触れない。窓を開くものには `--window` も付ける |

- どのプログラムも、`[caps]` に何も書かなくても、専用の置き場 `/home/.apps/<パッケージの名前>` を持つ。`HOME` はここを指すので、設定や履歴は OS を起動し直しても残る。ほかのプログラムの置き場は、`home:rw` を持っていても見えない。`run` で直接開いた、絞っていないプログラムからはすべて見える。
- パッケージを更新しても外しても、置き場はそのまま残る。要らなくなったら `/home/.apps/<名前>` を消す。前の版の控えは `/home/.apps/.kept/<名前>` にある。ディスクを付けずに起動したときと、`run --only` だけで絞ったときは、専用の置き場は無い。
- 新しい版で初めて開くとき、置き場の控えを取る。版を戻してから開くと「データも戻す」の札が出て、その版を使っていたときのデータで開き直せる。端末では `pkg run --old-data <名前>`。もう一度すると、戻す前のデータに替わる。書いた内容が見えなくなるのを防ぐため、押さなければ今のデータのまま開く。控えは 3 つの版まで残す。2,000 個か 32 MiB を超える置き場は控えを取らず、そのことを知らせる。`/home` のほかのファイルと、サービスの置き場は対象外。
- 場所は `home`（自分のファイル）、`work`（作業フォルダー）、`tmp`（一時ファイル）。`ro` は読むだけ、`rw` は読み書き。Tab で選べる。
- 一度手放した権限は、そのプログラムも、そこから起動したものも、取り戻せない。隠した場所は `EACCES`、読むだけの場所への書き込みは `EROFS` になる。
- 更新の画面では、3 つの印がどこに触れられるかを表す。長い線は読み書き、短い線は読むだけ、斜線は見えない。
- サービスの説明書きの `[caps]` に書けるのは `fs` だけ。サービスを直したら、版と一緒に範囲も入れ替わる。監督に端末から直接渡した版（`pkg begin`）は絞らない。
- 絞らないものは、画面（`display`）、kex 形式のプログラム、サービスの監督そのもの。ネットワークは、これとは別に、許可の行がなければ使えない。`tmp:rw` を持つプログラムどうしは同じ `/tmp` を見る。
- 隠した場所に `cd` はできるが、中は見えない。
- 起動イメージに最初から入っている `/workspace` のファイルは、システムのファイルと同じ扱いで、`work` を求めないプログラムからも読める。あとから変えたファイルと足したファイルは見えない。

#### `/home` に残るもの

中身は、棚の「ファイル」で見て片づけられる。絵は小さな見本、文書は初めの数行が見える。絵は「大きく見る」か Enter で窓いっぱいに開き、← → で前後の絵へ、Esc で並びに戻る。並びの中も矢印キーで選べる。上の欄に言葉を入れると、`/home` 全体から、名前に合う物、中に書いてある物の順に並ぶ。文書は初めの 64 KB までを探し、0.6 秒で切り上げる。「置いてある場所へ」で、その物が入っているフォルダーに移る。Ctrl+P で言葉を打ち、最後に出る「ファイルから探す」を選んでも、同じ探し方で開く。文書は「書き直す」でその場で直せる（1 MB まで）。「保存する」を押すまで、元の文は変わらない。開いているあいだにほかのプログラムが書き換えていたら、保存の前に知らせる。捨てた物は「ゴミ箱」に入り、「元の場所へ戻す」で戻る。戻す先に同じ名前の物があれば、`メモ (2).txt` のように並べて置き、上書きはしない。「完全に消す」は 2 度押すと消え、これだけは戻せない。「おえかき」の「絵を残す」は `/home/絵` に絵を書き、「ファイル」に自然に増える。「.」で始まる名前と、ほかのプログラムの専用の置き場は出ない。

`/home` はディスクにあり、OS を起動し直しても残る。4 MiB の読み書きは 0.2 秒ほどで、`/tmp`（メモリの中）より遅い。書き込める共有の写像（`mmap` の `MAP_SHARED` と `PROT_WRITE`）も使え、書いた内容は残る。読むだけで写して、あとから書けるように変えた場合も同じ。sqlite の WAL もここで動く。ファイルの終わりより先まで写すことはできない（`ENXIO`）。

#### デスクトップ本体（DisplayOS）を替える

デスクトップを開いたまま DisplayOS のソースを直し、Mac の端末から `python3 -I scripts/kagiroi_update.py desktop` を流す。

動いているデスクトップの `xtask run` 自身が、起動したときと同じ設定で新しいコードを作る（broker が空くのを待たなくてよい）。できると、ほかの更新と同じ札が出る（返事を待つ札は 30 秒残る）。「入れる」か `update apply` で、窓、端末の中身、動いているプログラムをそのままに、次の描画から新しいコードが動く。`update undo` で戻る。

- 直してよいのは、コード、新しく足す静的変数、動いているデータの形。構造体の欄や列挙の選択肢を足したり消したりしたときは、動いている値を新しい形に組み替えてから続ける。欄は名前で対応させ、新しい欄は数なら 0、入れ物なら空、`Option` なら `None` から始まる。
- それで決まらない欄（たとえば新しい列挙の値）は推測せず、何を書けばよいかを示して断る。ソースに `live_start!(Window.pace: f32 = 1.0);` のように書くと入る。組み替えられない物があるときは、動いている値に触れる前に断る。その変更は、デスクトップを起動し直すと入る。
- 一度断られた版も、次に起動したときにもう一度試す。
- 入れたあと 20 秒は試用で、panic、メモリの確保の失敗、スタックのあふれ、許されない場所への読み書きが起きたときと、1 回の処理が 5 秒たっても終わらないときは、人が何もしなくても前の版に戻り、その版は次の起動でも使わない。5 秒は、これまでに測った最長（Mac に負荷をかけすぎたときの 0.9 秒）の 5 倍あまりにしてあり、遅いだけの版は戻さない。気づける固まり方と気づけない固まり方は、[live-swap-v1 の 5.9](../../plans/live-swap-v1-20261208.md#59-デスクトップ本体のコードを替える12-23) の表にある。気づけなかったときは、デスクトップを起動し直すと前の版で始まる（試用中という印がディスクに残っているため）。
- 入れられるのは 1 回の起動で 24 版まで。使い切ると、起動し直すよう断る。
- 使うディスクを変えずに同じイメージで起動し直すと、入れた版で始まる。ソースからイメージを作り直した起動では、イメージの版が動く。古い版のための更新は「いま起動している版のために作られたものではない」と断られる。
- Linux のプログラムとサービスは別のプロセスなので、止まらない。
- Memo で変換している途中に替わっても、読み、候補、選んだ候補、本文、選択、Undo の記録はそのまま続く。試用中の版がキーを処理している途中で倒れたときは、前の版がそのキーの前の状態に戻し、同じキーをもう一度処理する。保存を頼んだ所や、保存が終わったと知らせる前に倒れたときも、保存は 1 回だけになる。

#### 変換の途中で版を替える試験

`scripts/kagiroi_live_sentence.py` は、Memo で一文を変換している途中に DisplayOS を次の版へ替え、同じ文を書き終えて保存できるかを、画面なしの QEMU で確かめる。入れるのは、替わる版が 2 つ、変換を確定するキーか保存の途中で倒れる版が 4 つ（panic、許されない場所の読み出し、スタックのあふれ、メモリの使い切り）、固まる版が 3 つ（止まらないループ、終わらない待ち、開かない錠）、3 秒かかるだけで固まってはいない版が 1 つ。

`python3 -I scripts/kagiroi_live_sentence.py` に、`build`、`all --runs 5`、`film change`、`film hang` を 1 つずつ、この順に渡す。ビルドと QEMU の起動は、スクリプトの中で broker を通すので、外側に broker は付けない。

- `build` は、試験用の feature `live-sentence-trial` を付けたデスクトップと、そこから替わる 10 の版を作る。製品のビルドには、この feature のコードは入らない。版を作る間だけソースを書き換えて元に戻すので、対象の 2 つのファイルに未コミットの変更があると始めない。
- `all` は、版を替えない 1 回、替わる版を入れる `--runs` 回、倒れる版を入れる 1 回、固まる版を入れる 1 回、いちばん長い文書（約 64 KB）で試用の前・中・後のキーを測る 1 回を続けて行い、表を出す。数値は `out/review/live-sentence/report.json`、1 回ごとの画面と生の記録は `runs/` に残る。満たさない条件が 1 つでもあれば終了コードは 1。
- `film` は同じ操作を録画し、`film-change/run/video.mp4` と、何秒に何が映るかを書いた `contents.txt` を作る。`film hang` で入れるのは、終わらない待ちで固まる版 1 つだけ。録画は画面の写しを取る分だけ遅くなるので、時間は `all` の結果を使う。
- 比べるのは、キーを 1 つ処理するごとの読み、候補の並び、選んだ候補、カーソル、本文、選択、Undo と Redo の数。替えなかった回と、すべてのキーで同じでなければならない。
- 止まった時間は、前の版の最後のステップの終わりから、新しい版の最初の表示まで。新しい版が届いたことには、最後の入力から 0.5 秒あいたときに気づく。そのあとの読み込みと交代は、打っている間にも進む。
- 版の交代に打鍵を重ねるため、試験用の版は、新しいコードを読み終えると次のキーを待ってから替わる。待っている間もデスクトップは動いているので、止まった時間には含めない。
- ほかの重い処理が動いていないときに測る。1 回ごとの負荷は `report.json` の `uptime` に残る。Mac の空きがほとんどないと、交代の間に打つはずのキーが間に合わず、「交代の間に打ったキーがある」や「打ち直したキーはない」が不合格になることがある。
- 固まっている間に打ったキーは、入力装置の列に 16 打ほどまで残り、戻ったあとに順に効く。それを超えた分は QEMU が受け取らないので、試験は同じキーをもう一度送り、送り直した数を記録する。

#### カーネルを替える

Kernel のソースを直して、同じように `python3 -I scripts/kagiroi_update.py kernel` を流す。

札の「入れる」か `update apply` で入る（`update auto on` でも、カーネルは人が押すまで待つ）。動いているプロセスはすべてそのままで、各 CPU が次に例外から戻るときに新しいコードへ移る。デスクトップ本体の更新と同時に届いたときは、本体の試用が終わってから入る。

- 直してよいのはコードと、新しく足す静的変数。データの形を変えたときと、眠っている CPU が居る命令（`secondary_idle_loop`）を変えたときは、理由を示して断る。
- 入れた Kernel が panic すると、マシンは自動で起動し直す。試用中に倒れた版は使わず、起動した版で始まり、「試している間に止まったので、前の版で起動し直した」と知らせる。開いていた窓は、起動のあとに出る知らせか、起動項目の先頭に残る「続きを開く」から開き直せる。
- 自動で起動し直すのは、入れた Kernel が panic したときと、デスクトップが起動から 60 秒を過ぎて panic したときだけ。Kernel が固まったとき、起動したままの Kernel が panic したとき、起動してすぐ倒れたときは、止まったままになる（同じ所で倒れ続けるのを避けるため）。
- 受け取るのは、いまの `xtask run` が署名したコードだけ。鍵は起動のたびに作り、ファイルにも引数にも出さない。起動し直すと、前に入れた版は「いまの起動のために作られたものではない」と入らず、そのときのソースで作ったカーネルが動く。
- 1 回の起動で 6 版まで。使い切ると、起動し直すよう断る。
- `desktop` の開発用の起動だけの機能で、release のイメージには入らない（Kernel の feature `aarch64-live-kernel`）。

仕組みは [live-swap-v1 の 5.9 と 5.10](../../plans/live-swap-v1-20261208.md#59-デスクトップ本体のコードを替える12-23) にある。

結果は開発用の診断で、live と release の合格根拠にはしない（シリアルの `[UPDATE]` も同じ）。

### 端末でファイルを扱う

`ls`、`cp`、`mv`、`rm`、`mkdir`、`cat`、`grep`、`find`、`sort` など 38 の命令と `cd` が使える。`help` の「基本の命令」に一覧が、`help cp` のように打つと使い方が出る。

- システムに入っているプログラム（`git`、`python3` など）と、`./名前` のように場所を書いたプログラムも、名前だけで動く。`run` は要らない。画面を持つプログラムは、今までどおり `run` か Start から開く。
- Tab は、命令の名前と、いまいるフォルダーとその 1 段下の名前を補う。`cd` の後ではフォルダーだけを出す。端末を開いてから何か 1 つ命令を動かすまでは、フォルダーの中身をまだ知らない。

- `*`、`|`、`>`、`&&` は、ほかの Linux の端末と同じ意味になる。`cd` で移った場所は端末ごとに覚え、`/home` の外か下にいる間はプロンプトに出る。`cd -` で 1 つ前の場所に戻る。端末から起動したほかのプログラムも、その場所から始まる。
- 書けるのは、デスクトップを使う人が書ける場所すべて（`/home`、`/tmp`、`/workspace`）。`rm` は元に戻せない。`/` や `/home` そのもの、いまいるフォルダーは断る。戻せる消し方は「ファイル」にある。
- デスクトップの命令（`update`、`pkg`、`note` など）と同じ行に並べたときは、1 つずつ順に動き、`|` の先には `grep`、`head`、`tail`、`wc`、`sort`、`uniq` が使える。
- 同じ名前がデスクトップにもあるときは（`date`、`less`）、デスクトップのほうが動く。

### 画面を写す

`PrtSc` で画面全体、`Alt+PrtSc` で今の窓だけを PNG に残す。Mac のキーボードに `PrtSc` は無いので、`Ctrl+P` で「画面を写す」を選ぶか、端末で `shot`（今の窓だけなら `shot window`、3 秒後なら `shot 3`）を使う。絵は `/home/画面の写し` に入り、札の「見る」で「ファイル」に開く。

### 終了と再起動

`shutdown` と `restart`（パレットの「電源を切る」「再起動」）は、保存が確定するまで最大 10 秒待ってから、OrchestratorOS を通して Kernel に PSCI の `SYSTEM_OFF` / `SYSTEM_RESET` を頼む。`shutdown` で QEMU は終わり、`restart` は同じ QEMU の中で起動し直す（`--desktop` は後から `-action reboot=reset` を渡すので、ほかの起動が使う `-no-reboot` より優先する。ほかの起動では再起動も QEMU の終了になる）。`--desktop` では `poweroff` と `power off` も `shutdown` と同じである。終われなかったときは理由を端末と下のバーに出し、何も止めずに使い続けられる。保存が確定しないことが理由のときは、`shutdown now` / `restart now` が保存を待たずに終える。PCI の GPU を付けない起動（固定の 19 段のキーボード capture など）の `poweroff` は従来どおり入力デバイスを止めてプロセスを終え、機械は止めない。
パレットからの終了・再起動は「やめる」が初期選択の確認画面を経る。未保存のメモやディスクの結果が不明な保存があると通常の終了要求を断る。AArch64で表示する稼働時間は各カーネル起動時のカウンタからの差であり、終了待ちの期限には従来の単調時計を使う。

### Mac側の記録の写し

外部AIの参加の状態をデスクトップにも出すときは、作業サーバー（[claude-agent.md](claude-agent.md)）を起動しておき、開発 CLI の `desktop` に `--workbench 127.0.0.1:12081` を付けて起動する（番号は作業サーバーの端末に出る）。

- 作業サーバーとデスクトップは別の checkout で起動する。作業サーバーは動いている間ずっと、その checkout の broker の処理として続き、broker は一つの checkout で一つずつ動かすため、同じ checkout のデスクトップは作業サーバーが終わるまで待つ。開発 CLI の `desktop` は、この checkout の作業サーバーを見つけると待たずに終了コード 75 で止まり、そのことを言う。作業サーバーは独立レーン（`scripts/kagiroi_parallel_workspace.py create`、作成後に `scripts/kagiroi_broker_install.py`）で、`--placement` にデスクトップ側の checkout の `out/cargo/debug` を渡して起動する。

- 受け付けるのは `127.0.0.1:PORT` だけである。端末に「この起動 4F2A」のような 4 文字が出る。デスクトップのシートと Mac の作業画面の同じ 4 文字と見比べられる。見分けるための番号で、本人確認ではない。
- 片道の表示である。デスクトップからは何も送らず、許可も停止もできない。仕組みは [ui_display.md の 2.5](../../architecture/as-is/ui_display.md#25-外部aimac側の写し)。
- この起動では、ゲストの UART の入力は写しだけが使う。旧来の serial のキーボードは働かないので、`--autoscript`、`--serial-input` とは併用できない（`DESKTOP_WORKBENCH_OWNS_SERIAL_INPUT`）。serial の出力はこれまでどおりログのファイルに出る。headless でも、既定の autoscript は送らない。
- 開発 CLI から起動すると、broker がデスクトップを終える時刻も渡し、その 10 分前から下のバーに「この画面は 23:40 に終わります」と出る。開発 CLI を通さない起動では、時刻を `--session-ends-unix-ms` で渡す（付けなければ出ない）。
- 作業サーバーが動いていなければ「Macの作業サーバーは動いていません」と出る。後から起動すれば、次の読み取りで表示が変わる。`--workbench` を付けずに起動したデスクトップでは、`ai` とシートが、つながっていないことと付け方を言う。

`run` の QMP は、QEMU に継承させた socketpair で、ポートもファイルもない。QMP はゲストへの入力と停止に加えて、この Mac でコマンドを動かすこともできるので、同じ Mac のほかのプログラムからは届かないようにしている。録画用の追加の QMP（下記）は、自分だけが入れるディレクトリの中の Unix socket を使う。`autogenesis target start` の常駐ターゲットも、同じ形の socket を一時ディレクトリの `kagiroi-qmp-*` に作り、`target stop` か `target reclaim` で消す。

ゲストにネットワークカードが付くのは、`--with-net` を付けたときだけである。付けたゲストは、インターネットに加えて、この Mac の `127.0.0.1` で待ち受けるすべてのサービスに `10.0.2.2` で届く。外へ出る必要がなければ `--net-isolated` も付ける。`--net-isolated` は `--hostfwd-udp` とは一緒に使えない（QEMU がゲストからの返事を捨てる）。

画面を VNC に出すときは、`run` に `--display-backend vnc=127.0.0.1:1` を付ける（`:1` はポート 5901）。Mac の窓を使わないので、Linux でも画面を見られる。アドレスを省いた `vnc=:1` も `127.0.0.1` だけで待ち受ける。パスワードはないので、同じコンピューターで動くほかのプログラムからも見え、操作もできる。ブラウザの noVNC で見るときだけ、`,websocket=127.0.0.1:5700` のように WebSocket を加え、noVNC を自分のコンピューターで配信する。QEMU は接続してきたページを確かめないので、開いている間は、ブラウザで見ているほかのサイトからも操作されうる。

```bash
out/broker/bin/kagiroi-broker --scope run-vnc --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- run --display-backend vnc=127.0.0.1:1
```

### 記憶を編む街へ移る

Dawn にフォーカスを置いて `F4` を押すか、レールの立方体または `shell view city` を使う。`F4` で途中から反転でき、街の通常表示で `Esc` を押すと元の作業に戻る。端末の前景プログラムや Linux のアプリケーションがキーを使っているときは、`F4` はそちらに届くので、立方体から入る。動きをオフにした時は画面をすぐに切り替える。

`1`〜`5` で電脳中枢、記憶の回廊、墨の織路、ネット飛行、雲海を選ぶ。左右キーで街区を選び、上下キーで拡大・縮小する。`A D` は旋回、`W S` は仰角、`Q E` は高さ、`0` は全景。`T` またはスペースで自動飛行を開始・停止する。動きをオフにした時は次の街区に移る。

電脳中枢では、更新と入れたプログラムの様子も街の光で分かる。対応する塔は 3 つある。カーネルは Kernel、デスクトップは DisplayOS、アプリとサービスは LinuxLibOS。

| 街の見え方 | 意味 |
| --- | --- |
| 金色の光が空から塔へ降りる | 更新が届いて、待っている |
| 水色の輪が塔を昇る | 入れている。根元の輪は、入った割合だけ広がる |
| 根元の輪が縮んでいく | 試している。縮みきると、その版に決まる |
| 赤い輪がまたたく | 前回止まった、止まっている、または入れられない |

塔の上の札には、何の話かが言葉で出る。札を押すか `U` を押すと、更新の画面に移る。街の中で更新が入ることはなく、「入れる」は権限や注意が並ぶ更新の画面で押す。塔を選ぶと、そこにある物が画面の下に並び、アプリは押すと開く。`H` で操作欄を隠しているあいだは、光だけが残る。

`H` で操作欄を隠して全面を飛ぶ。`Esc` で操作欄を戻す。`,` と `.` で飛行の時刻を 1/60 秒ずつ戻す・進める。Shift を押しながらなら 1 秒ずつ移る。`Home` で先頭に戻り、`T` で再生を再開する。

通常の GPU ではデスクトップの操作が途切れた時間に、街のシェーダーとモデルの準備を分けて進める。初めて入る時に必要な準備が残っていれば、直前の画面を保ったまま描画先と奥行きバッファを用意して転送を終える。2 回目以降は同じ表示サイズならモデルと描画先を再利用する。4K の場合、街の部分だけを 7680×4320 の描画先に描き、各画素の 4 点を合成する。街区名、端末、操作ボタンは元の画素位置に重ねる。

電脳中枢と記憶の回廊の外側には、環状の街、地平線まで続く地上の街、空を渡る街の輪が広がる。約 6 万 5 千棟あるが、モデルも転送も増えない。GPU がビルの番号だけから、位置、高さ、窓の明かり、道を走る光を決める（`spatial/expanse.vert.tgsi`）。遠くの窓は平均の明るさに溶けるので、動いてもちらつきにくい。外側の街は背景で、選択や操作の対象にはならない。CPU 描画と GPU の照合用フレームには出ない。

CPU 描画と照合用には同じ素材から生成した簡略モデルも持つ。CPU 描画では 32 行の帯ごとに 4 点を計算する。メモリ確保に失敗した時は 1 点の描画に戻る。GPU の照合用フレームや、奥行き付きの描画を提供しないデバイスの画質・速度は別に確認する。

`shell fps` は景色ごとに直近の自動飛行の平均 fps と直近最大 512 区間の p95 を表示する。同じカメラ時刻の繰り返しを数えない。`accepted` はゲストが提示を受理した時刻、`gpu_flush` は描画世代と送信番号が一致した GPU フラッシュの完了を確認した時刻を使う。いずれも物理ディスプレイの走査回数ではない。初回の転送とその後の定常時の費用も別に出す。

### 動きを録画して確かめる

画面の動きは、`python3 -I -S scripts/kagiroi_dawn_record.py record --script <台本.json> --out out/review/<新しい名前>` で録画する。上の `run --desktop` を broker 経由で起動し（`--renderer`、`--headless`、`--workbench` は同じ意味。GPU は窓が要る）、台本の入力を QMP で送り、台本が待つ間は画面を連続して取り込む（既定で毎秒 30 回まで）。台本は Dawn の開発用入力台本と同じ形式で、`wait` と `capture` が録画時間になる。ポインタは相対移動なので、最初の `move` の前に左上へ寄せる。入力は、ゲストが受け取らなかったと観測できたときだけ送り直す。

ディスクのある起動（録画の既定も同じ）は、端末ではなくホームから始まり、新しいディスクでは最初の案内が出る。ここで打った文字は検索に入り、端末には届かない。端末の行は、`Ctrl+P` を押してから `>` に続けて打って Enter を押すと、端末が開いて実行される。左のレールやパネルの位置を使う台本（`spatial.json`、`spatial-windows.json`、`spatial-tty.json`、`tour.json`）には `--desktop-disk none` を付け、「端末とパネル」の画面で動かす。シリアル線から届く文字は、どちらの画面でも端末に入る。

台本の座標は表示倍率に関係なくデバイス画素で指定する。コマ送りの撮影ではキーの直後に `{"op":"frame","ms":105}` のような操作を置く。指定時間だけ待って 1 枚取得し、`index.json` に `script_frame` の連番を記録する。間隔は `--fps` の上限を守り、`--input-only` と併用しない。順に並べた映像の再生レートとゲストの処理速度を区別する。GPU のシェーダーを読み込めなかった場合は、正常終了したように見えても録画の検査を失敗にする。

終わると `report.json` に、取り込みの間隔（中央値・p95・最大）、変化のなかった取り込みの数、`blinks`（画面の一部が変わり、取り込み 3 回以内に元へ戻った箇所。時刻・コマ番号・範囲）を書き、ffmpeg があれば実時間どおりの `video.mp4` を作る。動画ができると元の取り込み（1 枚あたり 4K で約 24.9 MB、1280×720 で約 2.8 MB）は消す（`--keep-frames` で残す。残した記録は `analyze <dir>` で読み直せる）。窓が 1 コマだけ欠けるような描画の乱れは `blinks` に出る。カーソルの点滅のように変わったまましばらく続く変化は数えない。

街の比較には `xtask/fixtures/dawn/spatial.json` を使う。キーボードで 3 景を約 7 秒ずつ飛行し、街区へ寄って戻り、入る前の入力を実行する。最後に `shell fps` と切り替え途中の反転を試す。上の録画手順に従い、同じソースと台本で次の順に確認する。出力先は毎回新しくする。

1. 切り替えを見るときは `--renderer auto --release` を使う。録画の取り込みは描画の速度に影響する。
2. ゲストの速度を測るときは、同じ設定に `--input-only --res 3840x2160` を加えて取り込みを止める。`--input-only` だけでは従来の検査用イメージの大きさになる。

4K のまま窓や端末との切り替えを確かめるときは、録画の `--script` に次の台本を指定する。左のレールの立方体を押すため、既定の配置で使う。

- `xtask/fixtures/dawn/spatial-windows.json` は浮動窓を開き、街に出て戻る。最大化した窓でも繰り返す。窓と端末は一緒に移り、ポインターは手前に残る。最後に 215 ミリ秒で引き返す。取り込みが遅いとこの操作も `blinks` に載るため、前後の画面と台本を見比べる。
- `xtask/fixtures/dawn/spatial-tty.json` はゲストの Python で端末の受信バイトを表示する。端末での F4、`hello` と改行、復帰後の `back` と改行、Ctrl+D が届き、街での WASD、Enter、Esc は背面の端末へ入らない。端末側の F4 はプログラムが受け取る。

同梱の `xtask/fixtures/dawn/tour.json` は 1280×720 の座標を使うため、録画には `--res 1280x720` を付ける。この台本は一通りの操作（ウィンドウ一覧、窓を 2 枚開く、重なりの前後、右と下への分割、境の移動、入れ替え、並べ替え、閉じる、`shell fps`）を約 80 秒で行う。

これは開発診断である。録画、動画、`blinks` が 0 件であることは、live / release の合格根拠にならない。取り込みの上限は既定で毎秒 30 回（`--fps` で 1〜60）。描画速度を測るときは、入力だけを送る固定診断に `--input-only --res 3840x2160` と明示し、`shell fps` を使う。固定診断とサイズの記録がない旧録画の既定は 1280×720。

macOS/aarch64 の既存MMIO入力経路、virtio-blk、network を同時に見る場合は次を優先する。

```bash
KAGIROI_QEMU_INPUT_DISPLAY=video0 \
KAGIROI_QEMU_ACCEL=hvf \
KAGIROI_VIRTIO_POINTER=mouse \
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- --arch aarch64 run \
  --virtio-input \
  --with-net \
  --virtio-blk virtio_test.img
```

## Screendump
画面更新の有無を見る場合は screendump sequence を保存する。

```bash
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- --arch aarch64 run \
  --screendump-seq out/screenshots/scanout.png \
  --screendump-interval 2 \
  --screendump-count 6
```

## Fallbacks
- `mouse` で入力が確認できない場合だけ `KAGIROI_VIRTIO_POINTER=tablet` を試す。
- `display=video0` 指定は、qdev id の確認が必要な場合に限定する。
- fallback を使った場合は暫定条件として報告し、root cause closure とは分ける。

## Expected Evidence
- 実行コマンド
- `serial.log` または `serial.fifo-*.log`
- screendump path
- 入力イベントまたは表示更新の観測結果

## Failure Handling
- timeout は pass にしない。
- serial log に `PANIC|ERROR|PAGE FAULT|failed` がないか確認する。
- ring / DMA 異常の兆候として `[BOOTCHK][ERROR]`, `ring corrupt`, `dma` / `DMA` + `mismatch|inconsist` を確認する。
- Wayland/B7 では `docs/ops/runbooks/workflow-gates.md` の strict audit posture に従う。

## Dawn の開発用入力台本と連続撮影

同じレーンで broker を導入し、[Fixed Shell Keyboard Capture](workflow-gates.md#fixed-shell-keyboard-capture) の build-all と同じ環境でゲストをビルドする。WASM パネルを使う場合は、**ビルドと撮影の両方**に `DISPLAYOS_FEATURES=shell-wasm-panels` を設定する。Dawn の撮影ではこの単独 feature と既定構成を選べる。`DISPLAYOS_FEATURES=dawn-virgl` を両方に指定すると、3D 機能のないデバイスで CPU の描画に切り替わることを確かめられる。実際に使った経路と理由は、ACK 済みの `renderer` に残る。

```sh
out/broker/bin/kagiroi-broker --scope dawn-script --execution-class authority-free-local-diagnostic --timeout-secs 480 -- out/cargo/debug/xtask --arch aarch64 run --no-build --headless --timeout 180 --initial-export-capture-dir "$PWD/out/review/dawn-take-01" --initial-export-dawn-visual --dawn-script /tmp/dawn-script.json
```

別の大きさで撮るときは、ゲストをその大きさでビルドし（build-all の環境に `KAGIROI_FB_MIN_W` と `KAGIROI_FB_MIN_H` を足す）、撮影のコマンドに `--res 1920x1080` のように同じ大きさを渡す。撮影側の環境には `KAGIROI_FB_MIN_W/H` を置かない（capture は拒否する）。表示デバイスの `xres` / `yres`、台本の位置の検査、初回描画の照合、PPM の読み取り上限がこの大きさになる。イメージの大きさと `--res` が違うと `DAWN_READY_DISPLAY_SIZE_MISMATCH` で止まる。上限は `desktop` と同じ（フレームバッファ 12 MiB）。ほかの capture は `--res` を受けない。

共有 Mac では、上のコマンドの `out/broker/bin/kagiroi-broker` を `python3 -I -S scripts/kagiroi_guest_slot.py --` に置き換える。共有 admission の guest.lock は既存の guest_lock.py と共通で、`--status` で使用中の枠を照会できる。証跡ディレクトリは毎回新しくする。台本を省くと初回描画の後に1枚撮る。

```json
{"version":1,"steps":[
  {"op":"capture","count":1,"interval_ms":0},
  {"op":"text","text":"shell show"},
  {"op":"key","chord":["ret"]},
  {"op":"wait","ms":300},
  {"op":"move","x":960,"y":68},
  {"op":"button","button":"left","down":true},
  {"op":"move","x":960,"y":270},
  {"op":"button","button":"left","down":false},
  {"op":"capture","count":4,"interval_ms":250}
]}
```

- 原点は画面の左上で、位置は起動した大きさ（既定は 1280×720、`--res` で指定した場合はその大きさ）の画素。画面の外の位置は `DAWN_SCRIPT_POSITION` と位置・大きさを出して断る。同梱の台本の座標は 1280×720 と既定の見た目のもので、別の大きさでは配置が変わるので狙う位置を書き直す。最初の移動で相対マウスを原点に寄せ、その後は指定位置までの差分を送る。パネルは見出しを押して別のパネルへドロップすると並び替わる。
- `text` は US 配列の ASCII、`chord` は同時に押す QEMU qcode を押下順に指定する。逆順に解放する。`wait.ms` は直前の操作からの待ち時間、`capture.interval_ms` は直前の撮影処理が完了してから次の撮影までの待ち時間。台本全体で撮影は1〜32枚、明示的な待機は最大90秒。ゲスト起動から180秒の期限も適用する。
- 同梱の `xtask/fixtures/dawn/panel-drag.json` は Start の見出しを Keys へドラッグする。操作前後の撮影と `shell show` の `panels` 行で順序を確認する。
- 同梱の `xtask/fixtures/dawn/pointer-tools.json` は上のバーのボタンと編集を順に操作する（光を1つ進める、編集を始める、Keys を隠す、下のバーから戻す、編集を終える）。各操作の後の撮影と、最後の `shell show` の `light` 行・`panels` 行で確認する。
- 同梱の `xtask/fixtures/dawn/theme-switch.json` は端末に文字がある状態で見た目を切り替える（`shell theme paper`、角の丸みと光の色の上書き、`contrast`、既定へ戻す）。各撮影で、shell と端末の文字・背景がともに切り替わっていることを確認する。
- 同梱の `xtask/fixtures/dawn/tools-custom.json` は上のバーに `theme` と `motion` のボタンを足し（計5個）、テーマのボタンと動きのボタンを順に押す。撮影でボタンの数と見た目の切り替わり、最後の `shell show` の `tools` 行・`theme` 行・`motion = off` を確認する。
- 同梱の `xtask/fixtures/dawn/font-switch.json` は shell の書体を `inter`、`mono` と切り替え、最後に文字を 115% にする。各撮影で側列とバーの文字が切り替わっていること、端末の文字は変わらないことを確認する。
- 同梱の `xtask/fixtures/dawn/palette.json` は `Ctrl+P` でコマンドパレットを開き、絞り込んで実行する（テーマを paper に、Windows を隠す）。Esc で閉じた後に端末の文字が元どおり残っていること、マウスで行を押して実行できること、最後の `shell show` の内容を確認する。
- 同梱の `xtask/fixtures/dawn/views.json` はレールで表示を切り替える（システム、ウィンドウ一覧）。その状態で文字を打つと端末の表示に戻り、打ったコマンドが見える状態で実行されることを確認する。最後に `shell rail off` でレールを外す。
- 同梱の `xtask/fixtures/dawn/pipe-key.json` は `|` を含む `shell custom` の定義を打つ。US 配列の `\` `|` キーが文字として届くことを、自作パネル「Memo」が側列に出ることと、端末に出る構成の `custom.memo = Memo | Caps: caps | Procs: processes` の行で確認する。
- 同梱の `xtask/fixtures/dawn/live-after-typing.json` は、コマンドを打った直後から 700 ms おきに撮る。下のバーの稼働時間と側列の値が、打ち終えてから1〜2秒のうちに進むことを確認する（以前は最後の入力から5秒止まっていた）。
- 同梱の `xtask/fixtures/dawn/launch.json` は起動項目を1つ定義し（`shell app pace Frame pace | shell fps`）、パレットから選んで実行する。入力途中の行が置き換わること、`>` に続けたコマンド行が実行されること、storage device の無い起動で `shell save` が「この起動の間だけ」と表示することを撮る。
- 同梱の `xtask/fixtures/dawn/tile.json` は `win open` で空のウィンドウを開き、パレットでタイルにし、側列を動かして追従を、タブで端末との切り替えを撮る。
- `xtask/fixtures/dawn/measure-motion.json` は起動・起動再生・窓の出入り・値の動きを計測する（既定の側列には毎秒動く値がないので、先に Frame パネルを出す）。台本の `"measure_motion": true` を指定すると、ホストは初回 present の ACK 後に入力を開始し、同じ DisplayOS の KLog2 から5種類の完走記録を ACK するまで収集する。結果は `initial-export-capture.json` の `capture.milestones.animation_timings` に入る。各行はアニメーション中の描画回数、同期間にデバイスが完了した 2D / VirGL の flush 数、粒の塗り命令数、各処理のゲスト経過時間（µs）を持つ。同期間のカーソル等の flush も含む。CPU の占有時間やホスト画面の垂直同期回数はこの計測の対象外。
- 同梱の `xtask/fixtures/dawn/motion.json` は動きを順に撮る。起動後の画面を間を置いて2枚（印の光と点の場が動いていること）、通知を出した直後から連続で3枚（点の列として届く途中）、`win open` の直後から連続で4枚（粒が集まってウィンドウになる途中と、ウィンドウ本体が出た後）、Counters のカードを押した直後から3枚（波が点を通る）、`win close 40` の直後から4枚（粒になって去る）、最後に `shell fps`、Startup パネル（時間割）、`shell mark rise` の後を撮る。撮影は1枚あたり約 0.4 秒かかるので、0.6 秒前後の動きは1〜2枚しか写らない。起動画面からデスクトップへの移行は `boot-replay.json` で撮る。
- 同梱の `xtask/fixtures/dawn/boot-replay.json` は、起動の結果を `shell fps` で撮り（`boot:` の行に、時間割を出していた時間と、デスクトップへの移行のフレーム数・時間、または省略した理由が出る）、`shell boot` で起動をもう一度見せて連続で16枚撮り、最後に `shell fps` の `boot shown again:` の行を撮る。本物の起動の移行は最初の撮影より前に始まるので、台本の先頭で待たずに連続で撮る（`{"op":"capture","count":12,"interval_ms":0}` だけの台本）と、その後半が写る。
- 同梱の `xtask/fixtures/dawn/tabs.json` は、タブの列をポインタで操作する。プラスで空のウィンドウを 2 枚開き、端末と窓のタブを選び（光が移る途中を連続で撮る）、タブをつかんで別のタブの上で離して並べ替え、下の帯で離して閉じ、閉じる印で閉じる。狙う座標は 1280×720 と既定の見た目のもので、`shell_motion_dump` が書き出す `tabs_places.txt` と合わせてある。
- 同梱の `xtask/fixtures/dawn/panes.json` は、作業領域の区画を撮る。プラスで開いた 2 枚のうち 1 枚目のタブを作業領域の右端へ運んで分け、2 枚目をその区画の下端へ運んで 3 区画にし、端末にコマンドを打ち、区画の間の境を左へ運び、2 枚目を 1 枚目の区画へ運んで入れ替え、1 枚目を下の帯で閉じ、残りを端末の区画へ運んで入れ替え、閉じる印で閉じて一枚に戻す。
- 同梱の `xtask/fixtures/dawn/notify.json` は通知を2件出し、出た直後、9秒後（薄い表示と経過時間）、`notify list` の後、`notify clear` の後を撮る。
- 同梱の `xtask/fixtures/dawn/fps.json` は、Frame パネルを出し、操作をせずに7秒待ってから1秒おきに撮り（何もしていないときの Frame パネルの fps）、側列を左へ動かした後（作業領域ごと動く）と、パネルを並べ替えた後（側列の帯だけが動く）のそれぞれで `shell fps` を実行して撮る。端末に出る値が実測（直近1秒の提示フレーム数、最後の値の動きと配置の動きのフレーム数・時間・fps）である。
- 端末上のホイールは出力履歴をスクロールする。台本では `{"op":"wheel","ticks":2}` で上へ2ノッチ進む。負数は下方向。キー入力で最新の行に戻り、端末のクリアで履歴も消える。画素履歴は128行・4 MiBを上限とする。
- 出力は `dawn-scanout/frame-NNN/dawn-scanout.png` と元の PPM。`initial-export-capture.json` で台本 SHA-256、画像ごとの時刻・SHA-256、KLog2 の初回描画、cleanup を照合する。描画時間は `capture.milestones.frame_timings[].frame_us`、DisplayOS の起動から最初の present 呼び出しが戻るまでは `first_present_since_display_entry_us`（µs）。ホスト側の撮影時刻は別の時計である。
- 証跡は開発診断。入力に対する特定のゲスト操作を受入に使う場合は、その操作を示す同一 run のゲスト側 witness が必要。

### ファイルと shell の設定

`python3 -I -S scripts/kagiroi_dawn_import.py panel.wasm > /tmp/panel-input.json` でファイル転送用の台本を作り、上の `--dawn-script` に渡す。1台本で最大3072 byte。ゲストの `fs import begin NAME BYTES SHA256`、`chunk OFFSET HEX`、`finish` はオフセット・全長・SHA-256・保存後の読み戻しを検査する。同内容のチャンクを再送でき、途中の転送は `fs import cancel` で破棄できる。WASM は生のバイナリで渡せる。

Dawn は編集中の構成を `shell.conf` に保持する。永続化する aarch64 の通常起動には `--pci-iommu-input --virtio-blk <image>` で同じディスクを明示する。保存は StorageOS の名前付きファイル要求に結び付け、FLUSH 済みの応答を受けたとき画面に通知する。次の起動では同じ名前を読み、検証済みの内容を適用する。読込の間に編集や保存があった場合は現在の構成を優先する。ディスクが使えない起動では保存はその起動の間だけ有効である。

### レーンの準備

- 編集前に `python3 -I -S scripts/kagiroi_lane_status.py --root <独立レーンの親> --path <対象ファイルまたはディレクトリ>` で担当者、ブランチ、未コミットとレーン作成後の変更を確認できる。`--path` の省略で有効な lease の全レーンを表示する。これは読み取り時点の記録で、編集を予約する操作ではない。
- `python3 -I -S scripts/kagiroi_guest_slot.py --status` で共有ゲスト枠の空きと RAM 台帳の占有を確認できる。`state` はゲスト用ロック、`ram` は現在計上されている各レーンの予約と起動 ID を示す。上記撮影を枠内で実行する場合は broker 実行ファイルを `python3 -I -S scripts/kagiroi_guest_slot.py --` に置き換え、同じ broker 引数を渡す。

- VirGL は `python3 -I -S scripts/kagiroi_dawn_provider.py --from-checkout <認定済みcheckout>` で一度キャッシュに登録する。次のレーンからは引数を省略できる。実行ファイルと4本のライブラリを v19 source-lock で照合し、各 checkout に配置する。ホスト SDK・動的リンクの前提は [VirGL 導入手順](qemu-virgl-metal-cli.md) に従う。
- `python3 -I -S scripts/kagiroi_dev_cycle.py run` は2種類の Cargo metadata を broker で順に取得し、同じソース世代を確認して正規サイクルを実行する。feature・テスト構成の変更後は `repin` で2つの Cargo 基準ファイルを更新する。更新自体が世代を変えるので、その後のサイクルで metadata を再取得する。
- 常駐ターゲットが必要なレーンでは共有 guest lock を自動取得する `python3 -I -S scripts/kagiroi_dev_cycle.py run --ensure-target` を使う。コミット済みの変更には `--base <変更前のコミット>` を指定する。canonical cycle が必要な live 段階で自分のターゲットを確保する。起動する flight とゲストは共有 RAM 台帳で各1枠を使う。`live_target_root_unavailable:waiting_for_budget_or_older_ticket` は他レーンの解放後に再実行する。ターゲット起動の実際の結果は `target/target-session.json`、hotload の結果は `dev-loop-live-verification.json` で確認する。同じ flight 内の再利用・hotload の条件と guest receipt は [常駐ターゲット](autogenesis-xtask-cli.md#target-fast-path) と [dev-hotload](dev-hotload.md#autogenesis-dev-loop-live-verification) に従う。
