---
doc_id: PLAN-GUEST-NATIVE-SELF-BUILD-S0
type: plan
title: Guest-native self-build S0
status: active
owner:
  - xtask
  - linux_compat
version: 2026-11-18-v1
source_of_truth: docs/plans/guest-native-self-build-s0.md
applies_to:
  - apps/hello_world/src/self_host_s0.rs
  - xtask/src/cmd/initial_export/stream/hello_window.rs
related_tests:
  - xtask/src/cmd/initial_export/stream/hello_window.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: local-build-flight-broker
replaced_by: null
generated_from: null
---

# Guest-native self-build S0

#237 の最初の段階（S0）では、
単一のコールドブートで Linux プロセスの起動、syscall、stdout、wait による
終了回収を確認する。S1a の開始条件は、同じプロファイルで Rust seed と
一時作業領域を用意し、ゲスト内で成果物を生成して実行できることである。

## プロファイルと入力

- macOS arm64 上の QEMU `aarch64 virt`、HVF、`dev-fast`、仮想タイマー。
  既存の bootloader、Kernel、OrchestratorOS、埋込み DisplayOS を使う。
  固定 initial export の 4 vCPU・2 GiB RAM、ネットワークなし、永続ディスクなし。
- ディストリビューション入力は Debian bookworm arm64 の compat rootfs。
  `dist/compat/rootfs.cpio`、package manifest、builder の入力 stamp を照合する。
  ホストで構築した probe（`aarch64-unknown-none` の静的 ELF を KEX に格納）を
  一度だけ DisplayOS の `spawn observe` から Linux personality で起動する。
- 独立 checkout と fresh な証跡ディレクトリを使う。#195 の host admission と
  #239 と同じ重い実行枠を利用する。予約前に現在の RAM・空きディスク・稼働 owner を
  確認する。2 GiB のゲスト RAM に加え、固定 runner の RAM backend、rootfs、
  ホスト Cargo 出力と証跡が要る。S0 では永続 volume、A/B slot、LKG の予約は発生しない。
- 外側の broker/QEMU/host、採用済み builder Kernel、probe および rootfs を
  信頼する。raw KLog2 と ACK/cursor を信頼した環境内で結び付ける。
  採用・署名鍵・復帰 root をゲストに渡す経路は S0 の構成に含まれない。

## 実行と判定

