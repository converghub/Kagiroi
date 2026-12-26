---
doc_id: PLAN-OBSERVATION-TIMELINE-V1-20261024
type: design
status: draft
title: Kagiroiの全出力を1つのrun単位timelineとして記録し、1つのviewerで見る観測経路
version: 2026-12-25.9
owner:
  - proof
  - xtask
  - kernel
  - displayos
  - diagnosticsos
source_of_truth: docs
applies_to:
  - abi/src/klog2.rs
  - abi/src/log.rs
  - libraryOS/common/src/trace/klog2.rs
  - libraryOS/common/src/artifact_stream.rs
  - libraryOS/common/src/log_ring.rs
  - libraryOS/displayos/src/trace/klog2.rs
  - libraryOS/networkos/src/trace.rs
  - libraryOS/diagnosticsos/src/lib.rs
  - kernel/src/log/arch/aarch64.rs
  - kernel/src/log/console_input.rs
  - libraryOS/linux_libos/src/image/console.rs
  - kernel/src/log/diagnostic_budget.rs
  - kernel/src/drivers/log/mod.rs
  - kernel/src/arch/aarch64/irq.rs
  - crates/kagiroi_artifact_stream_host/src/reader.rs
  - crates/kagiroi_artifact_stream_host/src/stop_verdict.rs
  - xtask/src/cmd/klog2.rs
  - xtask/src/cmd/logs.rs
  - xtask/src/cmd/observe.rs
  - xtask/src/cmd/observe_failure.rs
  - libraryOS/linux_libos/src/refusal.rs
  - libraryOS/linux_libos/src/refusal_ledger.rs
  - libraryOS/linux_libos/src/image/refusal.rs
  - xtask/src/qemu/run_parts/mac_graphics_capture.rs
  - tools/kagiroi_broker/**
  - docs/specs/klog2_binary_trace_v1.md
  - docs/specs/artifact_transport_v1.md
related_tests:
  - xtask/src/cmd/klog2_tests.rs
  - xtask/src/cmd/observe_tests.rs
  - xtask/src/cmd/observe_failure_tests.rs
  - crates/kagiroi_artifact_stream_host/src/stop_verdict.rs
  - libraryOS/common/src/trace/klog2.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: pending
replaced_by: null
generated_from: null
acceptance_eligible: false
release_proof: false
direct_merge: false
---
# 観測 timeline V1 設計案（改訂 9）

## 0. 要約

Kagiroi の 1 回の run は、Kernel の文字 log、Kernel の構造化 witness、libOS の KLog2 event、libOS の文字 log、Linux process の stdout と stderr、host の flight と gate、診断の結論という少なくとも 7 系統の出力を、3 つの時間軸と 5 種の識別子で別々に残している。本書は、これらを 1 つの envelope `kagiroi.obs.v1` で表し、共通 protocol（XChan2 artifact stream）で運び、共通 store の上の run 単位 view として記録し、1 つの viewer `xtask observe` で読む観測経路を設計案として固定する。serial は boot と最後の panic 行だけに落とす。

本書は設計案であり、実装・受入・release proof を主張しない。timeline の artifact は `role=diagnostic_fallback`、`acceptance_eligible=false`、`release_proof=false` を固定し、acceptance や release proof の判定を置き換えない。改訂 2 は初版への読み取りレビュー（§10）を反映し、stdio の出力元情報、時刻の扱い、停止時の完全性の 3 点を現行実装に合わせて修正した。改訂 3 は `t_origin` の規則の適用範囲を補った。改訂 4 は Phase 1〜4 を実装に落とす前に固定する契約（§5.1）を追加した。改訂 5 は host event の `t_origin` と console 配送の一致条件の記述を本文全体で揃えた。改訂 6 は Phase 0 viewer の統合と既知の制限を記録し、Phase 1 の詳細設計を別文書に分けた。

## 1. 動機

### 1.1 停止のたびに record を足す反復が終わらない

2026-10 の GTK 候補 R100〜R162 では、停止や hang のたびに新しい first-only record、新しい Site、新しい decoder、新しい preflight を足し、次の candidate で再び別の欠けに当たった。原因の一つは「何が起きたか」を 1 箇所で時系列に読めないことである。停止記録 V1（`docs/plans/unified-stop-record-v1-20261024.md`）は停止の瞬間を説明できるようにしたが、停止に至るまでの数秒の出来事は依然として serial、KLog2、stdout ring、host の receipt に分かれている。統合で解消できるのは観測の分散と突き合わせの手間であり、未計測の状態遷移を復元できるわけではない。必要な structured event の追加は本書の後も続く。

### 1.2 同じ run を 7 系統が別々に記録している

| 系統 | 出どころ | 今の見方 |
| --- | --- | --- |
| Kernel の文字 log | `serial_println!` 17 定義、`[TAG]` 79 種、UART。IRQ 内には `writeln!(UartWriter, …)` と `uart_puts` の直接出力もある | `serial.log`、`serial.fifo-*.log` |
| Kernel の構造化 witness | `KAGIROI_*` static 24 種、停止記録 V1 | host が pause 後に RAM を読み `out/review/<run>/canonical/*.json` |
| libOS の構造化 event | KLog2 ring。producer ごとに ring を持ち、event class ごとに overflow policy が違う。DisplayOS と NetworkOS の producer wrapper に同名 34 関数 | XChan2 artifact stream で host へ |
| libOS の文字 log | service ごとの `serial_println!`、`kagiroi.trace_event.v1` writer 3 本、SLOG 2 本、`StorageLogBuilder` 2 本 | serial と service ごとの file |
| Linux process の stdout と stderr | stdout ring（owner の libOS）か UART fallback | 画面の console か serial への溢れ |
| host の flight と gate | broker receipt、`json!` 10,477 箇所の verdict | `out/run/build-broker/` の flight dir 11,000 件超 |
| 診断の結論 | `StopVerdictV1`、各 gate の report | run ごとの directory に点在 |

時間軸は guest の counter、host の wall clock、broker の lease epoch の 3 つ。識別子は run_sha256、source_generation、pid、sink id、flight id の 5 種で、相互の対応表は人が作っている。

### 1.3 agent が主体の開発では「1 つの入口」が前提になる

Autogenesis と複数 agent の開発では、agent が run の結果を読んで次の変更を決める。入口が 7 つあると、agent は serial を grep して貼り、必要な record を推測で足す。入口が 1 つで、取得済み・欠落・不明が明示されていれば、agent は欠けを「機構の穴」か「未計測」かに分けて扱える。統一 primitive（`docs/plans/unified-primitives-inventory-v1-20261024.md`）の観測経路と判定 envelope、broker 再設計（`docs/plans/build-broker-rust-redesign-v1-20261024.md`）の evidence ledger は、使う側から見ればこの 1 つの入口に合流する。

### 1.4 Linux process の出力は、出力元の情報が ring に入る前に失われる

- stdout と stderr はどちらも `write_stdout_routed(pid, buf, count)` に渡される。この関数に fd 引数は無い。
- stdout ring の record は 4 byte の長さと payload bytes だけで、PID、fd、発生時刻、record sequence を持たない。したがって `write(1, "A")` と `write(2, "B")` が同じ sink に入った後、consumer が `.out.log` と `.err.log` を正確に分けることはできず、consumer が付ける時刻は元の write 時刻ではなく読み出し時刻になる。
- write の投入単位は 4,096 byte だが、ring の record payload 上限は `STDOUT_RING_MAX_RECORD_PAYLOAD_BYTES_V2 = 2048` byte である。ring が空でも 2,048 byte を超える record は拒否され、1 回の write の先頭が UART、残りが ring という分裂が起こりうる。
- UART に落ちた分は 1 回の write につき 4,096 byte で打ち切り、処理した byte 数を返す。短い戻り値自体は Linux の `write()` が許す部分書込みであり、受理した byte が後から消えることとは別である。本書はこの 2 つを分けて扱う。

## 2. 目的と非目的

目的:

1. 1 run のすべての出力を、同じ `run_id` と producer instance ごとの `seq` で並ぶ 1 つの timeline として記録する。
2. 記録を 1 つの viewer で読み、producer、class、pid、fd で絞れるようにする。発生時刻が分かる record は発生時刻順に、分からない record は source 内の順序を保って並べる。
3. 停止状態の説明、収集範囲の充足、配送の完了を分けて timeline 自身が示す。
4. 停止時は停止記録 V1 の verdict と wait-for graph が同じ画面に出る。
5. Linux の stdio について、受理した byte、未受理の byte、観測用 copy の欠落、record 上限による分割を別々の契約にし、どれも黙って起きないようにする。
6. serial を boot と最後の panic 行だけに落とし、application の byte と Kernel の診断を分離する。

非目的:

- acceptance や release proof の判定を変えない。timeline は diagnostic fallback である。
- KLog2 と artifact stream の wire format を置き換えない。envelope はそれらを包む。既存 KLog2 の producer ごとの ring と class ごとの overflow policy は維持する。
- Kernel に policy や retry を足さない。Kernel が持つのは ring の保護、capability の真正性、owner と generation の鮮度、資源の多重化、そして出力元を失わない framing だけである。
- 未計測の状態遷移を timeline から復元すると主張しない。

## 3. 設計

### 3.1 envelope `kagiroi.obs.v1`

| field | 内容 |
| --- | --- |
| `run_id` | run の識別子。既存の run_sha256 と source_generation を含む |
| `stream` | stream と producer instance の識別子。表示名とは別に、動的に登録・終了する producer を一意に識別する |
| `producer` | 表示名。`Kernel`、`DisplayOS`、`NetworkOS`、`DiagnosticsOS`、`OrchestratorOS`、`App{pid}`、`Linux{pid,fd}`、`Host{flight_id}` |
| `class` | KLog2 の `EventClass`（Proof、Diagnostic、Perf、Emergency）。overflow policy に束縛された既存の分類をそのまま持つ |
| `kind` | 外側の内容分類。`boot`、`event`、`stdio`、`stop`、`progress`、`gate`、`host`。`class` とは独立 |
| `seq` | producer instance ごとの単調増加。欠番は loss |
| `t_origin` | 発生時刻。入力形式を問わず、出所と clock domain を確認できる発生時刻がある record に設定する。無ければ `unknown` |
| `t_host_observed` | host が観測した wall clock。発生時刻ではない |
| `payload` | typed record（KLog2 event、stop record、gate verdict）か bytes（stdio） |
| `dropped` | producer instance が報告する累積 drop 数 |
| `digest` | payload の sha256 |

時刻の扱いは次で固定する。KLog2 V1 の `timestamp_delta` は producer 内の順序であり時刻ではない。V2 の `event_seq` と `monotonic_counter_delta` は分離されているが、clock provider が無い場合は後者が 0 になる。`t_origin` は、入力形式を問わず、出所と clock domain を確認できる発生時刻に設定する。KLog2 のヘッダーから取得する場合は有効な clock を伴う V2 を使い、V1 の `timestamp_delta` は順序として扱う。停止記録 V1 のように counter、counter kind、周波数を record 自身が公開する形式は、その値から設定する。host event に出所を確認できる発生時刻があれば、host clock domain の `t_origin` として保持する。`t_host_observed` は収集時刻として区別する。guest との対応点は、異なる clock domain 間の近似的な対応付けにだけ使い、`t_origin` を設定する条件にはしない。発生時刻を取得できなければ `unknown` とし、source 内の順序を保持する。boot handoff、pause snapshot、artifact ACK の対応点は guest と host の時刻を近似的に結ぶが、元の event に存在しない発生時刻を復元しない。表示上の並びを因果順序の証明に使わない。

### 3.2 transport は共通 protocol 1 つ

- 「transport を 1 つにする」とは、XChan2 artifact stream の共通 protocol を使うという意味である。KLog2 の producer ごとの ring、Proof / Emergency / Diagnostic / Perf の overflow policy、各 producer の容量はそのまま残す。stdio の大量出力が停止診断や proof の record を押し出さないよう、stdio は専用 stream と容量と backpressure を持つ。
- **stdio の source framing**: 出力元の識別、stdout と stderr の区別、順序、時刻の有無は、情報が存在する地点、つまり Kernel の write 経路で保持する。stdout ring V2 の「長さ + payload」では足りないため、record ごとに pid、fd、seq、時刻の有無を持つ framing（ring の V3 か、pid と fd ごとの sink binding）を Phase 1 で定義する。収集方針（誰が読み、どこへ流すか）は DiagnosticsOS に置く。
- **stdio の byte 契約**: 受理した byte は保持と配送の責任を producer が持つ。未受理の byte は short write、適切な条件での `EAGAIN`、blocking 時の wakeup で扱う。観測用 copy の欠落は失われた範囲（seq と byte 数）を記録する。record 上限を超える write は上限内で分割し順序を維持する。UART fallback と 4,096 byte 打ち切りは削除する。
- Linux の stdio は owner の libOS（既定で DiagnosticsOS）が ring から読んで `linux.stdio.v1`（pid、fd、seq、t_origin か unknown、bytes、dropped）として流し、DisplayOS の console も同じ record を購読して描く。通常時は双方が消費した record の identity（stream、seq）と payload が一致する。console の遅延や停止時は、console に配送できなかった record が明示した欠落範囲で説明され、host 側の受理済み byte の保持と配送は妨げられない（§5.1）。
- 停止記録と progress slot は pause 時の snapshot として `stop` と `progress` の kind で入る。通常の logging が止まっていても、停止と progress の snapshot は独立に回収できる。
- Kernel の `[LINUX]` 系の文字 log は KLog2 `Diagnostic` class へ移し、UART には boot と最後の panic 行だけを残す。`serial.log` は `boot` kind として journal に取り込む。

### 3.3 journal

- host は artifact stream reader、broker の flight event、gate verdict を共通 store（broker 再設計の evidence ledger、checkout ごとの append-only journal と content-addressed blob store）に書き、その上に run 単位の論理 view を置く。`out/review/<run>/canonical/*.json` と `guest-terminal.json` はこの view からの射影になる。
- journal は raw artifact、source identity、receipt、role を保持する。正規化した observation record は診断用の射影であり、strict verifier は原本と current invocation context を検証する。
- 既存 ArtifactStream の束縛（run と boot の identity、stream、producer generation、RAM backend generation、immutable な原本、外部から与えられる current invocation context）は保存先を変えても落とさない。
- 原本の blob と、それを再発見できる journal commit の永続化を済ませてから ACK を公開し、guest cursor を解放する。retention は daemon が非同期に行う。

### 3.4 viewer `xtask observe`

```text
xtask observe --run <run_id|path> [--follow]
              [--producer <name>] [--kind <kind>] [--class <class>] [--pid <n>] [--fd 1|2]
              [--since <t_origin>] [--until <t_origin>]
              [--format text|json|jsonl] [--export-stdio <dir>]
xtask observe --run <path> --failures [--pid <n>] [--format text|json|jsonl]
```

- `text` は 1 行 1 record。producer、kind、`t_origin` か `unknown` を固定幅で前置し、stdio の bytes は改行と制御文字を escape して注釈付きで出す。raw の byte は `--export-stdio` だけが書く。
- `--export-stdio` は pid と fd ごとに `stdio/<pid>.out.log` と `.err.log` に受理した byte だけを書き、欠落と分割の位置は sidecar `stdio/<pid>.gaps.json` に分ける。
- `--follow` は broker 再設計の daemon socket から event を受けて tail する。遅れて到着した event は到着順に追記し、`t_origin` と `seq` を印として出す。並べ直しは snapshot 表示だけで行う。
- 停止があれば `StopVerdictV1`、各 core の分類、wait-for graph を timeline の末尾に出す。
- 先頭に §3.5 の 3 つの判定を producer instance ごとの理由付きで出す。
- `--failures` は timeline ではなく、断られた要求の記録を読む表示。互換層が書く `libos-refusals.bin`（`libraryOS/linux_libos/src/refusal.rs`）と、カーネルの `image-replacement-timing.bin` の `KXRE` 欄を読む。観測できたこと、まだ特定できないこと、次に一つ試すことを、元の記録のパス、ダイジェスト、位置と一緒に出す。スキーマは `kagiroi.obs.failures.v1`。使い方は `docs/ops/runbooks/build-and-run-runbook.md` の「断られた要求を記録からたどる」にある。

### 3.5 完全性

完全性は 3 つに分け、それぞれ独立に報告する。

| 判定 | 確認すること |
| --- | --- |
| `stop_coverage` | pause 時点の各 core、停止理由、待ち関係を説明できるか。停止記録 V1 の `coverage` と同じ |
| `capture_coverage` | 宣言した収集範囲について、producer instance ごとに取得済み、欠落、不明を説明できるか |
| `transport_closure` | producer の終了（`end` record）、ACK、guest cursor の advance まで完了したか |

- 期待する producer の集合は、run の manifest と動的な producer 登録・終了情報から作る。最初の record を出す前に停止した producer は record の seq からは検出できないため、この集合で検出する。
- producer が panic や hang で止まった場合、`end` は出ない。host は `end` を代作せず、不明な末尾を complete にしない。停止状態の説明が完全で履歴の末尾は不明、という結果をそのまま表す。
- 旧形式の data（Phase 0 の KLog2 V1、`end` の無い既存 ring、clock 不在の record）に由来する不足は、期待される `partial` として表示し、phase failure にしない。phase failure にするのは、新形式の producer が契約した record を出さなかった場合だけである。
- secret は journal に入れない。capability token、MAC、`KAGIROI_REMOTE_OPS_TOKEN_FILE` の内容は producer 側で redaction し、sink id、owner、generation だけを残す。

## 4. 置換（Pre-Maturity policy）

| 現行 | 扱い |
| --- | --- |
| `serial_println!` 17 定義と `[TAG]` 79 種、IRQ 内の `writeln!(UartWriter, …)` と `uart_puts` | macro 1 つ。Kernel は boot と panic 行だけ UART、他は KLog2 `Diagnostic`。直接 UART writer も棚卸しの対象 |
| `kagiroi.trace_event.v1` writer 3 本、SLOG emitter 2 本、`StorageLogBuilder` 2 本 | 削除。KLog2 record へ |
| DisplayOS と NetworkOS の同名 producer 34 関数、DiagnosticsOS の 3 つ目 | `libos_common` の producer 1 つ |
| stdout ring V2 の「長さ + payload」framing と fd を持たない `write_stdout_routed` | pid、fd、seq、時刻の有無を持つ framing へ |
| stdout ring の UART fallback と 4,096 byte 打ち切り | 削除。受理、未受理、観測 loss、分割の 4 契約へ |
| task ごとに違う ring 容量 | stdio 専用 stream の既定容量と backpressure を DiagnosticsOS の owner 契約で 1 つに |
| `out/review/<run>/canonical/*.json`、`guest-terminal.json` | journal の run view からの射影。schema は維持し、writer を 1 つに |
| flight ごとの evidence directory | broker 再設計の journal に統合 |

削除は現行 caller 0、replacement 実装済み、negative guard、rollback anchor が揃った項目から行う。互換 shim と dual-read は作らない。

## 5. 段階と確認

各 phase は native test、format-check、両 production bin、inventory と docs を通し、guest を要する phase は既存 fixed GTK 導線で新 source 1 run / retry 0 とする。

| 段階 | 実施内容 | 次へ進むための確認 |
| --- | --- | --- |
| 0 viewer | 既存 data（`serial.log`、KLog2 render、RAM snapshot の stdout ring、停止記録）を `kagiroi.obs.v1` に正規化して 1 本の timeline に並べる `xtask observe` を実装。guest と libOS は触らない。時刻、出力元、終了状態が不明なものは不明のまま表示する | fixed GTK の run を 1 本の timeline で読め、3 つの判定が producer 単位で出る。旧形式由来の不足が `partial` として説明される |
| 1 stdio | Kernel の write 経路で source framing を定義し、受理・未受理・観測 loss・分割の 4 契約を実装。UART fallback を削除。owner を DiagnosticsOS に寄せ `linux.stdio.v1` を専用 stream で流す。DisplayOS console は同 record を購読 | 通常時は console と `--export-stdio` が消費した record の identity と payload が一致する。console の遅延や停止時は未配送 record が欠落範囲で説明され、host 側の受理済み byte の保持と配送が妨げられない。受理した byte が欠けず、未受理と loss が記録される |
| 2 Kernel diag | Kernel producer の契約を先に固定する。事前確保領域への有限時間の publication、複数 core と同一 core の再入、満杯時の loss 記録、通常 logging 停止時も stop と progress の snapshot を回収できること。その上で `[LINUX]` 系の文字 log と IRQ 内の直接 UART 出力を KLog2 `Diagnostic` へ移し、serial は boot と panic 行のみ | `serial.log` が boot と panic 行だけになり、IRQ 内 publication が待たない |
| 3 journal と follow | broker 再設計の共通 store に合流し、run 単位 view と `--follow` を socket 経由に。原本、identity、永続化後 ACK を移行不変条件にする | canonical json が view の射影として再生成でき、ACK が永続化後にだけ出る |
| 4 削除 | §4 の現行経路を削除し、inventory rule で新規 writer を禁止 | baseline 0 |

### 5.1 Phase 1〜4 の詳細設計で固定する契約

Phase 0 は上の表のまま進める。Phase 1〜3 は、本節の契約をそれぞれの詳細設計で閉じてから実装に入る。

**Phase 1 stdio（最優先）**

1. 投入結果の分類。現行の `try_push_for_pid` と `try_push_sink` は、ring 満杯、route や generation の無効、owner の不在や終了中、memory access の準備失敗、record 長や header の不正を、いずれも `false` で返す。UART fallback を削除すると、この区別が待機の可否を決める。結果を `Accepted`、`Full`、`Unavailable`（owner 不在、終了中、route 失効、generation 不一致）、`Invalid`（長さや header の不正）に分け、待てるのは `Full` だけとする。
2. 待機と起床。fd、route、非 blocking 属性の取得と、write と待機を分離する。現行の `FdKind::Std` 経路は `with_state_mut`（`PROC_STATE` の lock）の closure 内から `write_stdout_routed` を呼ぶため、ここへ blocking を足すと lock を保持したまま待つ。待機中は Linux state の lock、sink の lock、短期の操作 guard を保持しない。空きの発生、route の失効、owner の終了で待機者を起こし、復帰時に generation を再検証して `Unavailable` なら `EIO` か `EPIPE` 相当で返す。非 blocking なら `Full` を `EAGAIN` にする。
3. byte の保持責任の移転。source ring の consumer は 1 つとする。DiagnosticsOS は record の保持責任を引き受けた後にだけ source cursor を進める。現行の drain は callback を実行してから cursor を進め、callback は配送失敗を返せないため、そのまま転用すると下流が満杯でも上流を解放する。host 配送と console 配送はそれぞれの進捗を持ち、record は host への配送完了まで保持する。console は best-effort とし、console が遅い場合は console 側の欠落として counter と欠落範囲に記録し、host 配送を止めない。一致の確認は、両者が消費した record の identity（stream、seq）と payload の比較で行い、console 側の欠落は明示した範囲として許容する。
4. 既存の専用 sink。DisplayOS 専用の `OutputCapture` のように owner を固定した sink は、個別に「専用 owner を維持して共通 envelope へ転送する」か「capability、終了、reset の責任を DiagnosticsOS へ移す」かを決める。既定 sink の差替えだけではこれらの責任は移らない。
5. 確認 case。満杯、owner の終了、route の失効、複製した fd（`dup` 後の 2 本の fd から同じ sink）、下流の片方だけの停止。通常出力の一致に加えてこれらを fixture にする。

**Phase 2 Kernel diag**

1. 整形と digest の配置。KLog2 の hot path 契約（`format!`、`String` と `Vec` の allocation、hash、global lock、IO を行わない）に従い、Kernel は event と site の ID と固定形式の値だけを記録し、文言化と envelope の digest 計算は collector 側で行う。文字列を整形してから ring へ copy する実装は不可。
2. 再入時の slot 所有。既存 writer は reserve、payload 書込み、commit（Release fence）の順である。同一 core で record 書込み中に IRQ や例外が入った場合に、割込み抑止で区間を守るか、再入専用 slot を使うかを選び、未 commit 領域の扱い（放棄して loss に数える、など）を決める。
3. 有効化条件。各 core の memory mapping と ring 初期化の完了に結びつける。現行の停止 primitive が `normal_memory_ready()` の前に記録用 atomic を避けているのと同じ保証を、通常 trace にも適用する。
4. 確認 case。serial 行数の減少に加え、record 書込み途中の再入、collector の停止、ring 満杯、secondary core の起動、logger 停止中の panic。いずれも待ち続けず、記録できなかった場合に loss か `partial` が残ること。

**Phase 3 journal と follow**

1. 開始条件。broker 再設計の Phase 3（daemon）と Phase 4（evidence ledger）に依存する。観測 Phase 3 は「共通 store の append、durable commit、読み出し、購読の契約が実装され検証済み」を開始条件とし、Phase 1 と 2 は既存 collector の保存と ACK の経路で先行する。
2. 障害後の再開。blob は保存できたが journal 行が書込み途中、journal commit は永続化したが ACK 前に host が停止、ACK 後の再接続で同じ frame を再受信、の 3 境界を閉じる。既存 ArtifactStream の規則（同じ frame と同じ digest の再送は冪等、同じ frame に異なる digest は無効化）を journal に引き継ぐ。
3. 重複排除の分離。blob の重複排除と event の重複排除を分ける。同じ `OK
` を別の seq で 2 回出した場合、blob は共有できても event は 2 件である。payload digest だけで event をまとめない。
4. `--follow` の再開点。購読は journal の commit cursor から始め、再接続も同じ cursor から行う。保持期限で範囲が消えていた場合は失われた範囲を明示して `partial` にする。snapshot を読み終えてから購読を始める間の event を取りこぼさない。
5. 確認 case。書込み途中の停止、commit 直後かつ ACK 前の停止、再送、follow の再接続、retention との競合。

**Phase 4 削除**

- 削除条件は §4 のとおり、現行 caller 0、replacement 実装済み、negative guard、rollback anchor が揃った項目から行う。
- `baseline 0` は削除対象の旧 writer と旧経路が 0 という意味で管理する。必要な producer、boot と panic の UART 出力、原本を読む strict verifier までなくす目標にしない。
- 移行表に「旧経路、現行 consumer、置換先、確認結果」を対応させ、項目ごとに判断する。

## 6. 範囲・境界・停止条件

- effect_class=`observation_timeline_design`、authorization_mode=`design_proposal_pending_user_approval`、rollback anchor=`fb200ae3e`。
- Exokernel 境界: Kernel 側の変更は、stdio の source framing、UART fallback の削除、文字 log の KLog2 化、producer の実行条件の 4 点で、policy、retry、fallback を足さない。収集方針は DiagnosticsOS に置く。
- Proof Boundary: timeline は diagnostic fallback であり、acceptance と release proof は従来の strict verifier が原本と current invocation context で判定する。UI state、screenshot、serial text、agent self-report を timeline に入れても proof には昇格しない。
- 停止条件: typed block、新 crash や hang、両 production bin の compile 失敗、新形式 producer の契約違反が出た場合は当該 phase を止め、一次 artifact と理由を共有する。旧形式由来の `partial` は停止条件にしない。

## 7. リスクと未決

- 時刻: KLog2 由来の record で `t_origin` を持てるのは V2 かつ clock 有りに限られ、Phase 0 では KLog2 の多くの record が `unknown` になる。停止記録や host event は自前の時刻情報を持つ。viewer は `unknown` を隠さず、source 内順序だけを保証する。
- 量: stdio を全部流すと量が増える。stdio 専用 stream の容量と backpressure を既定で決め、drop は counter と欠落範囲で示す。
- Kernel producer: IRQ 内の呼出が存在し、既存 common `KlogRing` は single-producer writer、DisplayOS の wrapper は Mutex で直列化している。Kernel producer は Mutex を転用せず、§5 の Phase 2 の契約を満たす実装を別に設計する。
- 既存 consumer: `out/review/<run>/canonical/*.json` と `guest-terminal.json` を読む xtask の code は、view の射影への切替で schema version を上げる。
- Phase 0 の viewer は snapshot 時点の ring しか読めないため、run 中に上書きされた stdio は欠ける。`capture_coverage` で `partial` として示す。
- 本書の件数は grep の概算で、Phase 0 の inventory で確定する。

## 8. 完了条件と rollback

- 完了: fixed GTK の run で `stop_coverage` と `capture_coverage` と `transport_closure` がすべて complete、停止を含む run で `stop_coverage` が complete かつ `capture_coverage` と `transport_closure` が理由付きで報告され、§4 の現行経路が削除され、inventory rule で新規 writer が禁止された時点。
- rollback: 一次情報で回帰を確認した場合だけ、`docs/ops/runbooks/rollback-runbook.md` に従い phase 単位で `git revert` する。削除した経路の復活は revert によってのみ行い、並存はさせない。

## 9. 関連文書

- `docs/plans/unified-stop-record-v1-20261024.md`（停止と progress の record、`UNEXPLAINED_STOP`）
- `docs/plans/unified-primitives-inventory-v1-20261024.md`（観測経路、出力、判定の primitive と inventory rule）
- `docs/plans/build-broker-rust-redesign-v1-20261024.md`（evidence ledger、daemon socket、`GateVerdictV1`）
- `docs/specs/klog2_binary_trace_v1.md`、`docs/specs/artifact_transport_v1.md`（現行の wire）
- `docs/ops/runbooks/workflow-gates.md`（gate matrix）
- `docs/plans/observation-timeline-phase1-stdio-v1-20261024.md`（Phase 1 stdio の詳細設計。§5.1 の Phase 1 契約 1〜5 を code に基づいて閉じる）

## 10. 改訂履歴

- 2026-10-24 初版。
- 2026-10-24 改訂 2: 読み取りレビュー（build と guest 実行なし）を反映。stdio の出力元情報が ring に入る前に失われること（fd を持たない `write_stdout_routed`、長さ + payload だけの record、write 投入単位と record 上限の不一致）を §1.4 と §3.2 に反映し、受理・未受理・観測 loss・分割の 4 契約に分けた。完全性を `stop_coverage`、`capture_coverage`、`transport_closure` に分け、`end` の代作禁止と旧形式由来の `partial` を明記した。`t_origin` を有効な clock がある record に限定し、KLog2 V1 の `timestamp_delta` を時刻として使わないことを固定した。Kernel producer の IRQ・再入・容量条件を Phase 2 の前提にし、IRQ 内の直接 UART 出力を棚卸しに含めた。journal は共通 store の上の run view とし、既存 ArtifactStream の identity 束縛と永続化後 ACK を移行不変条件にした。EventClass と kind を分離し、text 表示と raw export を分けた。レビューの根拠は code 上で再確認した。
- 2026-10-24 改訂 5: 追加レビューを反映。host event の `t_origin` を host clock domain の発生時刻として保持し、guest との対応点を設定条件にしないと §3.1 で揃えた。console を best-effort とした §5.1 に合わせ、§3.2 と Phase 1 の確認条件を「通常時は identity と payload が一致、遅延時は欠落範囲で説明され host 配送は妨げられない」に限定した。
- 2026-10-24 改訂 4: 後続 phase の実装前条件に関するレビューを反映。§5.1 に Phase 1 の投入結果分類・待機と起床・保持責任の移転・専用 sink の扱い、Phase 2 の整形と digest の配置・再入時の slot 所有・有効化条件、Phase 3 の開始条件・障害後の再開・重複排除の分離・follow の再開点、Phase 4 の baseline の意味を追加した。根拠は `with_state_mut` 下の write 呼出、`try_push_sink` の false 条件、KLog2 spec の Hot Path 禁止事項、`KlogRing` の reserve と commit、停止 primitive の `normal_memory_ready()` を code で確認した。
- 2026-10-24 改訂 3: 追加レビューを反映。`t_origin` の「V2 かつ clock 有りに限る」規則は KLog2 のヘッダーから時刻を取る場合に限定し、停止記録 V1（`abi/src/stop_record.rs` の counter、counter kind、周波数）や host event のように出所と clock domain を確認できる発生時刻を持つ record は形式を問わず設定できると明記した（§3.1、§7）。
- 2026-10-25 改訂 6: Phase 0 viewer（`xtask observe`）を 68098b6b1 で統合した。既知の制限は 3 点ある。capture が stdout ring の snapshot を保存しないため、実 run の stdio は partial になる。verdict の symbol 解決には `--kernel-elf` の指定が要る。`--follow` は Phase 3 で扱う。`applies_to` と `related_tests` に `xtask/src/cmd/observe.rs` と `xtask/src/cmd/observe_tests.rs` を加え、Phase 1 stdio の詳細設計を `docs/plans/observation-timeline-phase1-stdio-v1-20261024.md` に分けた。
- 2026-10-25 改訂 7: §11 に進捗節を追加し、Phase と Phase 1 の段ごとに状態、共有ブランチの commit、残作業、依存を記した。本文の契約は変えていない。
- 2026-12-25 改訂 8: §3.4 に `--failures` を加えた。保存済みの拒否記録から、断られた要求とその段階を読む。timeline の契約は変えていない。
- 2026-12-25 改訂 9: 互換層が、失敗したシステムコールと断った段階を1行で書くようにした。timeline の経路は使わない。stdio の輪は長さと中身だけを運び、V3 の書き手はまだ無く、KLog2 と `KXRE` 欄はカーネルだけが書けるため、プログラムの環境変数で指定されたファイルへ足す。`--failures` は今の OS が書く記録だけを読む形に縮め、`--compare` をやめた。

## 11. 進捗（2026-10-25 時点）

2026-10-25 時点の開発ブランチの git log と code で確認できた事実だけを書く。commit ID は公開前の履歴のもので、このリポジトリには無い。状態は `完了`、`進行中`、`未着手`、`待ち`（依存が解けるまで着手しない）の 4 値とする。完了の証跡は各 merge commit の本文にある。本節は受入や release proof を主張しない。

| 項目 | 状態 | commit | 証跡 / 残作業 | 依存 |
| --- | --- | --- | --- | --- |
| Phase 0 viewer（`xtask observe`） | 完了 | merge `68098b6b1`（本体 `d33b1dccf`） | 証跡は merge commit 本文。既知の制限は 3 点ある（§10 改訂 6）。capture が stdout ring の snapshot を保存しないため実 run の stdio は partial になる。verdict の symbol 解決には `--kernel-elf` が要る。`--follow` は Phase 3 で扱う | なし |
| Phase 1 stdio（全体） | 進行中 | 下の行 | 詳細設計と段 0 は完了し、段 1〜4 が残る。段ごとの詳細は `docs/plans/observation-timeline-phase1-stdio-v1-20261024.md` §11 | 下の行 |
| Phase 1 詳細設計 | 完了 | merge `b3919f8d3`（本体 `619daea5c`） | §5.1 の Phase 1 契約 1〜5 を code に基づいて閉じた。読み取りだけで行い、build と guest の実行はしていない（同文書 §10） | なし |
| Phase 1 段 0（ring V3 の ABI と observe の V3 decoder） | 完了 | merge `f883fe06e`（本体 `8a8c5b4de`） | 証跡は merge commit 本文。実装で確定した差分は同文書 §11 | なし |
| Phase 1 段 1〜2（Kernel の push と Linux の write 経路） | 待ち | ― | 同文書 §5.2 の段 1 と段 2 | A5（`docs/plans/execution-set-retirement-v1-2026-07-12.md` の A5。別セッションの clone / exit_group 作業）の共有ブランチへの merge |
| Phase 1 段 3（DiagnosticsOS の収集） | 待ち | ― | 同文書 §5.2 の段 3 | 同文書 §7 の U1〜U4 と U9 の確定 |
| Phase 1 段 4（専用 sink と viewer の一致確認） | 未着手 | ― | 同文書 §5.2 の段 4 | 段 3 |
| Phase 2 Kernel diag | 未着手 | ― | §5.1 の Phase 2 契約を詳細設計で閉じてから実装する | Phase 2 の詳細設計 |
| Phase 3 journal と follow | 待ち | ― | §5.1 の Phase 3 契約。`--follow` もここで扱う | build broker 再設計の Phase 3（daemon）と Phase 4（evidence ledger）。どちらも未着手（同設計 §12） |
| Phase 4 削除 | 未着手 | ― | §4 の現行経路の削除と、inventory rule による新規 writer の禁止 | §4 の削除条件（replacement の実装済みなど） |
