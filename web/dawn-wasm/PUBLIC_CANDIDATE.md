# 公開候補の検証（直接 Wasm の軽量配布）

公開ラボに置く配布物は、Linux のユーザーランド（rootfs）を含めない軽量配布である。この文書は、その配布物を公開前に確かめる手順と、合否の基準を定める。対象は、Kagiroi 自身のカーネルと OrchestratorOS が Dawn を起動する経路で、ブラウザ内 QEMU は使わない。

結果はどれも開発用の診断（`role=diagnostic_fallback`、`acceptance_eligible=false`、`release_proof=false`）で、受入の根拠にはしない。`system.json` の `full_boot_verified=false` は、ビルド時点の情報として保持する。下記の世代別判定が実ブラウザでの完全起動の結果を返す。本番への配置は、この検証とは別の依頼で行う。

## 手順

ブラウザを初めて使う場合は[Playwright の導入手順](../../CONTRIBUTING.md#web-版のテスト)を済ませます。対象のブラウザが複数ある場合は、リポジトリのルートで `npx playwright install chromium firefox webkit` を実行します。

Web ビルド（`build-all --browser`）のあと、軽量配布を作り、静的サーバーだけを起動する。

```sh
python3 scripts/package_dawn_web.py --without-linux-archive --out out/wasm/dawn-lite
python3 scripts/serve_dawn_web.py --directory out/wasm/dawn-lite --port 18462
```

サーバーが表示した URL に、ブラウザごとの検証を向ける。1 回の実行が 1 つの記録（`kagiroi.public_candidate_run.v1`）を出す。

```sh
node web/dawn-wasm/tests/public-candidate.mjs http://127.0.0.1:18462/ chromium out/review/candidate/chromium.json
node web/dawn-wasm/tests/public-candidate.mjs http://127.0.0.1:18462/ webkit   out/review/candidate/webkit.json
node web/dawn-wasm/tests/public-candidate.mjs http://127.0.0.1:18462/ firefox  out/review/candidate/firefox.json
```

既存のブラウザ試験も同じ URL で実行できる。配布物が軽量かどうかを `modules.json` から読み、Linux 端末に関わる期待値を切り替える。Linux を含む配布（`out/wasm/dawn`）では、これまでどおり Linux 端末の検査も行う。

```sh
node scripts/dawn_web_browser_test.mjs http://127.0.0.1:18462/ chromium
```

通常起動とメモは利用者が開く公開入口から遷移する。復旧は配布世代の復旧 URL を直接開く。
各メモ起動では書込権の解放を待つ読み取り専用の再試行も記録し、同じ配布世代の正常起動であることを照合する。
入口の即時遷移で旧文書が破棄される前に、同じブラウザ要求の HTTP 応答を保持し、受け取った本文をそのままブラウザに渡す。
構成ファイルの HTTP 転送、照合後に届いた応答、終了しない要求では合格記録を出さない。

## 配布世代の完全起動を確認する

軽量配布のディレクトリと新規の証跡ディレクトリを指定する。

```sh
python3 -I -S scripts/kagiroi_browser_full_boot.py --capture \
  --directory out/wasm/dawn-lite --evidence out/review/full-boot-01
```

同じループバックの静的サーバーに Chromium と WebKit を向ける。各ブラウザで公開候補検査と、Worker・Wasm APIを差し替えない独立した起動観測を実行する。通常・復旧は別々のブラウザコンテキストを使う。起動記録の要求と開始を6サービスそれぞれの unit で結び、Wayland の最初のウィンドウ、最初のアプリ `hello_world` の unit・標準出力・終了値を照合する。独立観測ではアプリ起動前後で同じ起動 ID と記録の連続性を要求する。非同期で動作を続けるシステム全体の返信待ち数は、最初のアプリの終了とは別に観測値として保存する。

検証器は公開入口に書かれた世代、`assets.json` と目録中の全ファイルのバイト列、配布物のソースリビジョンとソース世代を確認する。起動用の `kernel.wasm` や `display.wasm` など7本はブラウザが読む場所に1本ずつ置き、`system/` 内に同じイメージ名の写しがあれば拒否する。アプリ、スケジューラと復旧用のイメージは `system/<image>.wasm` に置く。全モジュールについて配布したファイルのサイズとSRIをビルド目録と照合する。gzip 配布が宣言されたモジュールは `.pack` のサイズ・SRIと、展開後の長さ・SHA-256を元のWasmと照合する。公開候補記録では、実際にコンパイルした Wasm のハッシュ、ページ内での生成、Worker への引き渡し、受信ファイルを突き合わせる。両エンジンの4件の記録がそろい、それぞれが同じ配布物を起動した場合に `full_boot_verified=true` を返す。欠落・異なる世代・途中失敗は `false` と終了コード 1 を返す。判定はローカル開発診断である。

保存した証跡を再検証するときは `--capture` を外す。`--expected-source-generation sha256:…` で期待するソース世代を指定できる。実際の記録と配布物のコピーに欠落・改変を加える負例試験には次を使う。

```sh
python3 -I -S web/dawn-wasm/tests/full-boot-negative.py \
  --directory out/wasm/dawn-lite --evidence out/review/full-boot-01
python3 -I -S scripts/serve_dawn_web.py --port 18462 \
  --directory out/wasm/dawn-lite --full-boot-evidence out/review/full-boot-01
```

証跡を指定したプレビューは起動時に判定を再計算し、合格した入口と配布世代のバイト列を私有ディレクトリから配信する。元の配布物と目録を保ったまま、判定には両エンジンの入力記録の SHA-256 が残る。

## 確かめること

| 項目 | 方法 | 合格の基準 |
| --- | --- | --- |
| 配布物の同一性 | 入口のページが指す配布世代が、`assets.json` の SHA-256 と一致する。`system.json` と `modules.json` は、取得した実バイトを目録と照合してから読む | 一致。照合を通った `system.json` からだけ、ソースのリビジョンと source generation を記録する。一致しなければ、記録を作らずに失敗する |
| 通常起動 | そのオリジンを見たことのない新しいプロファイルで開く | Dawn が入力を受け付ける。起動の記録（`kagiroi.boot_record.v1`）が `operable: true`、6 サービスが開始 |
| 復旧起動 | 別の新しいプロファイルで `?boot=recovery` を開く | 同上。復旧用の OrchestratorOS が使われ、通常用はコンパイルされない |
| 標準アプリ | Dawn の「Kagiroi アプリ」から `hello_world` と `proc_ipc_demo` を実行 | 応答（出力、IPC の応答）と終了コード 0。起動の記録に最初のアプリとその終了が入る |
| 取得した資産 | そのオリジンから受け取ったすべての応答を、本体の SHA-256 で照合。通常起動・復旧起動に加えて、メモの 4 回の起動にも同じ照合を行う | すべての応答が、入口のページ（配布世代を読んだときと同じバイト）か、この配布世代のファイルで、`assets.json` に載っていてバイトが一致する |
| 配布世代の外からの取得 | 上の照合に当てはまらない応答（別の配布世代、共有のディレクトリ、目録に無いファイル、200 以外、本体を読めなかった応答）と、拒否していないのに失敗した要求を数える | 0 件。1 件でもあれば、理由（`outside_generation`、`not_in_inventory`、`bytes_differ`、`status`、`body_unread`）を付けて失敗する。黙って除外しない |
| インスタンス化した Wasm | ページがコンパイル・インスタンス化したモジュールと、Worker に渡したモジュールを記録 | すべて `assets.json` の Wasm のどれかと一致 |
| 生成した Worker | ページが作った Worker のスクリプトを記録 | `storage.mjs`、`display.mjs`、ネットワークのサービス（`linux/worker.mjs` を 1 つ）、アプリごとの `native-worker.mjs` だけ |
| 互換用ファイルに依存しない | システムエミュレータ（`linux.wasm`）、AArch64 命令変換器（`cpu.wasm`、`kwemu-jit.mjs`）、Linux rootfs（`rootfs.cpio`）、ほかのオリジンへの要求をすべて拒否して実行 | 拒否した要求が 0 件のまま、上の項目がすべて通る |
| 日本語のメモ | 変換・確定で入力し、保存し、StorageOS の確定（「第 N 版を保存」）を待ってタブを閉じる。同じオリジンを新しい起動で開く | 同じ文字列が、保存した版として読み戻せる |
| 保存が届かなかった入力 | 読み戻した起動で書き足し、復旧用の下書きが残るのを待つ。保存は止めて、タブを閉じる。次の起動で開く | 書き足した文字列が、未保存の下書きとして戻る |
| 遅れて届いた保存 | 前の起動で作られ、届かなかった保存を、新しい起動が新しい内容を保存したあとに届ける | 拒否される（「保存世代が変わりました」）。次の起動で読めるのは新しい内容 |

### 目録に載っていることと、起動が依存することの区別

軽量配布には、本体と同じソースからビルドした `linux.wasm` が残る。公開候補の検査では、目録（`assets.json`）に kwemu の CPU・JIT・ビルド記録・専用ライセンスと、`rootfs.cpio`・起動用の圧縮データ・索引が含まれないことを確かめる。記録の `compat` には、目録への掲載、取得、要求を別々に記録する。互換用ファイルの取得と要求はすべて 0 件を求める。

ネットワークのサービスは、Linux 端末と同じスクリプト（`linux/worker.mjs`）を使う Worker として起動する。軽量配布でも 1 つ起動し、NetworkOS だけを動かす。Linux のユーザーランドは読み込まない。ページは Linux 端末の小さな補助スクリプト（`linux/terminal.mjs` など）も読み込むが、これはエミュレータでも命令変換器でもなく、目録どおりのバイトであることを同じく照合する。

### 応答の本体を読むための扱い

ブラウザが受け取ったバイトは、その要求を出した Worker が生きている間しか読めない。ページは、アプリが終了するとすぐにその Worker を終了させるので、Worker が読み込んだスクリプト（`native-network.mjs`、`wayland.mjs`）の本体を読む前に Worker が無くなることがある。読めなかった応答は照合できないので、失敗（`body_unread`）にする。これを避けるため、検証はアプリの Worker（`native-worker.mjs`）の実際の終了を、応答を読み終えるまで遅らせる。ページから見た終了は即時のまま（終了後のメッセージは届かない）。サービスの Worker の終了は遅らせない。

同時に 8 本を動かして負荷をかけた比較（Chromium）では、遅らせない場合は 16 回中 7 回が `body_unread`（`Target page, context or browser has been closed`）で失敗し、遅らせる場合は 16 回中 0 回だった。

照合そのもの（どのバイトを配布物のファイルとして読んでよいか、応答をどう分類するか）は `web/dawn-wasm/tests/public-candidate-checks.mjs` にあり、ブラウザなしで試せる。

```sh
node --test web/dawn-wasm/tests/public-candidate-checks.test.mjs
```

### 日本語の入力の扱い

Chromium では、ブラウザの入力メソッドのプロトコル（変換中の文字列の更新と確定）で入力する。WebKit と Firefox には同じ駆動手段が無いため、変換が起こすイベントと編集（`compositionstart` / `compositionupdate` / `compositionend` と、変換中の文字列の置き換え）を同じ順で起こす。どちらで入力したかは記録の `memo.entered_by` に残る。OS の IME そのものは、どのブラウザでも自動では通していない。実機の項目で確かめる。

### 遅れて届いた保存の扱い

タブを閉じると、そのタブの StorageOS の Worker は終了し、書き込みの権利も離す。閉じたタブから保存があとで届くことは無い。確かめているのは、前の起動で作られた保存（その時点の保存世代を指している）が、新しい起動が先へ進んだあとに保存の入口へ届いた場合で、StorageOS は保存世代が違うものを書き込まない。試験では、表示と保存の Worker の間のチャンネルに席を置き、前の起動の保存を 1 つ止めて、新しい起動で届け直す。

## ブラウザごとの判定

ブラウザごとに、版、配布世代、初回転送量、起動から最初の操作の完了までの時間、結果を記録する。デスクトップの WebKit と実機の iPhone Safari は別々に判定する。

| ブラウザ | 判定の方法 |
| --- | --- |
| Chromium | 上の手順（自動） |
| デスクトップ WebKit | 上の手順（自動）。iPhone の代わりにはしない |
| Firefox | 上の手順（自動）。Playwright の Firefox が起動しないホストでは、記録は `result: "not_run"` になり、理由・実行方法・期待する結果が入る。合格には数えない。macOS では、`CFFIXED_USER_HOME=$(mktemp -d)` をコマンドの前に付けると起動することがある |
| 実機 iPhone Safari | 下の受入項目（手動） |

初回転送量は、Dawn が入力を受け付けるまでに受け取った応答の合計（応答ヘッダーと符号化後の本体。ブラウザが大きさを報告しない場合は本体のバイト数）。時間は、ページを開き始めてから、Dawn が入力を受け付けるまで（`operable_ms`）と、最初のアプリが終了するまで（`first_operation_ms`）。ローカルの静的サーバーでの値で、回線の速さは含まない。

## 実機 iPhone Safari の受入項目

自動の検証では実機を扱えない。実機で確かめるときは、次を 1 つずつ行い、結果を配布世代とともに残す。

対象：検証した配布世代（記録の `bundle.generation`）を置いた URL。実機から届く場所（公開ラボ、または同じ LAN の静的サーバー）に、その世代の `out/wasm/dawn-lite` をそのまま置く。

| # | 操作 | 期待する結果 |
| --- | --- | --- |
| 1 | Safari のプライベートブラウズで URL を開く | Dawn の起動画面のあと、デスクトップが出る。下のバーとツールが重ならない |
| 2 | ツール → 「Kagiroi アプリ」→「アプリの実行記録」を開く | 「起動の記録」の `operable` が `true`、`failed_stage` が `null`、`page.generation` が対象の配布世代 |
| 3 | `hello_world` を実行 | 出力「Hello from Kagiroi User Space!」、状態「終了コード 0」 |
| 4 | `proc_ipc_demo` を実行 | 「IPC 応答 · pong」、状態「終了コード 0」 |
| 5 | ツール → 「メモ」で、日本語キーボードで文を変換・確定して入力し、「保存」 | 状態が「第 N 版を保存」になる |
| 6 | タブを閉じ、同じ URL を新しいタブで開いて「メモ」を見る | 5 で保存した文がそのまま出る |
| 7 | URL の末尾を `?boot=recovery#dawn` にして開く | デスクトップが出る。「起動の記録」の `page.mode` が `recovery`。3 と 6 が同じ結果になる |
| 8 | Linux 端末のタブ | 出ない（軽量配布） |

記録に残すもの：iOS と Safari の版、機種、配布世代、1 から 8 の結果、1 で入力を受け付けるまでのおおよその時間。

## 記録の行き先

ブラウザごとの記録（`kagiroi.public_candidate_run.v1`）は、ソースのリビジョン、source generation、配布世代、取得した実バイトのハッシュ、起動の記録、アプリの実行結果を 1 つにまとめる。配布物の同一性と操作の受入を共通の契約に結ぶ作業の入力になる。