依存のある二つの操作を同じ source・設定で実行する。前提は
[固定 initial export と同じ macOS 用工具](../ops/runbooks/workflow-gates.md#fixed-shell-keyboard-capture)、
その checkout の broker、上記 compat rootfs。次のコマンドは個別に実行し、
実行枠の調整に同じ host admission を使う。

```bash
export KAGIROI_QEMU_ACCEL=hvf ORCHESTRATOROS_FEATURES=embed-display-kex
export KAGIROI_KERNEL_FEATURES=aarch64-run-orchestrator,aarch64-use-virtual-timer
export KAGIROI_FEATURES=aarch64-run-orchestrator,aarch64-use-virtual-timer
export KAGIROI_AARCH64_RUN_ORCHESTRATOR=1 KAGIROI_AARCH64_RUN_DISPLAYOS=1
export KAGIROI_AARCH64_USE_VIRTUAL_TIMER=1 KAGIROI_FAST_BUILD=1
export HELLO_WORLD_FEATURES=self-host-s0-probe
out/broker/bin/kagiroi-broker --scope self-host-s0-build --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- --arch aarch64 build-all
out/broker/bin/kagiroi-broker --scope self-host-s0-live --execution-class authority-free-local-diagnostic --timeout-secs 300 -- out/cargo/debug/xtask --arch aarch64 run --no-build --headless --timeout 120 --initial-export-capture-dir <FRESH_ABS_EVIDENCE_ROOT> --initial-export-hello-probe
```

| 受入条件 | 同じ guest の一次記録 |
| --- | --- |
| 起動した子が実行された | KEX image digest、spawn trace・request sequence・PID、子の `getpid()` 一致 |
| 正常 probe | 匿名 private page を `mmap`、初期ゼロを確認して 1 byte 書込み・読戻し、`munmap=0` |
| 拒否 probe | 同じ子の長さ 0 の `mmap` が `-EINVAL`（-22） |
| 観測と回収 | 両結果を含む 28 bytes の stdout、消費済み exit 0、raw KLog2、durable host ACK、guest cursor、QEMU と RAM backend の終了・回収 |

`initial-export-expected-context.json`、`initial-export-capture.json` と
`self-host-s0-window-diagnostic.json` を raw chunks と broker terminal に結ぶ。
出力の欠落、余り bytes、PID/image 不一致、任意の非ゼロ終了、意図した errno の不一致、
loss・ACK 欠落・回収失敗で閉鎖する。途中の失敗も元の capture root に保持する。
判断の範囲は S0 のローカル機能観測で、`acceptance_eligible=false`、
`release_proof=false`、`direct_merge=false`。
実行の `effect_class` は `local_runtime_diagnostic`、承認は
`explicit_local_selector`、作用範囲はこの checkout の一回限りの VM と証跡 root。
回帰時は変更を通常の `git revert` で戻し、元の実行証跡を保持する。

## S1a に渡す条件

| 所有元 | S1a の作業と現在の判定範囲 |
| --- | --- |
| #235 / Rust seed | リポジトリの `nightly-2026-02-04` を使う。配布 manifest には Linux arm64 の GNU と musl の両方に rustc/Cargo/host std がある。実配布 ELF の `PT_INTERP` は GNU が `/lib/ld-linux-aarch64.so.1`、musl が `/lib/ld-musl-aarch64.so.1`。検査した bookworm rootfs には GNU 側ローダーがあり、これを最初の実行候補とする。実ゲストでのロードは S1a の入口で確認する。 |
| #88 / #164 | Linux ELF loader、`execve` を用いる子や linker/Cargo の起動、終了・wait を最小の実コマンドで確認する。S0 が使う embedded KEX と DisplayOS の consuming wait は、このうち初期 launch と回収を観測する。 |
| #190 / StorageOS | `hello.rs`、生成 ELF、依存のない Cargo project 用に VM 専用の一時作業領域を用意する。read/write/rename と必要な権限を確認する。実 block の flush・再起動後の読戻しは S1b/S4 で扱う。 |
| #195 / #239 | portable host admission を利用する。初回の S1a には空の output と `jobs=1` を使い、コンパイルのプロセスと成果物を結び付ける。 |

取得・生成を区別して、seed の配布元・署名/ハッシュ・検証済み入力を記録する。
GNU の `rustc` 本体と DSO、host std、初回リンクに必要な linker/CRT を閉じた
読み取り入力にする。S1a の compiler host と最初の hello は
`aarch64-unknown-linux-gnu` を候補とし、後続 Kernel/LibOS の出力は
`aarch64-unknown-none` を選ぶ。配布元で実際に seed をビルドした
マシンの詳細は manifest にない。S0 の probe fixture のビルドマシンは
`aarch64-apple-darwin`。優先する実行順は
`rustc hello.rs` → 同ゲストで起動 → `cargo build --offline --locked -j 1`。
proc-macro、C toolchain、build.rs、永続化は実際に要求する段階で追加する。

参照 [Rust nightly 配布 manifest](https://static.rust-lang.org/dist/2026-02-04/channel-rust-nightly.toml)、
[GNU host target](https://doc.rust-lang.org/rustc/platform-support/aarch64-unknown-linux-gnu.html)、
S1a の入口。

## S1a の一時 workspace

S1a の一時領域では LinuxCompat が名前とファイル実体を所有する。現行の
`KernelFs` は全 Linux task に共通の read view を提供し、通常の file FD は
パスを保持する。したがって共有表の二つの文字列だけを付け替えると、open 済み
FD の参照先が変わる。初回のゲスト診断では旧名に 8 bytes を書けたが
`renameat` は `ENOSYS` を返した。子 bash の cwd・stdout・exit 23 と親の
consuming wait は別に観測できた。

- LinuxCompat が private root の directory entry と inode を分ける。名前操作は
  同じ workspace の親 directory と basename に束縛する。旧名の消失と新名
  の公開を同じ更新で行い、移動元・置換先を開いていた FD は元の実体を保持する。
  最後の名前と open handle の双方がなくなれば実体の資源を回収する。
- Kernel との受渡しは登録済み workspace の呼出元と世代に限定する。資格のない
  PID・別 workspace・失効した世代を拒否する。guest が提示した PID・パス・
  inode 番号だけでは資格を与えない。Kernel に Linux の名前操作・再試行を置かない。
- 入力は読取り専用の seed、出力は当該 workspace のみとする。子プロセスと
  生成 ELF の loader が読む名前・バイトは同じ所有元へ結ぶ。共有の boot rootfs、
  永続 volume、selector、署名鍵は writable scope に含めない。
- 正常な rename・再 open・旧 FD の読戻しに加え、宛先置換後の既存 FD、別
  workspace の親・handle、旧名の再利用、拒否時の両名の保存を検査する。
  owner 単体試験、実ゲストの名前操作、guest rustc と cold Cargo は各々で判定する。
  rollback はこの opt-in workload を停止し、必要な場合に所有する変更を revert する。

参照 [Linux rename(2)](https://man7.org/linux/man-pages/man2/rename.2.html)。

## S1a の実ゲスト結果（2026-11-20）

`ab0166003` の aarch64 HVF ゲストで、読取り専用の署名済み Rust seed と
`/tmp/k237-build` を使って次の結果を得た。28 個の KLog2 chunk を照合し、
親 PID 4103 の終了値 0、生成 ELF の個別の終了値、RAM backend 回収を確認した。

| 同じゲストで行った処理 | 観測結果 |
| --- | --- |
| rustc と rust-lld で二つの異なるソースをビルド・実行 | `guest-one` と `guest-two` を出力し、それぞれ終了値 23。ELF の SHA-256 は `6ee803b4…87533` と `47fc0d05…7bcc9` |
| 構文エラー、既存出力、seed への書込み | rustc は該当ソース位置を報告して終了値 1。既存出力は `EEXIST`、seed は `EROFS` |
| 依存なし Cargo を空の target からビルド・実行 | `--offline --locked -j 1` で成功。生成 ELF は `cargo-one` を出力して終了値 23。同じ入力による2回目は Cargo の JSON が `fresh=true` を返し、ELF の SHA-256 も一致 |

Cargo が生成した ELF の SHA-256 は
`71f39b60adaacb223b7033164027a3a0ecb8ff082285a46613c482f4b22e12fd`。
この試験は一時 workspace での機能検証で、永続化・次世代 OS の起動・release は後続段階で扱う。

再実行には `scripts/build_compat_rootfs.py --self-host-s1a` で固定配布物の署名と
ハッシュを確認した rootfs を作り、上記の aarch64 起動設定で
`HELLO_WORLD_FEATURES=self-host-s1a-probe` を選ぶ。build-all と live は同じ
checkout の broker を使い、live ごとに新しい capture ディレクトリを指定する。

## S1b のビルド補助と子孫の終了確認

最初のアプリは既存の `hello_world` とする。S1b は同じ `build.rs` と
`linker.ld` を小さいプロジェクトで実行し、依存グラフの
`generic-array` の build script と `version_check` を使う。
Cargo はゲストの GNU Rust seed で両方の build script を構築・実行し、
`aarch64-unknown-none` の ELF を作る。IOOS が `AT_PHDR` に使うプログラムヘッダを
読み取り専用セグメントに載せ、スクリプトで指定した 0x400000 のエントリと
同じゲストでの出力・終了値を照合する。アプリ本体のビルドと起動は S2a。

Rust seed importer は S1b に限り、署名済み同一 nightly から GNU の標準
ライブラリと freestanding target の core/compiler_builtins を取り込む。
GNU build script の CRT は bookworm arm64 の `libc6-dev` を使う。ツールと
ソースは boot rootfs に含まれ、入出力のバイト列は read-only rootfs と
private workspace に束縛する。Cargo は offline・locked・1 job、ゲストは
4 vCPU・2 GiB RAM とする。S1b の workspace は同時に保持されるメタデータと
アーカイブを収めるため 16 MiB を明示指定する。DisplayOS が起動した子と
世代にこの上限を束縛し、LinuxCompat が実際の使用量を制限する。S1a と
M0b はそれぞれ 8 MiB を指定する。

`scripts/build_compat_rootfs.py --self-host-s1b` で固定 rootfs を作る。
`dist/compat/self-host-s1a/` に S1a の署名・固定配布物と、同じ配布 manifest
が指す `rust-std-nightly-aarch64-unknown-none.tar.xz` を用意する。
ワークスペースの `Cargo.lock` と同じ `generic-array`、`typenum`、
`version_check` の配布 `.crate` は `dist/compat/self-host-s1b/` に置く。
rootfs builder はロックの SHA-256 を確認した crate から、読取り専用の vendor
ディレクトリを作る。
上記 aarch64 プロファイルで `HELLO_WORLD_FEATURES=self-host-s1b-probe` を選び、
build-all と fresh な固定 initial export を実行する。S1b の live は
`--timeout 750 --initial-export-hello-probe` を使用する。実行 22 では
240 秒の時点で 8 ユニット中 4 ユニットが完了し、依存のメタデータ生成が
継続していた。実行 31 では約 550 秒で Cargo が完了した。実行 32 は同じ期限に
依存メタデータの生成を続けており、Cargo の強制終了後に 5 主体が残っていた。
その実行は失敗として記録し、VM の終了と RAM の回収を確認した。依存は最適化なしの
開発ビルドとし、検証用 ELF の最適化レベル 1 を維持する。ゲストの子待機には
660 秒を割り当て、残りを観測と回収に使う。Rustc とリンカーは、固定 seed の
読取り専用ディレクトリだけを含む `PATH` から名前で解決する。固定 Rust std は
子の `PATH` を明示した名前指定の起動で fork/exec を使う。実行 28 の絶対パス指定は
`posix_spawn` の共有 root 子を作り、exec の入力捕捉で拒否された。実行 31 では
Cargo 本体は完了したが、同じ拒否のために依存クレートのバージョン照会が終わらなかった。
共有 root の子では、実行像の置換に必要な前世代の所有権を持てないため、入力捕捉前に
`ENOSYS` を返す。親は子の実際の終了で復帰する。この拒否と、fork/exec で起動した
`rustc -vV` の commit・host 一致を検査する。依存 build script の
`relaxed_coherence` は配布クレートが任意の版照会で選ぶ付加機能であり、この build
graph の必須条件はスクリプトの実行と生成物の動作である。
参照 [固定 Rust std の起動条件](https://raw.githubusercontent.com/rust-lang/rust/366a1b93e/library/std/src/sys/process/unix/unix.rs)。

LinuxCompat の
連続した小書き込みでは、ファイルの内容を毎回コピーしないよう容量をまとめて
確保し、論理バイト上限は各書き込みで照合する。

親の終了値が 0 でも、同じ workspace 世代に他の実行主体が残る場合は
生成物を受け取らない。launcher は親の終了を消費した時点で残る孫を数え、
孫の操作終了と FD の回収後に自分だけが残ることを確認する。Kernel は scope
と世代に合う実行主体の個数を返し、Cargo の手順と成否判定は guest launcher
と xtask が持つ。世代が失効した照会、入力 digest の差、終了不明、KLog2
欠落は失敗。固定 capture は QEMU と RAM の回収を別に照合する。

既存の Task store に固定ゲストビルドの実行意図を保存してから QEMU を起動する。
Task は checkout、commit、source generation、kernel と起動入力の digest、
QEMU snapshot、launcher の像、broker owner episode を固定する。
成果物の SHA-256 と子の終了は KLog2 の同じ window に結び、QEMU child の
終了と RAM 回収が確認できた場合に Task を確定する。終了不明の場合は
Task を隔離し、既存の予約を保持する。Task store は capture と同じ親の
`self-host-s1b-tasks/`。参照される `guest-build-capture.json` の SHA-256 を
元の `initial-export-capture.json`、raw KLog2 と broker terminal に対応付ける。
作用と承認は `local_runtime_diagnostic` と `explicit_local_selector`。
回帰時は各 run の原記録を保全して担当変更を `git revert` する。

1 Task に 1 回の guest build を割り当て、VM ごとに新しい workspace と Cargo
target を使用する。複数の Cargo を同じ workspace で動かす場合の Linux advisory
lock の互換性はこのプロファイルの保証対象外。ネットワークと永続ブロックを
接続せず、実行に secret を渡さない。再起動後の保存は #190 の実ブロック
接続と readback の証跡を要する。

子のアドレス空間を解放するときは、`RamBackingGroupExitV1` が既存の RAM 登録を
走査し、終了対象が所有する領域とその依存だけを回収計画へ取り込む。終了対象が
持たない RAM の登録数で計画を予約すると、他のサービスが稼働するゲストで
回収自体が連続領域の確保に失敗する。S1b の実行 06 では要求 894,872 byte、
空き 3,079,624 byte の時点でその失敗を観測し、子の終了通知が発行されなかった。
対象外も含めた照合、失敗時の所有権維持、返却と終了通知の順序を保ち、回収計画の
予約だけを対象件数に結ぶ。失敗の原記録は
`out/review/i237-s1b/guest-06/image-replacement-observer.json` と同 run の診断ログに置く。

実行 07 は引数上限の拒否後にリンカーの再起動を確認した。そのリンカーのローダーは、
libLLVM の 0x3ae0000 byte の仮想領域を `mprotect(PROT_NONE)` する段で
`ENOMEM` を受け、終了値 127 を返した。AArch64 の保護変更は VMA 全域を
照合し、存在する記述子だけを葉の変更計画へ入れる。まだフォールトしていない
領域では、同じ排他所有者の下で検査済み VMA だけを更新する。実ページがある
場合の実行権限、キャッシュ同期、ロールバック順序は既存の契約に従う。

実行 08 の `fatal-page-fault-failure.bin` は、コンパイラの命令読み込みで
`PrepareRecord` が `ENOMEM` を返したことを記録した。ページ証跡と二つの
索引には、既存の RAM 依存表が使う固定長ブロックの確保方法を適用する。
既存行と索引番号を保持し、必要なブロックの確保が終わるまで葉や所有権を変更
しない。空き不足では今回のフォールトを拒否し、確保・照合を行った既存行は維持する。

実行 10 と 11 では `rust-lld` が起動し、共有ライブラリのシンボル解決で
終了値 1 を返した。通常のファイル `mmap` は、対象が ELF でもオフセットから
ファイル末尾までの要求範囲を公開する。セクション表などロード対象外のバイトを
通常の読み取りと同じ digest で取得できることを、libc と libgcc_s で確かめる。
実行像の BSS は各実行ローダーが初期化する。

実行 17 では `rustc` が生成した `.rmeta` を読み取り専用でマップする際に
`EOPNOTSUPP` を受けた。private workspace の LinuxCompat は許可済みの
open description から要求範囲の同一スナップショットを一度読み取る。
Kernel は世代、要求、要求元のアドレス空間を照合し、新規の所有ページに
内容を転送してから読み取り専用のマッピングを公開する。
この経路が受け付けるのはファイル内の範囲に対する `PROT_READ | MAP_PRIVATE`
の形だけで、共有 writable mapping、固定アドレス置き換え、およびファイルを
越える範囲は拒否する。スナップショットは後続の書き込みや rename に追従しない。

実行 24 では `typenum` のアーカイブ作成後に Cargo が期限を超過した。
KLog2 の失敗記録には errno 110、Cargo の待機値 35072（終了値 137）と
workspace の残存主体 1 がある。実行中の syscall が保持する futex 登録は
同じ syscall が完了するまで保持する。中断されたスレッドを復帰させる側も
当該登録に照合した writer が決まってから準備済みの復帰値を公開する。
任意の syscall の戻りで設定の消えた待機状態を使って切り替えない。

実行 27 と 29 では最終リンクの `rust-lld` の起動要求が拒否された。実行 29 の
構造化 observer は失敗を公開前マッピングの準備として記録し、最後の要求は
1,983 ページの構築を試みた。実行可能ページの台帳も、既存の分割確保を利用して
大きな連続領域の再確保を避ける。先に予約した記録、実行権限と物理フェンスの
競合検査、確定・取消しの順序を保つ。件数上限とメモリ確保失敗は、それぞれ
`ENOSPC`、`ENOMEM` として区別する。原記録は
`out/review/i237-s1b/guest-29/image-replacement-observer.json`。

分割確保後の実行 30 では、同じ要求が `ENOSPC` になった。
実行可能ページの公開済み記録と新規予約の合計上限を 16,384 件から 20,480 件へ
変更する。追加 4,096 件は観測したリンカーの 1,983 ページを収めるための枠で、
予約中の記録だけの上限は 16,384 件とする。上限近くに残る既存記録と同時に、
最後の予約が確定でき、次の予約と直接公開の双方を拒否することを試験する。

実行 33 は生成 ELF の出力と終了値 23 を確認した後、子待ち検査で失敗した。
実行 34 では `rustc -vV` のプロセス 16393 を回収した直後に、親の
`waitpid(-1, WNOHANG)` がワーカースレッド 4106 の終了を返すことを再現した。
Linux の子待ちは実際の子プロセスを選ぶ。スレッド個別の終了履歴は既存の
TID 照会に残し、Linux の親への終了通知と consuming wait は子プロセスだけに束縛する。

実行 35 では Cargo が生成した ELF を実行し、終了値 23、親の終了値 0、
workspace の残存主体 1 を受け取った。ホストの旧 MANIFEST と CONFIG の固定値により
Task は失敗で確定した。固定値は guest の報告とは独立に、現在の
`s1b_guest.py` が生成するバイト列から再計算した。旧記録は失敗のまま保存する。

S1b の要求と応答は、ワークスペースのキューへの登録後に相手の完全 PID に
対して IPC 通知を発行する。登録済みの handoff は実行可能な相手だけを選ぶ。
待機中の相手への通知は既存のスケジューラが所有し、ready ビットの更新と
実行キューへの登録を処理する。通知が競合した場合は相手の世代に保持し、
終了済みの PID の後継へ転送しない。通常の syscall 完了は同じ要求番号と
アドレス空間の照合を必要とする。200 ms の要求期限では、キュー内、受信後、
応答コピーの prefault、コピー権限の取得を異なる理由として記録する。

## S2a の実アプリ

対象は `apps/hello_world`、compiler host は `aarch64-unknown-linux-gnu`、
target は `aarch64-unknown-none`。アプリと Kagiroi の依存ライブラリを
ゲストの Cargo でビルドする。標準ライブラリ・compiler・linker は署名済みの
同世代の Rust 配布物を使う。アプリの manifest、build.rs、linker.ld と全 Rust
ソースを私有 workspace に取り込み、manifest の LinuxCompat 依存の場所だけを
読み取り専用の同一ソースに向ける。リポジトリの Cargo.lock から導いた
`s2a.Cargo.lock` の全 registry チェックサムを照合する。

`scripts/kagiroi_self_host_app_inputs.py --registry-cache <crates.io の cache ディレクトリ>`
で依存を準備し、S1b と同じ Rust 配布物を用いて
`scripts/build_compat_rootfs.py --self-host-s2a --keep-cache` で rootfs を作る。
上記 S0 の起動設定で `HELLO_WORLD_FEATURES=self-host-s2a-probe` を選択する。
build-all の後、同じ broker で初期エクスポートを実行する。外側の期限は
3900 秒、ゲストは `--timeout 3480 --initial-export-hello-probe`、保存先には
新しい絶対パスを使う。4 vCPU、2 GiB の使い捨てゲストで実行する。

ゲストが起動する Cargo のファイルは 40,622,272 バイト、インタープリタは
202,912 バイトある。4 KiB 単位の実装では `5c34627` の実行で要求から最初の
コミットまで 10.09 秒を要し、既定の期限で取り消された。rootfs の読取単位を
最大 64 KiB とし、IOOS は返されたバイト数だけ進めて同じスナップショットを
完成させる。両ファイルを上限まで読めた場合の呼び出しは 9,968 回から 624 回に
なる。実行権限、ファイル全体の SHA-256 と元の絶対期限を引き続き確認する。

一時領域は 96 MiB、当該世代の読み取り専用マップは最大 24 MiB。
既存 S1b の grant は 16 MiB、一度のマップは 8 MiB。S2a 用 LinuxCompat の
プライベートヒープは最大 192 MiB で、通常の page 所有権検査を通じて使用分を
割り当てる。96 MiB を超えるファイルは元を保って ENOSPC とする。

通常版を空の target で構築・実行し、その ELF を保存する。通常版の挨拶の
ソースを 1 か所変更し、アプリを再構築・実行する。元のソースと保存しておいた
ELF を復元し、同じ起動経路で 3 回目を実行する。親の wait、workspace 世代の
残存主体数、Cargo と子の PID、ソース・lock・ELF・標準出力のダイジェスト、
初期エクスポートの KLog2/ACK、QEMU の終了と RAM 回収を同じ Task に結ぶ。
専用 VM 内での execve が対象。永続化、常駐サービスの hotload、正式リリースには
それぞれ独自の証跡が必要である。

### S2a で観測した台帳容量の不足

guest-02 は PID 69646 の user page allocation で ENOMEM を記録した。
guest-03 は割当元の拒否を区別し、PID 65550 の同じ段で
`RecordStorageExhausted` を記録した。一次記録は各実行の
`out/review/i237-s2a/guest-*/image-replacement-observer.json` と
`fatal-page-fault-failure.bin`。一時 workspace の ENOSPC と区別する。

物理ページの発行前に、allocator の所有権台帳に記録 1 件と将来の返却枠を予約する。
記録は固定長ブロックに保持し、増設時に既存の記録を移動しない。ID と添字の対応、
同じ実体を返却・再発行する際の世代照合、予約不足時の未発行、公開後に割当を必要と
しない返却を保つ。サービス・Cargo の判断はゲスト userland が持つ。

分割後の guest-04 は従来の台帳予約を越え、個々の VMA にページを登録する
`PrepareRecord` で ENOMEM を記録した。この段の索引・記録は既に 128 項目ずつ
確保する。S2a 専用 rootfs から GTK サンプルの依存約 152 MiB を外し、
同じ 2 GiB の RAM 内でカーネルヒープに 160 MiB（通常 56 MiB）を配分する。
物理ページ取得・分離・所有権検査は同じ入口を使う。予算変更は xtask が
選んだ専用イメージのビルド時に限定する。

guest-05 の最初の workspace 拒否は PID 8201・要求 4154・受信先 4102 が
キューにある状態での期限切れだった。同じ実行で Cargo は 101、driver は errno 110。
私有 FS の要求は発行主体・世代・要求番号に束縛する。S2a の launcher は観測の
有限予算を workspace の寿命として一度だけ渡し、各要求は同じ絶対期限を継承する。
同じ grant の再送・新しい syscall は寿命を延長できない。待ち手・キュー・応答を
重複発行せず、受信先の死・世代失効・期限超過は失敗とする。取り消された要求の
遅延した受信・応答はその一件で終わり、別の要求への成功やサービス全体の停止に
しない。Task 全体は独立に実時間の上限と VM 回収を持つ。

guest-06 では同じ期限内で Cargo が ABI をコンパイルし、
`From<GenericArray<u8, ...>> for [u8; 32]` の欠落を報告した。署名済み
GNU std が使う共有ルートの posix_spawn はこのゲストの exec 入力契約外であり、
version_check 0.9.5 の任意の版検出が None になっていた。S2a だけの
Cargo path patch は Cargo.lock と照合済みの配布ソースから版照会関数だけを
置き換える。ゲストの固定 PATH で実 rustc を fork/exec し、成功したプロセスの
stdout を同じ upstream parser で解釈する。generic-array の build.rs 自体と
生成する cfg の判定は配布版のまま。Cargo の構造化 build-script-executed に
版照会の結果がなければアプリ構築を失敗とする。

S2a のリンク中に記録した `KAGIROI_STOP_V1` は core 1 の
`Context/DirectDispatch`、発行 PID 155664、希望先 4102、選択段階の
`CurrentPidChanged` を示した。呼出元の current PID と選択台帳の識別を
保持したまま、別 core が希望先を既に実行していれば、hint や runqueue を
取り出す前に既存の `DirectTargetRunningElsewhere` を返す。source 取得後の
所有権喪失は引き続き異常とする。guest の再検証では通常版・変更版・復元版の
終了記録と、同じ Task の回収を要求する。

### S2a の実ゲスト結果（2026-11-21）

コミット `23a4ef1cb86ba1cf63cc8f34434dfa022b4e6449` の aarch64/HVF ゲストで、
実アプリを空の target から構築した。通常版は `Hello from Kagiroi User Space!`、
ソース変更後は `Hello from the Kagiroi guest build!` を出力した。
元のソースと保存した ELF を復元すると通常版の出力に戻った。

| 実行 | ゲスト PID | 終了コード | ELF の SHA-256 |
| --- | ---: | ---: | --- |
| 通常版 | 12297 | 0 | `9bd0faba120a2a2014a793396d983d6f7a0c59fd6dcfa8011409e5ae5579aeb6` |
| 変更版 | 24585 | 0 | `f036ef5a4204edcbba370efad0bac3e003d5bf334d61bacc99dc9b7029bb4826` |
| 復元版 | 28681 | 0 | 通常版と一致 |

Cargo の PID は 8201 と 20489。Task
`task-3d007e44d1be8a0c14735340eadc2f6b05b749eba5f9aef242d44e00da6d1c0c` は
`Completed`。322 個の KLog2 チャンクを ACK し、子プロセスの回収後の所属主体は
親だけだった。QEMU 終了と 2 GiB の RAM 回収を同一 run で照合した。
記録の SHA-256 は `e30b51bedff0bc342e8442df545e8beba857b30b2d2f2a8a5c559731b0c82a8a`。
この結果の対象は使い捨てゲストでのビルドと実行である。

### 単一プロセス終了の調査

最終候補での再起動（guest-09）では、元のアプリの実行後、変更版の
build.rs が終了値 133 を返した。stage 4 の拒否、Cargo の待機値 25856、
回収を同じ Task で記録した。シリアルによる補助診断では、単一メンバーの
exit_group(0) からユーザーへ復帰し、続く exit(0) の後に BRK が発生した。
終了の先行工程が Busy に潰す複数の拒否元は、この時点では特定できない。
単一グループの実際の解放呼出しを囲み、最初の可逆的拒否の full PID、
ファイル識別と行を同じゲストの停止後 timing mirror で照合する。
親の blocking wait と短命な子の終了値を検査し、終了値の補正や子の再試行は
行わない。共通の解放機構を変更する前に、保持している正確な資源と解放順を確認する。

同じ Task のゲスト記録で PID 20489 の syscall 93 が errno 16 を返し、
カーネル記録では同じ PID の creation admission 退役予約が拒否された
（guest-12）。個別終了・単一メンバーのグループ終了は、従来は既存
introduction の drain を所有せずにこの予約へ進んでいた。nr 93 は呼出
PID 一つ、nr 94 は確定したグループを対象に既存の退役 epoch を取得し、
参入の排出・peer の quiescence を待ってから従来の release を行う。
別の終了が global epoch を所有する場合と、その PID の slot の異常な
fence 不一致を区別する。前者は資源を取る前に待ち、後者を再試行しない。

親が EOF を観測する時点で子の workspace 所属が残っていた guest-13 では、
実際の release 成功後に所属を除去してから最後の FD 所有者を破棄するようにした。
終了時の TGID はメタデータの破棄前に取得する。共有アドレス空間に読者が
残る場合は、退役を所有する呼出スレッドが他の資源を取る前に、既存の
quiescent writer で読者の退出とアドレス世代を確認する。

guest-16 の冷ビルドは Cargo PID 8201 のスレッド作成で EAGAIN を受けた。
guest-19 では Python の通常のスレッド生成・join で同じ endpoint 拒否を再現した。
Kernel が新しい PID 12298 を予約した時、同じスロットの旧 PID 8202 は
LinuxCompat の終了照会でまだ Pending だった。登録には、ProcTable の空きと
そのスロットの退役 fence 解放をともに要求する。割当ては残る空きスロットを探し、
番号指定の登録は解放前に Busy を返す。終了値や世代を補正する処理はない。
S2a の成功レコードは、3回のアプリ実行、連続した128件のワーカースレッドの
join、4子ずつ16組の exit / exit_group の実際の待機値を同じゲストで照合する。

統合候補の冷起動では、PID 8200 の clone が次世代 PID 69652 の
登録を拒否された。終了処理には、実行集合の fence を所有せずに
ProcTable のスロットを解放する経路もある。終了値がまだ Retiring の間に
新世代を割り当てると、LinuxCompat は旧世代の登録を正しく保持したままになる。
AArch64 は終了値の予約前から公開または生存確認済みの取消しまで、元の
完全 PID に対してスロットの再利用を保留する。実行集合の予約とは独立に、
終了した PID は非表示のまま、他の空きスロットには割り当てられる。
この順序は共有の登録実装を使うホスト試験で検査し、実アプリの合否は
同一ゲストの Task とチャンクの照合で判定する。

guest-21 の固定レジスタ観測では、単一メンバーの退役予約を取得した PID 364572 が
waitset の終了準備で Pending を受けた。この状態は、既に開始した通知や操作の
解放待ちを表す。自分を対象とする退役では、他の資源の取得前に waitset の
新規操作を閉じ、同じ所有者が Armed に進むまで待つ。別の集合が退役中なら、
その epoch が終了するまで新しい予約番号を消費しない。

この実行は3回の ELF・標準出力・終了値を照合して RAM を回収したが、
596 個の ACK 済みチャンクを含む索引は 268666 バイトで、従来の Task 出力予算 256 KiB を超えた。最大1024
チャンクを記録する S2a は開始時に 1 MiB を予約する。チャンク・ACK・実行入力のダイジェスト・保存した capture の照合は同じ契約を用いる。

## S2b の DiagnosticsOS 構築

対象は `libraryOS/diagnosticsos` の `diagnosticsos` バイナリと
`aarch64-unknown-none` の `_start`。AArch64 の OrchestratorOS はこのサービスを
KEX から起動する。実作用の比較対象は DiagnosticsOS が共有リングへ書き、
DisplayOS が読み取るプロセス統計の `returned_count` である。

通常版と変更版を独立した使い捨てゲストで構築する。両方が同じソースと配布物を
使い、変更版ではゲストがテレメトリの取得上限を 32 から 1 に変える。
Cargo は空の専用 target で `--offline --locked -j 1` を使う。
Cargo の完了、診断サービスの lib と bin、build script、ゲストでの ELF の entry、
親の wait と残存する workspace 所属を照合する。

入力の用意には S1b と同じ署名付き Rust 配布物と対象 std を使う。
Python 3.11 以上と gpgv が必要。

```bash
python3 -I -S scripts/kagiroi_self_host_app_inputs.py --profile s2b --registry-cache <crate-cache>
python3 -I -S scripts/build_compat_rootfs.py --self-host-s2b --keep-cache
```

上記の S0 プロファイルで、通常版は `HELLO_WORLD_FEATURES=self-host-s2b-probe`、
変更版は `HELLO_WORLD_FEATURES=self-host-s2b-candidate-probe` を選択する。
固定ツールチェーンの `lib/rustlib/aarch64-apple-darwin/bin` と Python 3.11 以上を
PATH に含め、各 checkout の broker で `--arch aarch64 build-all` を行う。
起動は S2a と同じ `--no-build --headless --timeout 3480 --initial-export-hello-probe`
で、`--initial-export-capture-dir` に新しい絶対パスを渡す。

ファイル転送は既存の監督対象の stdout と初期エクスポートを通す。
受信側は PID、spawn trace、要求番号、連続したオフセット、全長と ELF の SHA-256 を
照合し、終端 ACK を受けて `diagnosticsos.elf` を証跡ディレクトリへ保存する。
利用時には同じ run の `self-host-s2b-build` Task の完了と QEMU・RAM の回収も必要になる。
サービスの独立起動・リング消費・復元は、それぞれ実際の boot の記録で判定する。

### S3 のイメージ変換用 seed

`scripts/kagiroi_self_host_rust_seed.py` の `--with-build-helpers --with-image-tools`
は固定 nightly の GNU/AArch64 版 `llvm-tools` 配布を検証し、`llvm-objcopy` と
ライセンスを取り込む。ツールの libLLVM を同じ署名世代の rustc の DSO とバイト単位で
照合し、共有するライブラリを `seed-inputs.json` に記録する。イメージ生成の証跡には、
このツールを実行したゲストと実入力・出力の対応が別途必要になる。

### 生成した DiagnosticsOS を別ゲストで起動する

2026-11-23 の通常版と変更版の実ゲストでは、同じソース世代と rootfs で、
それぞれの Cargo がサービスをリンクした。通常版 ELF の SHA-256 は
`f70730299d0f035267ad4f6705afabb7c6a30dc4bfdca4d33fbf29711f73ea04`、
変更版は `b26f212693496584a269b0fb7de55c85c21f2925e5fada2e900e7ce36fd139a2`。
同一 run の Task の完了、生成物の全バイト、QEMU と RAM の回収を照合した。

別起動には通常の rootfs を持つ私有 checkout で dev-fast を使う。上の
ビルド用 hello feature を外し、`DISPLAYOS_FEATURES=self-host-service-trial` を設定する。
broker 越しの `cargo run --package xtask -- --arch aarch64 build-all --service-trial
<TASKディレクトリ> <回収したELF> <新しい配置記録のパス>` は、Task のイベントと
capture で ELF を照合する。署名付き KEX を通常の OrchestratorOS の
DiagnosticsOS スロットに置き、最終カーネルのロード可能領域内で照合する。
同じ checkout で固定 hello 初期エクスポートを起動すると、DisplayOS が実際に
取り出した二つのプロセス統計フレームが `milestones.service_telemetry` に残る。

復旧用 OrchestratorOS は通常のサービスで先に構築し、ゲスト ELF は試験対象の
スロットにだけ組み込む。二つの配置記録と通常版・変更版・復元後の capture
ディレクトリを照合する。2026-11-23 の試験で使った照合の道具は、役目を終えたので 2026-12 に消した。
同一 boot の再利用、KEX の差し替え、他サービス・復旧用 KEX の変更、RAM 回収の欠落、
記録と KLog2 のプロセス件数の食い違いは失敗となる。

2026-11-23 の試験では、ゲスト構築コミット `64f0bd239` の通常版と変更版を
`b388ba926` で梱包し、通常 → 変更 → 通常の順に独立して冷起動した。
各起動でプロセスは 5 件から 6 件に増え、DisplayOS がリングから返された件数は
順に **5・6 → 1・1 → 5・6**。検証器で 10、11、12 個の ACK 済み
KLog2 チャンクを再読し、実際の 6 フレームと照合した。
復旧用 OrchestratorOS を含む 17 個の KEX はバイト単位で一致し、
各 QEMU の終了と 2 GiB の RAM 回収も確認した。
S2b は使い捨ての実サービス試験であり、永続データの世代交代は S4 で検査する。

### S3 の作業領域

このプロファイルの書込み可能な作業領域は 96 MiB。通常の rootfs は
322,362,880 バイト、コンパイラ入り rootfs は 738,914,304 バイトだった。
`kernel/build.rs` は選択された rootfs を私有 OUT_DIR に保存して再照合する。
StorageOS の既存の名前付きファイル用領域は 512 バイト × 2,048 ブロック。
S3 で同じ入力を扱うには、ビルド専用のディスク領域と使用量の予約、
書込み主体の回収、ゲスト側の LinuxCompat 生成物と Kernel 入力の照合が必要になる。

#### rootfs を専用ディスクに書き、次のゲストで読み戻す

通常版は `STORAGEOS_FEATURES=self-host-build-volume`、コンパイラ入りは
`STORAGEOS_FEATURES=self-host-seeded-build-volume` を選ぶ。後者は S2b と同じ
署名検証済みツールチェーンとソース入力を収録し、通常のシェルを起動する。
AArch64/HVF の固定シェル用プロファイルで rootfs の鮮度を検査し、
同じ feature で `build-all` を実行する。実行例は次の通り。

```sh
out/broker/bin/kagiroi-broker --scope self-build-volume --execution-class authority-free-local-diagnostic --timeout-secs 3900 -- out/cargo/debug/xtask --arch aarch64 storage-persist --no-build --scenario build-workspace --artifact-dir "$PWD/out/review/self-build-volume" --timeout 1800
```

出力先には未使用のディレクトリを指定する。runner はゲスト起動前に新規の
raw ディスク全体を予約し、broker が固定した rootfs を入力領域に保存する。
最初のゲストでは StorageOS が別の領域に全バイトを書き、デバイスの FLUSH 後に
内容の SHA-256 を名前付きファイルにコミットする。次のゲストはコミット記録から
期待値を復元し、出力領域を最後まで読み直す。ホストは両起動の ACK 済み KLog2、
名前付きファイルの記録、入力・出力の全バイトを独立に照合する。

2026-11-23 の実測では、各回とも 2,155,876,352 バイトを予約した。

| 入力 | 転送バイト数 | 入力と再起動後の出力の SHA-256 |
| --- | ---: | --- |
| 通常 rootfs | 322,362,880 | `506c846069e7baedbdaab25a3c3790bee3d9b3255ded5a34f92fc2257ece8a2a` |
| 現行ソースとコンパイラを収録した rootfs | 738,917,376 | `eb4a833c969c02d80d173387dc9ecf53eeddaa3107de44b55d29f827d2cb5fa0` |

この転送試験の対象は StorageOS と冷起動後の読戻しまで。LinuxCompat の
`/tmp` からの読書きは次のマウント試験で測定する。S3 の Kernel ビルド、
生成イメージの独立起動、S4 の writer fencing は個別の実行記録を要する。

#### LinuxCompat のファイルを専用ディスクに配置する

`STORAGEOS_FEATURES=self-host-workspace-mount` と
`HELLO_WORLD_FEATURES=self-host-m0b-probe` を選ぶと、M0b の Linux プロセスに
ディスク上の私有 `/tmp` を割り当てる。固定 hello capture が新しいディスクを
排他的に作成し、8 GiB のデータ領域を含む媒体全体を起動前に予約する。
1 回の VM 起動にマウントはひとつ、ファイルの論理容量は計 2 GiB。
LinuxCompat が用意した共有 2 ページを、登録済みの世代と起動元を照合した
DisplayOS が StorageOS に渡す。ファイル名、割当て、読書き、FLUSH は
ユーザー空間で処理する。書込みの結果が不明になった媒体は、その VM を停止するまで
隔離する。正式な成果物としての公開や別世代へのマウント引継ぎは別の操作となる。

2026-11-23 の AArch64/HVF の試験では、通常の M0b の rename、保持 FD の読戻し、
子プロセスの cwd と終了値 23 に加え、同じゲストが 134,217,745 バイトの位置で
書込み・fsync・pread を行った。QEMU の終了後、runner がディスクの 2 ページを
読み直し、ファイルのデータ、先行するゼロ、末尾のゼロを含む 8,192 バイトを
照合した。SHA-256 は `9b463dbd7ece452e96e9208e669a5d5a197c8c91a3f0ed07dae5a243604b7849`。

#### ビルド結果の確定と独立起動

S3 の専用媒体では、読み取り専用 rootfs を作業領域の先頭 inode に割り当てる。
完全ビルドでは、LinuxCompat が制御ページとデータページを StorageOS に明示的に
付与する。StorageOS が追加の15ページの権限とマッピングを確認すると、同じ世代の
連続した完全ページを最大16枚（64 KiB）ずつ一つの要求で読む。穴、切詰められた
ページ、断片化したファイルでは各区間の有効な範囲だけを返す。両端が従来の
1ページで接続した場合も読める。デバイスエラー時はその要求を失敗させる。

イメージを組み立てるゲストは、入力 rootfs を読み取り専用のプライベートマップで
最大8 MiBずつ開き、64 KiBずつ出力とハッシュ計算に渡す。764,485,120バイトの
入力では92回のマップと末尾7,680バイトの通常読取りに対応する。出力の書込み、
ディスクの同期、媒体の再読にはそれぞれの処理時間がかかる。

一時ファイルでビルドを終えたゲストが、結果を `/tmp/.kagiroi-candidate` に
rename して fsync する。StorageOS はページ一覧とデータを同期し、媒体から
全ページを読み直してダイジェストを計算する。確定セクタには入力の識別子、
対象バイト数、ワークスペース世代、データとページ一覧のダイジェストが入る。
同じ inode の close が行う再同期には最初の確定結果を返す。

ゲストの `boot/build-steps.json` には、各子の PID と生成物の SHA-256 に加えて
`invoke_elapsed_ms` を記録する。ゲストの単調時計で、起動準備から子の終了回収と
診断の読取りが戻るまでを測る。Cargo の工程にはその子孫の時間も含む。
工程間のソース照合やイメージ組立て、ホストの起動待ちはこの値の外にある。
以前の記録でこの項目が欠けている場合、その工程の所要時間は未計測として扱う。

2026-11-25 の S3 試行では、`kagiroi_kxps` を構築する rustc（PID 352269）が
引数ファイルの読取りで `EFAULT` を受けた。同じ PID のワークスペース要求 94249 は
読取り応答を保持しており、コピー先のページを準備する排他権の取得で失敗していた。
この試行の `UserAccessBusy` は競合と所有権の不一致を同じ値で表す。
登録済みの応答を返す際は、読み手が残っている場合、コアの取得枠を使用中の場合、
または書き手が取得を閉じている場合に、同じ要求と元の期限を保持する。
次の再開でアドレス空間を再照合する。所有者や世代の不一致、隔離、範囲・権限の
エラーでは応答を拒否する。

GNU 用の生成ツールから OS 本体のビルドに移るときも、Cargo の
`-Zno-embed-metadata` を一定に保つ。固定版の Cargo はこの値を全コンパイル単位の
再構築判定に含める。初回の出力先は空のまま、同一実行で既に構築した
`proc-macro2` などの補助プログラムを Cargo 自身が再利用できる。
[固定版 Cargo の fingerprint 計算](https://github.com/rust-lang/cargo/blob/fe2f314aef06e688a9517da1ac0577bb1854d01f/src/cargo/core/compiler/fingerprint/mod.rs#L1583-L1590)

2026-11-23 の専用媒体試験では、実ゲストの Cargo PID 8201 が生成した
DiagnosticsOS と VMM 終了後に媒体から復元したファイルが、ともに 520,992 バイト、
SHA-256 `59d687837394d40df51f6a005c6d2f730b407a30ad406daca124938daba9cffe`
だった。Task は `Completed`、入力 rootfs は 738,972,672 バイトで、実行後に
専用 RAM の回収を確認した。

OS 生成用の `self-host-s3-probe` は、固定 GNU Rust seed とオフラインの依存、
カーネルと起動サービスのソースを使う。raw のロード領域と、シンボルを含む
ELF のヘッダー・非ロード領域を同じ媒体で受け渡す。
`guest-image-trial --task <Task ディレクトリ> --build-dir <生成記録> --artifact-dir <新規ディレクトリ>`
は、OS ビルド Task の原記録と raw・ELF の内容を再照合してから、専用の
StorageOS ディスクへの保存と次のコールドブートでの読戻しを行う。
サービス ELF の Task を入力に渡した負例は、VM や試行ディレクトリを作る前に
`GUEST_BOOT_IMAGE_NOT_VERIFIED` で拒否された。S3 の完了には実ゲスト製 OS の
正例が必要で、S4 の昇格と復旧、S5 の二世代生成はそれぞれ別の試行で判定する。

2026-11-25 の AArch64/HVF 試行（ソース `7747730aa`、run
`hello-sha256:bbc86d3ed1fc033bd44798f008f1a8aa059def891bdda9d90a8272811be7c35a`）
では、空の出力先から復旧用 OrchestratorOS までの 17 本を構築して KEX に梱包した。
以前、引数ファイルの読取りで停止した `kagiroi_kxps` と `linux_compat` は、
どちらも同一試行の Cargo が新規生成したライブラリを記録した。

続く DisplayOS では、以前 `EINVAL` で起動できなかったビルド補助が、
764 バイトのオプションを含む引数でコンパイルされ、実行された。
Cargo の生成イベントの SHA-256 は `ffcd4c8cc77f9a5248411c3b351538f28552e95a4752f1ce69539fc1788d3700`、
実行イベントは `a8dc172086863fcd381da6cf9cca6719547eea07e1dbe6af262025a763483897`。
DisplayOS 本体では入力ソースを列挙するコンパイラの依存記録までを確認した。
この時点の到達数は全 21 本中 17 本で、OS イメージの確定と独立起動は引き続き S3 の検証対象である。

#### A/B セレクターと保存済みデータ

`guest-boot-selector --state <専用ディレクトリ>` は使い捨て実験の起動先を管理する。
`init` で通常起動と救済用の raw・ELF、試験・昇格・失効を担当する別々の公開鍵を登録する。
`enroll-data` は通常起動のゲストで保存と再起動後の読戻しを行い、その媒体を読み取り専用で保管する。
各試験では保管媒体の複製をゲストに渡す。新たな起動の KLog2 完了イベントで、
元のファイル名と内容のダイジェストを照合する。

`stage` の入力はゲストの OS ビルド Task と確定媒体である。現用 Kernel に結び付く
`request_trial` と、一致する ELF・raw が必要になる。`trial` は起動前に一回限りの
試験承認を消費する。保存・再起動・読戻しと保護データの検査を通過した候補だけが、
別の鍵で署名された `promote` の対象になる。中断を注入する `before-flush` は、
復旧の試験に使う。終了を確認できない writer がいる場合は候補を隔離する。
`recover` は同一試行の終了記録を照合する。`security` は署名済みの失効・
最低セキュリティ世代を適用する。各遷移は checkout の外部公開を伴わないローカル状態に記録する。

2026-11-23 の K0 試験では、保存と読戻しを別の VM で確認した後、さらに二度の起動で
保護データを読み出した。いずれも内容の SHA-256 は
`8d654a78e2145209a1a16e8069c022743ed90819a46ce39f32ddbde56e778576`。
ユーザーデータの保護と署名済み状態遷移には各々の実行記録がある。
ゲスト製候補の試験・昇格・復旧は、その候補の Task と実際の試験系列で判定する。

`approval-request trial` と `approval-request promote` は、現在の段階で
外側の承認者が署名できるメッセージの正確なバイト列（`message_hex`）と
署名欄が空の `unsigned_permit` を返す。試験用と昇格用の承認者は別の鍵を使う。
この照会では台帳も画像選択も変更されない。

2026-11-23 の別の使い捨て試験では、外側の実験用セキュリティ鍵で現用版を失効させた。
現用版と LKG が同じだったため、セレクターは異なる救済用の Kernel を起動した。
保存元の2回と救済側の3回の起動識別子はすべて異なり、救済側の実ファイル読戻しで
`08335d07257d01a643bd83c2b7c001227e1542b805068c8f5cea6cfaa2af1c41`
が一致した。救済状態での昇格用メッセージの要求は拒否された。

#### ローカルのシステム更新と前の版への復帰

対象は AArch64 の開発ゲストである。通常の起動先を A/B で切り替える。
新しい版は次の起動から使う。実行中の EL1 交換は後述の独立した診断である。
旧名の `guest-boot-selector` も同じ台帳と処理を使う。

ビルド済みの checkout で次の関数を使う。各 VM は通常の共有枠を使用する。
`state` はホストの私有領域の新規パスとし、台帳と保管媒体を一緒に保持する。

```sh
state=out/review/local-system-a
kagiroi_update() {
  local evidence
  evidence=$(mktemp -d out/review/system-update.XXXXXXXX) || return 1
  printf '操作結果 %s/result.json\n' "$evidence" >&2
  python3 -I -S scripts/kagiroi_guest_slot.py --wait-secs 1800 -- \
    --scope local-system-update --execution-class authority-free-local-diagnostic \
    --timeout-secs 1200 -- out/cargo/debug/xtask --arch aarch64 \
    system-update --state "$state" --out "$evidence/result.json" "$@"
}
```

同じ引数を繰り返すと、broker が前の実行に合流することがある。
上の関数は操作ごとに新しい `--out` を渡す。コマンドが成功し、その操作の
JSON が取得できた場合だけ結果を使う。出力中に中断した場合は、新しい
`status` で台帳を確認してから次の操作を決める。

初期設定 JSON は `scope`（実験ごとに新しい32バイトの十六進表現）、
`active`、`rescue`、`policy` を持つ。各イメージは `elf_file`、`raw_file` と
`image`（`elf` と `raw` の SHA-256、`epoch`、`data_schema`）を指定する。
`policy` は別々の Ed25519 公開鍵 `trial_key`、`promotion_key`、`security_key`、
最低世代 `floor` と失効した raw の SHA-256 の配列 `revoked` を指定する。
鍵とハッシュは小文字の十六進表現で記す。秘密鍵はゲストや設定に渡さない。

| 操作（`kagiroi_update` に続ける引数） | 確認する内容 |
| --- | --- |
| `init --configuration bootstrap.json` | 異なる現用版と救済版を保管する |
| `enroll-data --artifact-dir out/review/enroll-a` | 現用版の保存と再起動後の読戻しを確認する |
| `stage --task "$task" --build-dir "$build" --security-epoch 2 --data-schema 1` | 現用版が生成した完了済み Task とそのイメージを照合する。数値は候補に合わせる |
| `check` | 台帳、許可されている起動用媒体、候補と保管データを照合する |
| `approval-request trial` → `trial --permit trial.json` | 試験鍵で承認し、候補による保存、再起動、保護データの読戻しを検証する |
| `approval-request promote` → `apply --permit promote.json` | 昇格鍵で承認し、候補と現用版、保管データを再照合して選択を確定する |
| `boot --artifact-dir out/review/after-update-a` | 選択した版で再起動と読戻しを確認する |
| `rollback-request` → `rollback --permit rollback.json` | 昇格鍵で復帰専用の承認を行う。前の版と保管データを照合する |
| `boot --artifact-dir out/review/after-rollback-a` | 復帰した版で同じ保護データを読み出す |

各矢印の前に要求内容を審査し、`message_hex` をデコードしたバイト列に外部で署名する。
`unsigned_permit` の `signature` に署名の十六進表現を入れ、このオブジェクトを
承認ファイルにする。復帰は現在の台帳の末尾と両版に限り有効である。
復帰しても配備番号は進み、失効情報と使用済み承認は維持する。

`status` は台帳を再検証し、次の操作、起動先、復帰の可否を表示する。
候補を破棄する場合は `cancel --expected-head "$ledger_head"` に直近の
`ledger_head` を渡す。試験中と隔離中は取り消せない。中断時は `recover`
で書込み元の終了を確認する。証跡が不足する場合は起動を保留する。
台帳は信頼するホスト上に置く。ホスト全体の過去スナップショット復元への耐性、
実機のブートローダーへの適用、利用中の一般ファイルの移行は対象外である。

2026-12-14 に `c925d15dc` の AArch64 ゲストで、現用版 A が作った B を
試験、適用し、復帰専用の署名で A に戻した。現用版で2回、試験、適用後、
復帰後に各3回、計11回の起動識別子を照合した。保護ファイルの内容は
`d095d9437dbc2eecfe231f4ea581036435bad0f86af922f7f457705667249950`
のまま一致した。試験署名による昇格と復帰署名の再利用は拒否された。
試験専用の鍵を使用した。証跡は `out/review/issue526/system-ab-c/review.json`、
候補の生成記録は `out/review/issue526/update-guest-verified.json` にある。

#### 同一ソースと変更ソースの世代試験

完全なイメージを空の出力領域から作るとき、専用の
`guest-build-volume` と `guest-image-rebuild` は次の有限の時間枠を使う。

| 対象 | 上限 |
| --- | ---: |
| ゲストで起動した一つの子コマンド | 3,500 秒 |
| ゲストの完了待ちと初回に付与する作業領域 | 10,620 秒 |
| 完全イメージの観測 | 10,680 秒 |
| 対応する一回の Task | 10,710 秒 |
| 単独ビルドを監督する broker の実行枠 | 10,800 秒 |

2026-11-25 の 2 GiB 実行（Task `d3c612294c3c`）は 17 本を梱包し、DisplayOS 本体の
依存ファイルを書き出した。その後、同一実行のページフォルト記録に PID 778254、
`UserPageAllocation`、`ENOMEM`、`PhysicalExtentExhausted` が残った。
OS イメージの検証に到達せず、VM は終了して RAM を回収した。

この完全ビルドでは、AArch64 VM の起動引数と専用 RAM ファイルに 8 GiB を指定し、
期待したバイト数を実行記録の `guest_ram_bytes` に残す。独立起動と最小コンパイルは
2 GiB で行う。カーネルは起動時のデバイスツリーで 3〜8 GiB の連続 RAM を確認し、
予約領域と重ならない場合に 2 GiB より上の領域を使う。全 RAM の 1/16 が従来の
ヒープサイズを上回れば、起動時にその分をカーネルヒープとして先に確保し、残りを
ユーザーページに割り当てる。8 GiB 構成のヒープは 512 MiB となる。
同じカーネルで 2 GiB の VM を起動した場合は、その容量内のページを使う。

独立した K1 の起動も行う `guest-image-rebuild` の外側には 11,400 秒を割り当てる。
共有 VM の順番を待つ時間は、実行枠の開始前に別に計測する。
短い世代確認の `guest-image-probe` は750秒の観測枠を使う。

`guest-build-volume` と `guest-image-rebuild` は `--source original|one-process|two-processes`
を受け取る。対象は DiagnosticsOS のプロセス統計の最大件数で、順に 32・1・2 件。
ビルド時に変更できるのは固定宣言だけで、元ソースと変更箇所のダイジェストを記録する。
次世代のビルドには親ゲストが生成したイメージを起動し、その raw 内の rootfs を使う。
各ゲストは短い Rust プログラムも新規コンパイル・実行し、その起動に固有の入力から
計算した出力、コンパイラと子の PID、ELF のダイジェストを返す。

同一ソースの系列では K0 と K1 が `original` を使う。変更系列では K0 が
`one-process`、K1 が `two-processes` を使う。生成した K2 に
`guest-image-probe --task <K2 の元 Task> --build-dir <K2 の生成記録>
--artifact-dir <新規ディレクトリ>` を実行すると、小さい Rust ソースを新規コンパイルし、
そのゲストに固有の入力で ELF を実行する。外側が終了後の媒体から ELF を再取得し、
短い `self-host-s5-probe` Task の出力と照合する。各系列の JSON は `case`（`same_source`
または `changed_source`）、`k0_build`、`k1_build`、`k2_probe` を持ち、各実行に
`task` と `build_dir` を指定する。`guest-image-lineage --experiment <JSON>
--artifact-dir <新規ディレクトリ>` は三つの Task と起動主体、親子のイメージと
ソースを照合した後、K1 と K2 をそれぞれ再起動する。この試験では StorageOS の
保存・再起動後の読戻しに加えて、DisplayOS が受信した2フレームで、DiagnosticsOS
が実際に返した件数を調べる。raw と ELF の一致・不一致を個別に記録する。
違いの理由を調査するため、期待した比較にならなかった場合にも `generations.json`
を残して失敗を返す。昇格の署名と復旧記録は A/B セレクターが保持する。

#### 更新器を次の OS に組み込む実験

**2026年12月14日 引き継ぎ**　次の目標は、Kagiroi を起動したまま、
更新器自身を含む OS 全体を利用者の意思で作り替えられるようにすること。
世代数を固定せず、稼働中の機能を交換し、未保存の入力、通信、アプリの
状態を保ち、異常時に正常版へ戻せることを確かめる。従来の街の24項目も
引き継ぐ。マージ検査は全項目の達成後に行う。

引き継ぎ時の S3 は固定の改良案から第4世代までを選び、別のゲストを起動する。
稼働中の OS 全体を交換する機能は未実証。『10c110fe3』の試行 gen4d では
第3世代が第4世代を生成してビルドした。6課題を各2回正しく修復した合計は
6.244 から 3.506 ミリ秒に短縮したが、逆順は 1.630 から 1.687 ミリ秒に
増えた。系列は不合格で、第4世代での起動と再ビルド一致は未確認。
『fe965bfea』の試行 gen4e は初代のビルド後、第1世代での作業中に
利用者の指示で停止した。
次回は起動・再現性、改善の総時間と人の介入、試行順別の性能を区別して報告する。

**2026年12月14日 追試と新しい受入条件**　#526
では、新しい機能の実装も次の世代を作る理由になる。試験を始める前に
`--objective speed` または `--objective new-feature` を選ぶ。選択を
`plan.json`、各ビルドの入力媒体、生成記録に結び付ける。速度試験で
退行した結果を、後から機能追加に分類し直すことはできない。

引き継ぎ版 `fe965bfea` の `baseline-k4` は、5回の完全ビルドと16回の
保存・読戻し用起動を行い、第4世代が再生成した raw と ELF がそれぞれ
一致した。全体は待機を含め1,393.957秒。最後の6課題を各2回修復した
探索と復旧の合計は初代から順に63.113、27.339、11.360、6.735、3.841
ミリ秒で、両順・両周とも短縮した。実行中に人は介入しなかった。これは
別起動による開発診断で、稼働中の OS 交換と実機の受入は別に確認する。

試験ごとの完全ビルド回数を `--builds` で指定する。最後の1回では親が
生成した版を独立に起動して、同じ機能と実行形式を再現する。N回の
ビルドに対して親の移行前と独立検証時にそれぞれ2(N−1)回起動する。
監督側が使う入力は `case` と実行順の `builds` 配列で、各要素は
`task` と `build_dir`。過去の名前付き記録は読取り用に残す。
一回の指示の予算と、改良案の探索範囲は別に管理する。

全体の所要時間は `trial.json` の `elapsed_ns_including_slots` で確認する。
各ビルドと最後の独立照合では、共有ゲスト枠の待機開始と終了をホストの
単調時計で測る。`slot-k0.json` などと `slot-lineage.json` に実行ごとの
記録を残し、`timing.queue_wait_ns` に待ち時間の合計を記す。再開時には
各記録のハッシュ、実行順、時間の包含関係を照合する。標準入力は閉じ、
この経路からの操作は0回と記録する。外部での操作回数は別に観測する。
未観測の場合は `other_human_interventions_observed` を `null` とする。

| 変更の目的 | 合格に必要な実測 |
| --- | --- |
| 高速化 | 同じ課題で解答・転送量・復旧を照合し、両順・両周で親を上回る。個別の退行も記録する。 |
| 新機能 | 旧版で満たせなかった要求、後継での成功、従来の全成功例の維持、異常時の復帰、後継の再現を照合する。処理時間と追加データ量を記録し、資源上限を守る。 |
| 両方 | 両者を別々に満たす。新機能だけの成功を高速化として数えない。 |

機能追加の最初の課題は更新データの欠損復元である。ゲストは8片の
うち親が復元できない最小の欠損例を見つけ、補助データを作る XOR
命令を探索する。生成前に課題を決め、候補決定後のデータで255通りを
試す。実際に次のビルドで使う起動用ソースの転送では、保持中の断片を
失わずに復元処理を切り替える。壊した補助データで旧版に戻り、正しい
データで1回だけ確定する。検証側は復号処理を使わず、同じ観測になる
異なる入力があるかを数え、補助データと全欠損例の成否を再構成する。
1回の生成・検証・復帰は3秒以内。全欠損例を解いたらこの課題は終了し、
同じ機能に新しい世代番号だけを付けることは認めない。

S3 の初代を準備したクリーンな検査環境で、出力先は毎回新しくする。

```bash
python3 -I -S scripts/kagiroi_guest_updater_trial.py --objective new-feature --builds 3 --artifact-dir out/review/recovery-trial
```

この試験が再現に成功したら、同じソースで次の要求へ進める。

```bash
python3 -I -S scripts/kagiroi_guest_updater_trial.py --objective new-feature --builds 3 --resume-from out/review/recovery-trial --artifact-dir out/review/recovery-next
```

再開する系列は、前回の計画に対応する `series-lineage.json`、実行結果
`trial.json`、独立照合 `series-lineage/generations.json` のダイジェストで
固定する。次の起動前に過去の各区間の課題、Task、起動識別子、保存と
読戻し、raw と ELF の全バイト、後継の再現を初代から再検査する。
合格した最後の再ビルドを実行元にして、
最初の要求から親の健全性試験を行う。照合用の独立起動もこの親を含め、
再開区間では N 回のビルドに 4N 回の確認用起動が加わる。途中で失敗した
区間、目的やソースが異なる区間、記録の抜け・重複は継承しない。
初回は2回の変更と再現が必要である。再開時は検証済みの親も含めて
比較するので、未解決の要求が最後の1件でも `--builds 2` で機能追加と
再現ができる。解決済みの要求を新機能として再び数えることはできない。

#### 試行を開始できる条件

回数に加えて、全体の時間を `--time-limit-secs`、記録領域を
`--artifact-limit-bytes` で指定できる。例えば次の試行は完全ビルドを
3回、全体を1時間、記録用の予算を24 GiBとする。

```bash
python3 -I -S scripts/kagiroi_guest_updater_trial.py --objective new-feature --builds 3 --time-limit-secs 3600 --artifact-limit-bytes 25769803776 --artifact-dir out/review/recovery-limited
```

時間帯を指定する場合は `--window-start` と `--window-end` の両方に
`2026-12-14T08:00:00+09:00` のように時差を含む秒単位の時刻を渡す。
終了時刻は含まない。起動時に時間外ならゲストを予約しない。各処理の
直前に残り時間を計算し、実行枠の待ち時間と broker の制限時間に
振り分ける。処理の終了時と系列の照合後にも再計測する。時間切れ時も
安全な終了と資源回収を行うため、外から見た終了時刻は期限を越えうる。

容量は毎回の処理の前後にこの試行の記録先にある通常ファイルの論理長を
集計する。最後に書く `trial.json` と、別の場所にある共用のビルド出力は
含めない。ゲストの完全ビルドでは8 GiB、最後の照合ではビルド数に
256 MiBを掛けた分を見込む。見込みを確保できなければ処理を開始しない。
実際の出力が予算を超えた場合は次の処理も採用も行わない。処理中の
ファイルシステムへの書込み自体を強制的に制限する機能は持たない。

`trial.json` の `budget` で条件と計測を、`stop_reason` で停止理由を
確認する。時間外、予算不足、課題の枯渇、子の異常終了、検証の不一致、
再現成功を区別する。停止した区間を親にせず、直近の再現済みの区間を
`--resume-from` に指定する。再開時に前の区間の実測、待機と実行の
制限、記録領域の集計、起動と再現の記録をすべて照合する。

#### 完了した試行をゲストの再起動なしで検査する

試行を実行したときと同じコミット、同じソース世代の作業場所で実行する。
次の例では保存した試行の目的を指定する。速度試験には `--objective speed`
を使う。目的が記録と違う場合や、終了していない試行は受け付けない。

```bash
python3 -I -S scripts/kagiroi_guest_updater_trial.py verify --objective new-feature --artifact-dir out/review/recovery-limited
```

Task と起動の対応、ソース、実行時の課題、解答、raw と ELF の実ファイル、
再起動時の読戻し、時間と容量の記録を再度照合する。新機能の試行では
再開前の履歴もさかのぼる。`segments` は試行ごとの内訳で、時間の合計は
試行間の休止期間を含まない。標準入力以外の操作が未観測なら回数は
`null` のままにする。速度試験の `task_regressions` は各ビルドで親より
時間がかかった課題を、両周の合計で報告する。ビルド番号と課題番号は
ともに0から数える。診断結果は標準出力に出る。保存先を試行の外に
すれば、記録領域の使用量を変えずに再度照合できる。

#### 更新を監督するプロセス自身の交代

`guest-build-volume --source swap-supervisor` は、通常の初代とは別の
検査用イメージを作る。同じ入力で旧版と後継版を別のプロセス、別の
作業領域で試す。固定のカウンターを使い、6件の状態と応答の一致を
調べる。後継版は確定済みの手順数を報告する機能も持つ。不一致なら
実際の仕事を始めない。任意のプログラムを隔離する用途には使わない。

本試行は同じ子の手順2で後継版に交代する。手順4で交換先の私有コピーを
1バイト欠けた状態にし、交換拒否と前回の引き継ぎ記録の保持を確認する。
次にコピーを戻し、引き継ぎに失敗する版を起動する。直前の正常版が
自動復帰し、手順6まで進むことを要求する。後継の確定数は4、4、6と
変化する。6件の応答に欠落・重複を許さない。照合側はソース、配備物、
破損版、両方の引き継ぎ状態とプロセス識別子を別に検査する。

`guest-image-trial` で生成物を2回起動し、保存・読戻しを調べる。
開発診断の対象は固定した監督プログラムとカウンターである。任意の
外部副作用、カーネルの交代、実機とリリースはそれぞれ別の実証を要する。

#### 補助データも失われる更新

データだけの欠損をすべて解いたら、次の要求を選べる。試験の開始前に
`--include-repair-loss` を指定した場合に限り、補助データまで同時に
失う転送を扱う。追加要求を指定しなければ、従来どおり全255通りで止まる。

```bash
python3 -I -S scripts/kagiroi_guest_updater_trial.py --objective new-feature --include-repair-loss --builds 11 --artifact-dir out/review/joint-loss
```

この例ではデータ復元を8回、補助データも失う場合の復元を2回追加し、
最後に再現する。再開にも同じ指定を使える。入力48の `extend-recovery` は
データだけの欠損を全件解決した親からのみ使える。

異なる二つの入力で内容が変わるデータ片と補助片をすべて失うと、親には
どちらを受け取ったか判別できない。ゲストはそのような最小の欠損を求め、
新たな補助片で両者を区別できる手順を生成する。検証器は入力の差から
符号語を組み立て、全255通りの同時欠損について残る曖昧さを独立に
照合する。従来の255通りの復元、破損時の復帰、実際の転送、再現も必須。
追加の補助片には転送コストがかかる。回数を増やしても高速化の証明には
ならない。世代番号には上限を設けず、試験ごとのビルド数、実行時間、
記録と転送の容量を守れる範囲で続ける。

機能追加では `evolve-features`（入力32）から始め、最後の
`replay-features`（入力33）には検証済みの親を必須とする。速度系列
とは混在できない。ゲストの処理主体は `decoded.driver`、起動した
ルートは `spawned_pid` とディスク読戻しの `root_pid` で照合する。
生成物の昇格、配布、外部への送信は行わない。

S3 の `guest-build-volume` と `guest-image-rebuild` には
`--source evolve-updater` がある。初代は固定のオフライン入力を使う。
起動元にある `kagiroi-codex-peer` の実装を読み、コマンドライン機能や
外部 AI との通信を開始せず、更新用の関数だけを実行する。
作業用の Git 接続先は含めない。初代の起動前には、ソース一覧を含む
入力の鮮度を照合する。監督プログラムの変更も一覧に含まれる。

1. S3 用の通常の手順で初代を用意する。確認には `check compat-rootfs` を使い、
   古い場合は表示された引数で生成してから `build-all` を実行する。
   `guest-build-volume --source evolve-updater --artifact-dir <初代の新規記録先>`
   で最初のゲストが次の OS を作る。
2. `guest-image-rebuild --source evolve-updater --task <親の完了した Task>
   --build-dir <親が生成した記録> --artifact-dir <新規記録先>`
   で、親の成果物の保存・再起動・読戻しを確認してから、生成された
   カーネルとその中の起動入力を使って次の OS を作る。次の版が選ばれたら
   この手順を繰り返し、最後の実装でもう一度同じ OS を作る。
   各回の成果物は新規記録先の `child-build` と、対応する
   `self-host-s3-image-tasks` にある。初代に渡したホストのファイルへ戻さない。
3. 上の世代試験の形式で `case` を `updater_evolution` にする。
   3回の完全ビルドなら最後は `k2_probe`、4回なら `k2_build` と `k3_probe`、
   5回なら `k2_build`、`k3_build`、`k4_probe` を渡す。短い確認プログラムだけでは代用できない。`guest-image-lineage` は
   親子の実行形式、別々の起動と課題、元のソース、生成したコード、最終版の
   再ビルドを照合し、さらに各世代の出力をそれぞれ2回起動する。

改良できるのは、更新候補を選ぶプログラムのコンパイル結果の再利用と、
試行コードの再利用・共通部分の分割・転送量の計算である。実装を選んだ後で、
起動に固有の入力と候補のダイジェストから6ファイルの一時コピーに破損を作る。
元のソースの破損や、受け取った任意のプログラムの実行は行わない。
4通りの転送と破損時の復帰を1課題3秒の同じ予算で試す。正解と転送量は
`scripts/kagiroi_guest_evolution.py` が外側で再構成し、起動引数は
署名された KEX とその元の ELF の両方から照合する。両方の実行順と両周で
短縮を確認し、個別の退行も記録に残す。測定時間に起動や OS のビルドは含めない。

第1世代は転送候補を調べるプログラムに別の工夫も加えられる。
zlib の前後の6バイトと、DEFLATE の最大一致長258バイト、長さと距離の
各符号に必要なビットから、圧縮後の長さに保守的な下限を置く。
[圧縮形式の外枠](https://www.rfc-editor.org/rfc/rfc1950.html)と
[ブロックの形式](https://www.rfc-editor.org/rfc/rfc1951.html)を使う。
差分がこの下限以下なら、残る候補が転送費用で勝てないと判定できる。
判定を使わない全探索でも各回の結果を照合する。

差分探索には標準の Python 実装に加え、ゲスト内で Rust の通常版、
Portable SIMD 版、AArch64 の手書き命令版をコンパイルする。
選択前にはバイナリデータ、異なる長さ、ベクトル境界を含む262組を照合する。
練習用データの両順で親と基本方式を上回った候補から選び、未知の6課題は
その後に生成する。追加比較では採用されなかった方式でも同じ破損を直し、
合計時間と最初の差分走査時間を分けて記録する。ライブラリの生成時間、
OS のビルド時間と起動時間は修復時間に含めない。

2026年12月13日の AArch64 仮想マシンでは、初代が選んだ再利用の仕組みを
第1世代が継承し、次に下限判定と Rust Portable SIMD を選んだ。
第2世代で作り直した起動イメージと ELF はそれぞれ親の出力と一致した。
最後の起動で同じ課題を解いた各世代の結果を示す。

| 実行した更新器 | 正解 | 転送量 | 順方向 | 逆方向 | 探索と復旧の合計 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 初代 | 12/12 | 4,432 B | 32.544 ms | 31.789 ms | 64.333 ms |
| 第1世代 | 12/12 | 4,432 B | 16.229 ms | 9.928 ms | 26.157 ms |
| 第2世代 | 12/12 | 4,432 B | 6.551 ms | 3.716 ms | 10.267 ms |

この起動では各課題の2試行の合計も全6課題で短縮した。
別に記録した5方式の比較は3回のビルドでそれぞれ違う6課題を2巡した値である。
練習と本試験の結果から、追加比較の順位を予測できるとは限らない。

| 方式 | 最初の差分走査の合計 | 探索と復旧の合計 |
| --- | ---: | ---: |
| Python で全探索 | 803.790 µs | 65.257 ms |
| Python で下限を判定 | 753.496 µs | 32.396 ms |
| 下限判定と Rust の整数演算 | 140.787 µs | 31.354 ms |
| 下限判定と Rust Portable SIMD | 103.625 µs | 31.221 ms |
| 下限判定と ARM 命令 | 104.204 µs | 30.260 ms |

下限判定で36試行のうち12回の圧縮を省いた。共有ライブラリの生成には
各回239、265、269ミリ秒かかった。わずかな走査時間の差だけを理由に
ビルドの費用を正当化しない。倍率は上の限定した修復試験にのみ適用する。
Web 表示用の値は `web/dawn-wasm/native/export-self-build.py` が
世代の記録、ゲストが保存した台帳、再起動後の読戻しから作る。

先行する別の実行で、OrchestratorOS のビルド補助プログラムと
`kagiroi-guest-rustc` の起動前にそれぞれ `ESTALE` が発生した。
起因箇所は未確定である。両方の失敗を記録に残している。
この試験に実機への恒久反映、署名による昇格、リリース判定は含めない。

#### 第2世代が圧縮の候補をさらに絞る

第2世代は差分走査の方式を引き継ぎ、辞書なし圧縮を省く条件を生成できる。
差分と辞書付き圧縮を先に試す。残りの方式が最良の転送量を下回れない場合に
限り、その2方式を省く。同量なら先に試した方式を採る。復元と破損時の
復旧は省略しない。

辞書を使わない DEFLATE の出力で、初めて現れる連続3バイトの種類を考える。
1バイトを直接出力すると、そこを末尾とする新しい並びは高々1種類である。
過去の出力を複製するときは高々2種類である。複製の3バイト目以降を
末尾とする並びは、複製元と重なっても、同じ距離だけ前に必ず現れている。
それぞれの命令は最低1ビットと2ビットを要し、非圧縮ブロックは1バイトごとに
8ビットを使う。Rust では3バイト列を 65,536 ビットの表に写す。立ったビットが
`n` 個なら、zlib 形式では少なくとも `6 + ceil(n / 8)` バイトを要する。
衝突はこの下限を小さくする方向にしか働かない。外側では別の実装で表を
再計算し、全方式の圧縮結果、採点、実際に試した候補数も毎回確認する。

#### 第3世代から起動用コードを引き継ぐ

第3世代は、更新器を読み込む際に転送関数の前後を分けてコンパイルし、
その2つを再利用する実装を生成できる。候補の評価ごとに新しい環境を用意し、
選ばれた版を全体として実行する。固定したソースの投影とダイジェストは最大
4方式分を保持できる。転送データ、修復の結果、実行環境は再利用しない。
第4世代を選んだ場合、同じ入力で第3世代と第4世代の両方が省いた圧縮の回数と
起動時から再利用したコードの数も照合する。試行順の片方でも短縮できない
場合は不合格にする。改良案は固定の生成器の範囲に限られる。

同じソースで上記の S3 初代を準備した後、既定では5回の完全ビルドを一度の指示で
試せる。共有 VM 枠を使う Mac のクリーンな checkout から、存在しない
出力先を指定する。親ディレクトリはあらかじめ用意する。

```bash
python3 -I -S scripts/kagiroi_guest_updater_trial.py --artifact-dir out/review/updater-trial
```

第5世代の速度候補は、起動時に実行した転送関数と、最大4方式分の
固定ソースを再利用する。再現まで試す場合は `--objective speed --builds 6`
を指定する。最後の回でさらに次の候補が選ばれた場合は
`build_budget_exhausted`、予定より早く候補がなくなれば
`no_successor`、速度の退行は `performance_regression` として止める。

各段階は共有枠と checkout の broker を通す。親から受け取れるのは、今回の
Task と起動イメージに結び付いた検査済みの候補だけである。候補が選ばれない、
親と一致しない、どちらかの順や周回で短縮できない場合は先に進まない。
実行物の昇格や配布は行わない。試験の所要時間は `trial.json` に順番待ちを
含めて記録する。各世代の調査結果は `k0.json` から `k4.json`、独立起動と
再ビルドの判定は `series-lineage/generations.json` で確認する。
Web へ表示する場合は記録の親にこの出力先、実験名に `series` を渡す。
試験用のカーネルを起動した回数は、5回のビルド、4回の次世代移行前に各2回、
系列の検証で各世代の出力を2回ずつ、合わせて21回になる。過去に成功した
起動を別の判定にも使い回さない。Web 表示にもすべての起動識別子と
各試行の保存、読戻し、終了の記録を照合した集計だけを使う。

先行試験の第3世代への移行前に、2回目の起動がシェルの準備後に止まった。
初回出力の記録にはプロセス統計がなく、保存の指示も送信されなかった。
補助記録では DisplayOS による計測用の共有ページの割当てが拒否された。
旧経路で拒否へ変換された内部要因の特定には至っていない。この系列は不合格の
まま残した。同じイメージで別途2回起動した再検査では保存と読戻しが通った。
AArch64 の DisplayOS は既存の5ページを一つのトランザクションで割り当て、
競合時だけ上限4回まで試す。権限の拒否や解釈できない結果では停止する。

#### S3生成ツールの部分計測

`guest-build-volume --codegen-only --artifact-dir <新規ディレクトリ>` は S3 の
同じ署名済みコンパイラとオフライン依存を使い、空の私有 target から
`kagiroi_guest_codegen` を1ジョブで構築して実行する。通常の S3 用 K0 と
`HELLO_WORLD_FEATURES=self-host-s3-probe`、`STORAGEOS_FEATURES=self-host-image-volume`
を使う。K0 はこの診断選択に対応する版を準備する。通常のゲスト枠から
checkout の broker を通して `out/cargo/debug/xtask --arch aarch64` の後に
上記のコマンドを指定する。診断 VM は 4 vCPU、2 GiB、上限 1,200 秒を使う。

`initial-export-capture.json` の `capture.milestones.codegen_diagnostic_result.decoded`
に子の PID と guest 単調時計の `cargo_invoke_ms`、`generator_invoke_ms` が入る。
生成した7ファイルは guest の入力台帳と照合し、全バイトを専用ディスクから
VM 終了後に取り出して checkout の生成済みソースと照合する。同じ Cargo 実行の
標準 `--timings` レポートを同じ封印済みファイルから `cargo-timing.html` に取り出す。
Mac の各反復では `round-N/target/cargo-timings/cargo-timing.html` と比較できる。
この診断はイメージのビルド Task を作成しない。

初回にマクロのバイナリを取り込んでいない構成では、読み取り専用の入力に
`s3_codegen_macro.json` の期待値を事前に置く。署名対象の補助プログラムと
Cargo.lock の組、パッケージ、出力名と長さを確認する。空の target に
Cargo が新しく作った `serde_derive` の全バイトを SHA-256 で照合し、
`K237GEN4` の受け手も期待値と1ジョブを独立に確認する。期待値の作成は
同じ固定コンパイラの独立したビルドで再現を確認して行う。失敗時の一致しない
出力を次の期待値として登録しない。

既に `guest-proc-macro-seed` で読み取り専用の依存を取り込んだ構成では
従来の経路を使う。元の Task と実体を検証し、Cargo が作ったライブラリを
保管済みのバイナリと比較する。この構成では2ジョブを使える。
どちらの経路も7件の出力を全バイト照合する。共有マップの部分解除、
記述子を閉じた後の同期、元の名前で作り直したファイルの分離も起動中に試す。

Mac 側の対照は、同じ rootfs からワークスペース・vendor・プローブを取り出し、
空の target を測定ごとに作る。checkout の broker を通して
`python3 -I -S scripts/kagiroi_self_host_codegen_control.py --rootfs dist/compat/rootfs.cpio --artifact-dir <新規ディレクトリ>`
を実行する。`measurement.json` には3回の Cargo 実時間、生成結果と
入力の SHA-256、Darwin 用コンパイラ探索パスへの変更が入る。

#### S3 部分計測の実績（2026-11-26）

AArch64 HVFの4 vCPU・2 GiBで、修正済みの終了処理（`e0001b18`）を使い、空のtargetから
Cargoのコード生成を実行した。署名済みseedのSHA-256は
`7e5a001dfc11761b` で始まる。Macは同じseedからの独立した3回を測定した。

| 計測区間 | AArch64ゲスト | Apple Silicon / Darwin | 観測 |
| --- | ---: | ---: | --- |
| Cargoコード生成、64単元 | 186.803秒 | 20.709、21.648、25.243秒 | ゲストはMac中央値の8.63倍。7生成物すべてが各回でバイト一致 |
| 上記のABI単元 | 40.68秒 | 中央値4.93秒 | 単元名・バージョン・target・featuresを照合 |
| 上記のserde_derive単元 | 11.73秒 | 中央値1.48秒 | 各Cargo timingの同一単元 |

以前のゲスト対照は463.808秒と523.712秒。同じ7ファイル（合計7,664バイト）と生成ツールELFのSHA-256を
確認した。以前の対照と修正版ではseed内の36パスが変わっており、両者の時間差には複数の変更が含まれる。
失敗した統合試行ではCargoが101、build scriptのコンパイラが133で終了した。生存スレッド集合の再照合は、
終了状態を二度作らずに、先に終了した兄弟を対象から外す。

ゲスト内で動かす構築ツール2本に限り、ABIを最適化レベル0でコンパイルした。
OSイメージの各単元には従来のプロファイルを使う。署名済みseed
`817e83eaba62f313` と上記seedのソース台帳は各2,368パスで、変更は構築手順3パスだった。

| 同じ64単元の測定 | 基準ゲスト | ABI設定変更後のゲスト | 変更後のseedを使ったMac |
| --- | ---: | ---: | ---: |
| Cargo全体 | 186.803秒 | 174.235秒 | 15.226、13.233、13.512秒 |
| ABI単元 | 40.68秒 | 21.79秒 | 2.05、2.06、2.03秒 |

各ゲストを1回ずつ測定し、ABI単元で18.89秒、Cargo全体で12.568秒の短縮を観測した。
変更後のゲストは同じseedのMac中央値の12.90倍かかった。7生成ファイルの内容は両ゲスト・Macの
3試行ですべて一致した。Macの独立した静的検査でも、同じAArch64 ELFから両方のABI設定で
作成した署名済みKEXがバイト一致した。部分試験の記録は `guest-comparison.json` と
`mac-parity.json` にある。

| カーネルの部分計測 | 基準 | 変更後 | 条件 |
| --- | ---: | ---: | --- |
| 保留された起床PIDが1件の照合 | 4.333 µs | 1.646 µs | S1a実ゲスト。独立して切り出せた456件・260件の中央値。走査は4,096枠から64枠 |
| 64 MiB常駐領域の先頭64 KiB解放 | 5.687 ms | 1.234 ms | 各3回の中央値 |
| 同じ領域の中央64 KiB解放 | 5.636 ms | 0.745 ms | 各3回の中央値 |
| 同じ領域の末寄り64 KiB解放 | 5.645 ms | 0.104 ms | 各3回の中央値 |
| 同じ領域の中央32 MiB解放 | 28.717 ms | 28.713 ms | 各3回の中央値 |

起床処理の変更は`af772695`、範囲解放の2段階は`88580bbb`と`73f2cabb`。
各行は独立した部分試験である。Cargoについては`codegen-comparison.json`と`mac-parity.json`、
起床は`wake-comparison.json`、解放は`three-arm-comparison.json`に入力・試行・実行識別子と照合結果を記録した。

#### 4件の公開マージ後の部分計測

`06e2e982` の通常プロファイルで、空のCargo targetから生成器を1ジョブで構築して
実行した。ゲスト143.222秒、同じseedによるMacの3回は14.596、11.862、11.665秒。
両者の64単元と7ファイルは一致した。この生成器に限ってCargoを2ジョブにすると、
ゲストは114.620秒となった。GNUゲストで一方の子を意図的に失敗させ、再試行と
両方の子・4本のFDの回収も照合した。

| 個別に測った処理 | 変更前 | 変更後 | 実ゲストで確認した範囲 |
| --- | ---: | ---: | --- |
| 64 MiB常駐領域から中央32 MiBを解放 | 28.713 ms | 14.847 ms | 全36条件の残存・解放ページを照合 |
| 不変ファイルの4.15 MBを4 KiB刻みに順・逆方向へ読む | 23.386 / 23.465 ms | 8.500 / 7.267 ms | 疎な64ページ刻み16点は0.333→0.415 ms |
| forkが登録する仮想アドレスの重複照合 | 7.296 ms | 14.54 µs | 同じCargo親の7回、7,483〜7,533項目の同じjournalを旧新交互に測定した中央値 |

コード生成、ファイル読み込み、部分解放、fork照合はそれぞれ別の測定である。
forkは3つの生成ELF、2ジョブのCargoは7生成ファイルの内容を照合した。

#### S6 / #92 の速度比較（2026-11-25）

`agentworkspaceos_broker` を空の出力先から `aarch64-unknown-none` に構築した。
実ゲストの実行識別子は `hello-sha256:10557e1a26a786e7a98f968de8220277b43020e2c59456f827e5f68305c9a496`。
Mac 側でも、このゲストに封入した 2,159 ファイル（Cargo.lock と生成済み 7 ファイルを
含む）を照合した。ソースツリーのダイジェストは
`1d10cb6031d61a6e26d475adedf282b60e34223ff06f74d7af07fe87af6523fd`。
Cargo は 1 ジョブ、コンパイラとリンカーは各 1 スレッドで実行した。

| 実行環境 | 時間 | 計測した区間 |
| --- | ---: | --- |
| Kagiroi / AArch64 HVF | 23 分 10.779 秒 | ゲストが Cargo（PID 12297）の起動を開始して終了値を回収するまで |
| macOS / Apple Silicon | 38.622 秒 | ホストの broker 起動から終了まで。Cargo 自身の報告は 33.10 秒 |

この計測区間でゲストの所要時間は Mac 側の 36.0 倍だった。Mac は同じコンパイラの
リビジョン `366a1b93e` の Darwin 版を用いた。依存パッチの参照先をマウント先に合わせ、
外部プローブ 10 ファイルのコンパイラ配置先を Mac 側に置き換えた。ゲストは GNU 版の
コンパイラと登録済み proc-macro を使った。

ホストの UART 保存は独立して測定した。Task `d3c612294c3c` の記録の先頭 2 MiB を
5 バイトに区切り、APFS 上の 2 ファイルへの追記と同期を旧・新・新・旧の順で実行した。
8 出力すべての SHA-256 が入力と一致した。個別書込みから 32 KiB と 10 ms を使う
バッファリングに変更すると、2 ファイルへの書込みは 838,862 回から 130 回に、
保存にかかる時間の中央値は 1,093.675 ms から 18.830 ms になった。

同じ実ゲストで、固定 rootfs の先頭 8 MiB を通常の読み取り、読み取り専用 mmap、
mmap、通常の読み取りの順に処理した。4 回とも SHA-256 は
`d9e138069b89ab30f8a0d87a5327795a8b05b25fa2f58771938cd435d04bcd9b`。
通常の平均は 14.103 秒、mmap の平均は 3.420 秒で、読み取りは 4.12 倍速かった。
Task `c43053a7f1f4` の起動・回収を含む診断は 60.28 秒だった。

物理メモリの台帳は、アドレスと台帳番号の両方が連続するページを一つの範囲にまとめる。
Mac 上で旧版と新版の実装を同じコンパイラの最適化レベル 2 で比較した。
物理順を入れ替えた 64 個の範囲に 32,768 ページを発行し、16,384 回の照会すべてで
割当て番号が一致した。4 回のうち初回を除く中央値を示す。

| 測定した処理 | 旧実装 | 範囲索引あり |
| --- | ---: | ---: |
| 4 KiB ページ 32,768 枚を個別に発行 | 261.136 ms | 0.384 ms |
| 物理アドレスから所有者を 16,384 回照会 | 117.702 ms | 0.162 ms |

完全なサイクルの目標は、空の出力からの実ゲストビルドと K1 の独立起動を 10〜20 分で
終えること。K0 の準備、共有 VM の順番待ち、ゲストのビルド、独立起動をそれぞれ計り、
一連の経過時間も記録する。
