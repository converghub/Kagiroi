# Kagiroi の現状

製品版 0.0.4 の開発状況を、2026年12月26日時点でまとめています。公開前の統合版 `2c8c5f18b` で実行した検査と、それ以前の開発版での確認を分けて記載しています。コミット番号は公開前の開発履歴のものです。[English summary](README.en.md#what-works)

Kagiroi は実験段階の OS です。正式なリリース検証は通していません。0.0.x の間は、カーネル ABI、ディスク形式、API を予告なく変えることがあります。大事なデータを置いたり、信頼できないプログラムを動かしたりしないでください。

## 動く

### OS の中で確かめたもの

2026年12月25日に、Apple Silicon の Mac の QEMU で Arm64 版を起動して確かめました。次の表の対象は公開前のコミット `7ad3c73c7` です。

| 項目 | 確かめたこと | 確かめ方 |
| --- | --- | --- |
| 画面表示 | DisplayOS が起動し、最初の画面を出す | `python3 dev.py desktop`、検査名 `hotload-displayos-dawn` |
| 試験用プログラムの入れ替え | OS を起動したまま、1行を表示して終わる `hello_world` を、元の版、新しい版、元の版の順に替えて実行する | [手順](docs/ops/runbooks/dev-hotload.md#autogenesis-dev-loop-live-verification)、検査名 `hotload-hello-world` |
| 仮想マシンの保存と復元 | カーネルを読み込んだ状態を、起動の直前に QEMU で保存する。OS を動かした後でその状態に戻し、もう一度起動する。OS が動いている途中の状態を保存して戻すことは確かめていない | [QEMU を操作するコード](xtask/src/qemu/qmp.rs)、検査名 `qmp-backend-tests` |
| ファイルの保存 | StorageOS に保存し、再起動した後に読み戻す | [StorageOS](libraryOS/storageos/)、検査名 `storage-write-check` |

付属のアプリと Linux アプリは、同じ日に、同じ Mac の QEMU で動かして確かめました。Arm64 版を CPU の描画で起動し、キーとマウスの操作を QEMU に送って、画面の画像を見ています。[付属のアプリ](apps/shelf/)は公開前のコミット `61500fc81`（3840×2160、2倍の表示）で、棚から入れる、開く、使う、閉じる、開き直す、外す、の順に1つずつ操作しました。

| アプリ | 使った機能 | 閉じて開き直したとき |
| --- | --- | --- |
| カレンダー | 時刻を付けた予定を2件足す | 予定が残る |
| ファイル | 文書を作って保存し、ゴミ箱に入れて元に戻す。「おえかき」の絵を開く | 文書が残る |
| メモ | 2行書く。書くたびに保存される | 文が残る |
| おえかき | 色と太さを変えて3本の線を引き、絵を PNG で残す | 描いた線が残る |
| 電卓 | 式を打つ。ボタンで計算する | 計算の記録が残る |
| 2048 | 矢印キーで動かす | 盤と点数が残る |
| タイマー | 1分の時間を計り、途中で止めて続ける | 閉じている間も進み、時間になると「おわり」と出る |

7つとも外した後で OS を再起動し、保存したファイルが残っていることを確かめました。もう一度入れると、どのアプリも前の内容で開きます。

Linux アプリでは、GTK の部品の見本である Widget Factory を公開前のコミット `e8cff56e4`（2880×1620、1.5倍の表示）で開きました。3つのページを切り替えられ、色、書体、ファイルを選ぶ窓も出ます。

Linux アプリの文字欄には、日本語も入力できます。Alt+I で日本語入力を入れて読みを打ち、スペースで変換します。公開前のコミット `b3757ab6b`（1920×1080、1.5倍の表示）で、次のことを確かめました。

| 場面 | 確かめたこと |
| --- | --- |
| メモとカレンダーに文を入れる | 変換中の文字は欄の中に下線つきで、候補はカーソルの近くに出る。確定した文は、保存されたファイルの中身と一致する |
| 変換の途中で別の窓へ移る | 文字は元の欄に確定し、移った先には入らない |
| 変換の途中で、アプリが強制終了する。または、アプリが欄を隠すか、別の欄へ焦点を移す | 変換中の文字は捨てられ、別の欄や端末には入らない |
| パスワードの欄 | 変換は働かず、打ったキーがそのまま入る |

GTK 以外のアプリの文字欄では確かめていません。`text-input` という Wayland の仕組みを使わないアプリには、これまでどおり、打ったローマ字がそのまま届きます（GTK のデモで `text-input` を使わない設定にして確かめました）。

ファイルの変更の通知（inotify）は、2026年12月26日に、同じ Mac の QEMU で確かめました。対象は公開前の統合に先立って試した開発版（`d18aa49c5`）です。2つの Python のプログラムの間で、作成、書き込み、一時ファイルから rename する保存、属性の変更、削除が、`/tmp` と `/home` の両方で届きます。起動用の書庫にあるファイルも見張れます。GTK のデモのファイル一覧は、別のプログラムがファイルを足す、名前を変える、消すたびに、操作しなくても表示が変わりました。[届かない変更](#使えない)もあります。

次の3つも同じ日に、診断用の通信を足した Arm64 版と Python で確かめました。`epoll` のエッジは、読み残しがある間に新しいデータが届いたときにも出ます。対象は、パイプ、UNIX ソケット、`127.0.0.1` の TCP と UDP です。`truncate` は、名前を渡してファイルの長さを変えられます。`mkfifo` で作った FIFO は、2つのプログラムが名前で開いて通信できます。`/tmp`、`/home`、`/usr/lib` などで試しました。[制限](#使えない)もあります。

同じ日に、Linux アプリの一時ファイルを置く領域の上限を 8,192 個から 65,536 個に上げました。当時の版では 65,500 個のファイルを作り、作成・一覧・削除にかかる時間を確かめました。現在は、`/tmp` と起動用の書庫に重ねて作るファイルやディレクトリが、合わせて最大 65,536 個、44 MiB です。同時に開けるファイル記述は 1,024 個です。ディスクの `/home` はこの 44 MiB に含みません。

44 MiB にはファイルの中身に加え、名前、管理用の表、書き込み用に先に確保した部分も含みます。ファイルを消しても、開いたままなら最後に閉じるまでその分を使います。管理用の表は小さくなりません。空きが足りないときは `ENOSPC` を返します。Arm64 版を起動して `/tmp` に 1 MiB ずつ書く試験では、38 個が入りました。消して閉じた後に同じ数を作れることも確かめました。実際に入る数は他のファイルの量や書き込み方によって変わります。

`/` を開いた番号から `proc/self/status` などを相対名で開けます。`/` の一覧には、後から作った名前と起動用の書庫にある名前の両方が出ます。`dup` で番号を複製したときや、`fork`、`exec`、`SCM_RIGHTS` で別のプログラムに番号を渡したときも、一覧を読んだ位置を共有します。

検査名は、[検査の対応表](docs/reference/traceability/autogenesis-impact-manifest.json)で使っている名前です。検査の内容は[実行するコード](xtask/src/cmd/autogenesis/dev_loop/live_paths.rs)で確かめられます。実行したときの記録は大きく、開発機の情報も含むため、リポジトリには入れていません。

### 12月26日の開発版での追加確認

- Arm64 の QEMU に仮想 CPU を4個割り当て、8個のワーカーで30分間に計223,556回、プログラムの起動と終了を試しました。呼び出し元に返ったエラーは0件でした。4個の CPU を常に使い切ったかは未確認です。別の短い試験では `posix_spawn` が1回 `EBUSY` を返しており、原因は特定できていません。
- 終了処理を調べた別の試験では、修正前の30秒間に1,245件、修正後の120秒間に14,615件の正常終了を記録し、どちらも OS の停止は0件でした。終了中のプログラムのメモリを別の CPU が同時に読み書きする場面は観測できず、その条件での修正の効果は未確認です。
- ファイル変更の通知を繰り返し試したとき、統合途中の版で最初の276件のうち2件が失敗し、続く2周はすべて成功しました。残った通知を読み進める処理を直した `dd48838d2` では、別々に起動した3回とも276件すべてが成功しました。先の2件との因果関係は未確認です。
- 言葉で頼む計測パネルは、代役のプログラムで試作、修正、保存と破棄を確かめました。実際の AI サービスと組み合わせた場合は未確認です。
- 更新などでワークスペースの接続が切り替わると、以前からメモリに共有していたファイルを `msync(MS_SYNC)` で同期する際に `ESTALE`（古い参照）を返す場合があります。変更が保存されたとは限りません。変更内容を別に確保してからファイルを開き直し、共有マッピングも作り直してください。[同期の手順](libraryOS/linux_libos/src/image/memory.rs)・[接続の確認](libraryOS/linux_libos/src/image/files.rs)

### 開発機で確かめたもの

2026年12月25日に Apple Silicon の Mac で試し、26日に統合版 `2c8c5f18b` で再確認しました。

- `python3 dev.py` の初回検査30件と、`setup`、`example`、`pkg`、`web`、`desktop --prepare-only` が成功しました。配布用の書庫から試す場合、初回検査のうち開発用リポジトリ専用の1件は省略されます。
- 小さなデモは Chromium の幅 1240、390、320 ピクセルで起動、入力、保存と読み戻しを確かめました。
- 軽量 Web 版では Chromium、WebKit、Firefox でそれぞれ63件、計189件のデスクトップ操作の試験に合格しました。

| 項目 | 結果 | 確かめ方 |
| --- | --- | --- |
| 製品情報、ライセンス、同梱物の検査 | 新しく複製したソースで合格 | `python3 dev.py` |
| ファイルの登録、削除、復元 | 新しく複製したソースで合格 | `python3 dev.py example` |
| パッケージ形式と道具の試験 | 新しく複製したソースで合格 | `python3 dev.py pkg` |
| Web 版 Dawn の単体テスト（Node.js） | 新しく複製したソースで合格 | `python3 dev.py web` |
| Web 版 Dawn のビルド | [Linux 端末のない軽量版と、Linux 端末つき](web/dawn-wasm/README.md#ビルドとローカル起動)の両方で成功。Binaryen 132 と Zig 0.16.0 を使った | `xtask build-all --browser` |
| Web 版 Dawn の表示と操作 | Playwright の Chromium 148、WebKit 26.4、Firefox 150 で、起動、端末の入力、アプリの実行、メモの保存と開き直した後の読み戻しを確かめた。390×844 の画面と、動きを抑える設定でも同じ操作ができた。デスクトップは、Chromium が WebGPU、WebKit と Firefox が WebGL 2 で描いた | [ブラウザで動かす試験](web/dawn-wasm/README.md#ブラウザで動かす試験) |
| Web 版 Dawn の街 | 同じ3つのブラウザで、3つの景色と5つの見出し、住人のシオとコハクへの相談を確かめた。署名した便りを同じ Mac の別のプロファイルへ渡し、別に試して採用し、撤回するまでの試験は、2026年12月26日に各ブラウザで12回ずつ続けて最後まで進んだ。ほかのビルドで混んでいるときの回と、処理の時間が縮まらなかった回も含む | [`city-descent.mjs`](web/dawn-wasm/tests/city-descent.mjs) と画面の目視 |
| Web 版 Dawn の Linux 端末 | 同じ3つのブラウザで、シェル、`ls` や `grep` などの基本のコマンド、Python、UDP の通信、GTK 4 のデモの起動とクリックの試験に合格。基本のコマンドは、2026年12月26日に代表の18個を打ち、日本語のファイル名、パイプ、リダイレクト、`*`、大きな出力の途中の Ctrl+C を確かめた。同じ日に、デスクトップの端末でも、`linux` を付けずに `ls` や `cat … \| grep …` のまま動くことと、Tab での補完を確かめた。`df` は使えない | [`browser-test.mjs`](web/dawn-wasm/linux/browser-test.mjs) |
| 小さな Web デモのビルドと操作 | 新しく複製したソースで、ページが応答する。Playwright の Chromium と WebKit で、幅 1240、390、320 の画面の描画、入力、一時停止、計画の保存を確かめた | `python3 dev.py demo` と [`browser.mjs`](web/wasm-web-demo/browser.mjs) |
| 統合前の全体検査 | 12月26日の `2c8c5f18b` で開発機の62項目と固定の仮想マシンでの境界検査86項目がすべて合格。Rust の試験は複数の構成で延べ9,597件合格、失敗0件、無視指定43件。このうち DisplayOS は1,738件合格、無視指定30件 | [検査の一覧](docs/ops/runbooks/workflow-gates.md#gate-matrix)、`merge-check --exhaustive` |
| Arm64 版の OS イメージのビルド | 成功 | [ビルドの手順](docs/ops/runbooks/build-and-run-runbook.md#fast-diagnostic-loop) |

### 統合時の起動検査

12月26日の手元での統合（`merge`）では、同じ `2c8c5f18b` で開発機の62項目と仮想マシンの86項目に再度合格しました。OS を起動する検査は **9区分のうち6区分が合格、3区分は未実施** です。

- 合格した6区分は、ブラウザのプロセス間通信、DisplayOS の入れ替え、hello_world の入れ替え、QEMU の操作、保存と再起動後の読み出し、自己ビルド用の作業場所の確認です。最後の区分（`workspace-tool-tests`）は、初代の起動イメージを作成・登録してから実行しました。この検査で確認したのは作業場所の復元までです。OS の中で OS 全体をビルドする手順は完走していません。
- [未実施の3区分](#まだ確かめていない) は、保存とカーネル ABI を合わせた検査、OrchestratorOS の入れ替え、ゲストからの記録の転送です。変更範囲をカバーする手順がなく、警告が残りました。

今回のソース公開にあたり、GitHub Actions の Linux と macOS の CI は実行していません。

### Linux で確かめたもの

12月26日に Ubuntu 24.04.5（Arm64）で統合版 `2c8c5f18b` の書庫を展開し、13個のコマンドがすべて成功しました。目録とソースの一致、Git リポジトリを作る前と後の `python3 dev.py`、作成した Git の木と配布元の一致を確かめました。初期設定に関する Python の試験36件と、Linux 向けにビルドしたパッケージツールの試験80件が合格しました。通信は使わず、依存の新規導入と Linux でのデスクトップ起動は試していません。

以下の表は12月26日の整理より前の記録です。2026年12月25日に、Mac の上の仮想マシンに新しく入れた Ubuntu 24.04（Arm64、6コア、メモリ 12 GB）で確かめました。[ソース書庫](README.md#ソース書庫から始める場合)を展開し、README.md の手順のとおりに進めています。

| 項目 | 結果 | 確かめ方 |
| --- | --- | --- |
| 開発に使う道具の準備 | 成功 | [setup_linux.sh](scripts/setup_linux.sh)（`--host-only` と、付けない場合の両方） |
| 最初のテスト、broker の準備、ファイルの復元、パッケージ形式と道具の試験 | 合格 | `python3 dev.py`、`setup`、`example`、`pkg` |
| 小さな Web デモのビルドと配信 | 成功。Mac のブラウザから開き、描画、キーとクリックの入力、入力回数のリセット、計画の保存を確かめた | `python3 dev.py demo` |
| [ci.yml](.github/workflows/ci.yml) が Linux で動かす検査 | Web 版の単体テストを除いて合格 | 書式、案内の中のコマンド、準備のスクリプト、Linux 互換の部品 |
| 文書と ABI の資料の検査 | 合格 | [xtask の `check doc-lint` と `check abi-docs`](.github/workflows/ci.yml) |
| broker の試験 | 1,162件が合格、失敗なし、30件は省略 | [broker](tools/kagiroi_broker/) |
| xtask と主な部品の試験（`test --lane core`） | 4,250件が合格。Node.js を使う1件は、Node.js を入れていないため失敗 | [試験の手順](docs/ops/runbooks/build-and-run-runbook.md#test-lanes) |
| OS のイメージのビルド | Arm64 版と x86_64 版の両方で成功 | [Linux でのビルドの手順](docs/ops/runbooks/build-and-run-runbook.md#build-on-linux) |
| 画面を出さない起動 | Arm64 版を QEMU で起動し、シェルがコマンドを受け付けるところまで進む。画面と入力の装置は、この起動では使えなかった。この起動の設定では、保存と通信の装置をつながない。CPU の動作をソフトウェアで再現する方式（TCG）で動かした | [Linux でのビルドの手順](docs/ops/runbooks/build-and-run-runbook.md#build-on-linux) |

イメージのビルドに使う起動用の書庫は、Mac で取得した Debian のパッケージを持ち込んで、Linux で作れることを確かめました。Linux でパッケージを取得するところは試していません。

## まだ確かめていない

コードはあっても、この版で動作を確かめた記録がないものと、一部の試験が通らないものです。

| 項目 | いまの状態 | 根拠 |
| --- | --- | --- |
| 動かしたままのデスクトップとカーネルの更新 | デスクトップの試用中（20秒間）は異常終了のほか、1回の処理が5秒経っても終わらないときも元の版に戻る。開発版の QEMU では変換途中の交代と、応答しない試用版からの復帰を確認した。すべての停止に対応するわけではない。統合した版の再確認とカーネル更新の確認は残っている | [更新の手順](docs/ops/runbooks/qemu-input-runbook.md#起動したまま更新する) |
| 上に書いたもの以外の Linux アプリ | 実装と試験はあるが、この版の OS の中で1つずつ動かしてはいない | [Linux の動作](libraryOS/linux_libos/) |
| Web 版 Dawn の街で、署名した便りを別の端末へ渡す | 確かめたのは、1台の Mac の中で分けたプロファイルの間だけ。リンクやファイルを別の端末へ渡して開くことは試していない | [`city-descent.mjs`](web/dawn-wasm/tests/city-descent.mjs) |
| Web 版 Dawn の、上に書いた以外の環境 | ふだん使う Chrome、Safari、Edge、Firefox、Linux と Windows のブラウザ、スマートフォンの実機では試していない。C++、Windows と x86-64 のプログラム、外部への通信も、この版ではブラウザで試していない | [Web 版の試験](web/dawn-wasm/tests/) |
| GPU を使う描画と 4K での速さ | 専用に組み立てた QEMU が必要。この版では測っていない | [組み立ての手順](docs/ops/runbooks/qemu-virgl-metal-cli.md) |
| OrchestratorOS の入れ替え | 一部の手順はあるが、今回の変更のすべてを対象にできない | 検査名 `hotload-orchestratoros` |
| ゲストの記録をホストへ送る[経路](docs/specs/artifact_transport_v1.md) | 今回の変更を対象にできる手順がない | 検査名 `xchan2-artifact-stream` |
| 保存とカーネル ABI を合わせた検査 | 2つにまたがる変更のすべてを対象にできない | 検査名 `frontier-plus-domain-check` |
| 動いているプログラムの[交代を監督する仕組み](apps/live_swap/) | 12月25日は起動イメージの未登録で未実施。26日の統合時の起動検査9区分には含まれない | 検査名 `swap-supervisor-handoff` |
| x86_64 版の起動 | イメージは Linux でビルドできた。この版を起動して確かめてはいない | [ビルドの手順](docs/ops/runbooks/build-and-run-runbook.md#fast-diagnostic-loop) |
| Intel の Mac でのデスクトップ | 試していない。確かめたのは Apple Silicon の Mac だけ | [起動の設定](scripts/kagiroi_dev_cycle.py) |
| 実機での起動 | 動かした記録がない。装置のドライバーは QEMU の virtio が中心 | [画面](libraryOS/displayos/src/)、[通信](libraryOS/networkos/src/virtio/) |
| x86_64 の Linux、Ubuntu 24.04 以外の Linux、WSL、開発環境のない Mac での準備 | 手順はあるが、実際の環境で通しては試していない。x86_64 の Linux については、broker、xtask、パッケージの道具と、それらの試験がコンパイルできることだけを確かめた | [Linux](scripts/setup_linux.sh)、[WSL](docs/howto/windows_setup.md)、[macOS](scripts/setup_macos.sh) |
| Linux での Web 版 Dawn の単体テスト | Node.js 22.13 以降が必要なので、試験は実行していない。試験に使う Wasm のビルドまでは成功した | `python3 dev.py web` |
| Linux でのデスクトップ | `python3 dev.py desktop` は macOS だけに対応している。Linux の QEMU の窓に出すことは試していない | [起動の手順](docs/ops/runbooks/qemu-input-runbook.md#デスクトップを人が使う起動) |
| Linux での開発用の検査（`doctor`、`check`、`run`）と、作業を AI に任せる仕組み | macOS の機能を使う。後者は、Linux では試験425件のうち113件が失敗する | [dev.py](dev.py)、[Task の実行](crates/kagiroi_task_runtime/) |

## 使えない

| 項目 | いまの状態 | 根拠 |
| --- | --- | --- |
| x86_64 での Linux アプリ | アプリの呼び出しを libOS へ渡す仕組みがない。Linux の番号は、read、write、mmap など9つに簡単な処理があるだけで、残りは `ENOSYS` を返す | [システムコールの表](kernel/src/arch/x86_64/syscall/table.rs)、[設計](docs/architecture/as-is/architecture.md) の A1.6 |
| x86_64 で終わったプロセスの後片付け | 終わったプロセスは二度と動かないが、使っていたメモリなどは再起動するまで戻らない | [終了の処理](kernel/src/arch/x86_64/syscall/handlers/process_handoff.rs) |
| 507 番のシステムコールでの自己終了 | x86_64 では現在の PID があれば `0` を返すだけで、プロセスは終了しない。Arm64 では `ENOSYS` になる。どちらもこの呼び出しで資源を回収できない | [x86_64](kernel/src/arch/x86_64/syscall/handlers/debug_entry.rs)、[Arm64](kernel/src/arch/aarch64/syscall/trap_entry.rs) |
| 外からの TCP 接続を待ち受けること | `bind` できるのは `127.0.0.1` だけ | [ソケットの実装](libraryOS/linux_libos/src/image/inet.rs) |
| inotify の一部 | 開いた、読んだ、読むだけで閉じたという通知（`IN_OPEN`、`IN_ACCESS`、`IN_CLOSE_NOWRITE`）は届かず、それだけを頼む登録は `EINVAL` になる。`/proc`、`/sys`、`/dev` は登録できても通知が来ず、読み取り専用のパッケージの置き場（`/opt/kagiroi/pkg`）に新しく入ったものも知らせない。シンボリックリンク自身、ソケット、端末などの装置は登録できない（`EOPNOTSUPP`）。専用のワークスペースを持つプログラムと、資格の変更や seccomp のフィルターを使うプログラムでは、`inotify_init1` が `ENOSYS` を返す | [取り決めと届く種類](libraryOS/linux_libos/src/watch.rs)、[監視の表](libraryOS/linux_compat/src/server/watch.rs) |
| epoll のエッジの一部 | 読み残しがある間に届いた空のデータグラムと、送信が詰まっていないときに UNIX ソケットの相手が読んだことでは、エッジが出ない。別のプロセスが同じ番号から読むと、余分に1つ出ることがある。同じ TCP や UDP のソケットを複数のプロセスが見張り、だれかが読み残すと、1つ届かないことがある | [epoll の実装](libraryOS/linux_libos/src/image/epoll.rs) |
| ディレクトリの一覧を読んでいる間の変更 | 一覧を開いた時点の内容は保存しない。途中で名前を変えたり消したりすると、まだ読んでいない項目が抜けることがある | [一覧の実装](libraryOS/linux_compat/src/server/private_workspace/mount.rs) |
| FIFO の一部 | 資格を変えたプログラムが開くと `EACCES` になり、専用のワークスペースを持つプログラムは `/home` に作れない（`EOPNOTSUPP`）。FIFO を開くときの権限を確かめ、通ったプログラムにだけ、つなぐための秘密を渡す。秘密は読む側と書く側で同じなので、読むことだけを許されたプログラムも、書く側になれる。秘密を受け取ったプログラムは、後で権限を外されても、その FIFO がある間は新しくつなげる。ファイルとして作った UNIX ソケットの名前も同じである。まだだれも書く側を開いていない FIFO を `O_NONBLOCK` で読む側だけ開いて `poll` すると、Linux は何も返さないが、ここでは `POLLIN` と `POLLHUP` を返す。FIFO への書き込みと、閉じたことは、inotify に届かない | [FIFO の実装](libraryOS/linux_libos/src/image/fifo.rs) |
| IOMMU による DMA の保護 | Arm64 のデスクトップでは装置を virtio-IOMMU の下に置くが、保護として認める条件を満たしていない。x86_64 には扱う実装がなく、いつも無効 | [条件](docs/plans/iommu-endpoint-domain-authority-v2.md)、[カーネルの実装](kernel/src/iommu/mod.rs) |
| 外部からの遠隔操作（RemoteOps） | 相手を認証する通信がまだなく、すべての要求を拒否する | [RemoteOps](docs/architecture/as-is/remote_ops.md) |
| Wasm で書いた方針を適用する仕組み（K-Wasm） | 最小限の試作。Arm64 では適用できない | [kwasmrt](libraryOS/kwasmrt/src/lib.rs) |
| Windows アプリをそのまま起動すること | 試作の実行環境で、一部のアプリを試せるだけ | [ランナー](libraryOS/windows_compat/runner/)、[作成の手順](scripts/kagiroi_windows_guest.py) |
| 音の入出力 | ドライバーがない | `git grep -i virtio.snd kernel libraryOS` が0件 |
| 作者を証明する署名 | 標準のビルドは、だれでも使える開発用の鍵を信頼する | [SECURITY.md](SECURITY.md#署名の鍵) |
| 配布用のバイナリ | 用意していない。ソースからビルドする | [CHANGELOG.md](CHANGELOG.md) |

## この文書の直し方

項目を足したり移したりするときは、確かめた日、環境、コマンドか根拠のファイルを添えます。OS の中で動かしていないものは「動く」に入れません。
