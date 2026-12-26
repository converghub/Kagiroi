---
doc_id: PLAN-INPUT-PATH-UNIFICATION-V1-20261110
type: implementation-plan
status: in-progress
version: v1
title: 標準 build の入力経路の一本化（IOMMU 経由の PCI 入力）と検査専用構成の削減
owner:
  - orchestratoros
  - diagnosticsos
  - displayos
  - xtask
source_of_truth: code-tests-and-structured-runtime-artifacts
applies_to:
  - libraryOS/orchestratoros/src/iommu_bootstrap.rs
  - libraryOS/orchestratoros/src/iommu_bootstrap/endpoint_witness.rs
  - libraryOS/orchestratoros/src/iommu_bootstrap/endpoint_receiver_queue.rs
  - libraryOS/orchestratoros/src/iommu_bootstrap/endpoint_receiver_refusal.rs
  - libraryOS/orchestratoros/src/iommu_bootstrap/endpoint_mmio_view.rs
  - libraryOS/orchestratoros/src/bootinfo_lite/capability_delivery.rs
  - libraryOS/orchestratoros/src/iommu_bootstrap/input_target.rs
  - libraryOS/orchestratoros/src/iommu_bootstrap/input_lifecycle.rs
  - libraryOS/diagnosticsos/src/input_receiver.rs
  - libraryOS/diagnosticsos/src/input_bootstrap_export.rs
  - libraryOS/displayos/src/drivers/input/virtio_input/bound_input_evidence.rs
  - libraryOS/displayos/src/drivers/input/virtio_input/bound_input_no_observer.rs
  - libraryOS/displayos/src/drivers/input/virtio_input/bound_input_init.rs
  - libraryOS/displayos/src/drivers/input/virtio_input/bound_input_retirement.rs
  - libraryOS/displayos/src/runtime/tasks/tls_power_surface.rs
  - crates/kagiroi_artifact_stream_host/src/shell_keyboard_input.rs
  - xtask/src/qemu/run_parts/fixed_key_input.rs
  - libraryOS/displayos/src/shell/line_editor_observation.rs
  - libraryOS/displayos/src/shell/line_editor_projection.rs
  - libraryOS/displayos/src/drivers/input/virtio_input/input_path_observation.rs
  - abi/src/klog2.rs
  - libraryOS/displayos/src/trace/klog2.rs
  - crates/kagiroi_artifact_stream_host/src/reader.rs
  - libraryOS/displayos/src/trace/klog2/snapshot_freeze_request.rs
  - libraryOS/displayos/src/shell/pointer_observation.rs
  - libraryOS/displayos/src/ui/terminal/input.rs
related_tests:
  - libraryOS/orchestratoros/src/iommu_bootstrap/endpoint_receiver_refusal.rs
  - libraryOS/orchestratoros/src/iommu_bootstrap.rs
  - libraryOS/orchestratoros/src/bootinfo_lite/capability_delivery.rs
  - libraryOS/orchestratoros/src/spawn_server/native_bootstrap.rs
  - libraryOS/orchestratoros/src/iommu_bootstrap/input_target_tests.rs
  - libraryOS/diagnosticsos/src/input_bootstrap_export.rs
  - crates/kagiroi_artifact_stream_host/src/shell_keyboard_input_tests.rs
  - xtask/src/qemu/run_parts/fixed_key_input.rs
  - libraryOS/displayos/tests/shell_input_batch_contract_tests.rs
  - libraryOS/displayos/tests/bound_input_retirement_tests.rs
  - libraryOS/displayos/tests/initial_export_adapter_tests.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: pending-local-diagnostic
replaced_by: null
generated_from: null
---
# 目的と原則

Issue #132（実 guest の DisplayOS shell へキーを届ける入力経路）の対象である。
標準 build の入力経路を一本化し、検査はその同じ経路を外から確かめる構造にする。

原則は次の一文である。

> 正当なデバイスの付与と有効化が成立すれば、通常入力は動く。検査のための feature、
> 観測ページ、host の ACK を、通常入力の成立条件にしない。

範囲外は、Kernel の入力解釈の拡張、IOMMU を通さない MMIO 入力を DisplayOS へ戻すこと、
serial による key の代用、execution class と broker grammar の変更である。本変更に Kernel の
差分は無い。

# 変更前の構造（master `ee2b28b6c`）

IOMMU 経由の PCI keyboard には、検査用 build の一回きりの経路しか無かった。

| 場所 | 変更前 |
| --- | --- |
| OrchestratorOS | IOMMU の有効化を確定する手順は `input-bootstrap-export` が無いと即 return し、Display の生成が `InputActivationUnavailable` で止まった |
| OrchestratorOS | feature なしでは Root 自身が device MMIO と queue を準備する別経路が走った。実 guest では `SelfMmio(Unknown)` で隔離状態になり、成立していなかった |
| DiagnosticsOS | 有効化の相手役（receiver）の開始合図を、host が export の最初の 2 chunk を ACK した後にしか出さなかった |
| OrchestratorOS | BootInfo の proposal 4 種が、export 要求付きの image を拒否した。入力の binding と Display の export を同時に持てなかった |
| OrchestratorOS | 観測用 witness の公開に失敗すると、有効化の結果も失敗になった。witness は入力 2 + GPU 1 の 3 binding を前提にする |
| OrchestratorOS | receiver の lease で、Kernel が効果の前に返す拒否（PROJECT の `-EBUSY`、UNPROJECT の `UNPROJECT_DEFERRED_READERS_ACTIVE`）を致命的失敗にした |

最後の行は、検査用 build では開始が host ACK の後になるため表に出にくかった。標準 build では
receiver が起動直後に動くので、初回の実行で両方とも観測した（下の「一次診断」）。

# 変更後の構造

- **有効化は 1 経路**：発見した PCI 入力は、どの build でも receiver の lease を通す手順
  （`endpoint_witness.rs` の step 0〜23）で有効化する。Root 自身の MMIO 経路（`input_self_mmio.rs`、
  `prepare_self_mmio_with`、`prepare_queues_with`、`service_input_lifecycle` の部分経路）は削除した。
- **receiver は観測に依存しない**：DiagnosticsOS の `input_receiver.rs` が、command page を
  渡された時点で session を告げ、毎ループ 1 command を実行する。export がある build では、
  export の Kernel 発行 identity を session に使う。無い build では grant の generation と
  capability digest を使う。
- **結果と観測の分離**：`endpoint_witness.rs` は手順の結果（`outcome`）と witness の公開（`observed`）を
  分ける。Display へ binding を渡せるかは `activation_readiness`（手順の結果、通常 DMA の完了、
  Kernel の commit）だけで決まる。
- **効果前の拒否**：`endpoint_receiver_refusal.rs` が、exact な 2 status だけを「効果なしの拒否」と
  分類する。該当 step は pending に戻り、lease owner の既存の budget（90 秒）の内側で同じ要求を
  出し直す。journal の該当 entry は取り下げる。budget を過ぎれば、その拒否が step の失敗になる。
  即時再試行、retry 上限の追加、期限の緩和は無い。
- **export の共存**：proposal は export 要求を引き継ぐ（`reserved_with_proposal`）。標準 build の
  Display は、入力の binding と自分の KLog2 export と log を同時に持つ。
- **`input-bootstrap-export` の意味**：「観測用の export を DiagnosticsOS に渡す」だけに狭まった。
  有効化はこの feature に依存しない。

## 停止も 1 経路（観測 session に依存しない）

機器の停止は driver の通常の終了処理（`shutdown_bound_input_exact`）であり、検査の終了処理ではない。
shell の `poweroff` は、機器の reset、bus master off、IRQ の返却、DMA の unmap、親への停止要求を
この順に行い、親の完了通知を Kernel の event で観測してから process を終える。

- **DisplayOS の検査 actor は session の間だけ働く**：session は、観測側の challenge に最初の record で
  答えたときに開く。session の外では、bound 機器の event は通常入力であり、actor は捕捉も失敗扱いも
  しない（変更前は、標準 build の最初の key で actor が `Unknown` に落ちていた）。session が開かない
  まま driver が停止すると、actor は `Unobserved` で閉じる。以後は何も公開せず、process exit を
  止めない。停止の時点で challenge が待っていた場合は、既存の失敗 record で session を閉じる。
- **親の retirement は session が無ければ停止要求だけで進む**：OrchestratorOS の target window は、
  開いた session の Stopped record の host ACK を retirement より前に順序付ける。子が何も公開して
  いない（producer の sequence が 0）場合は順序付ける session が無いので、Kernel の event で観測した
  停止要求だけで binding の撤回、projection の retirement、controller の retirement へ進む。
  要求を観測した時点で sequence が 0 でなければ fail-closed で隔離する。session がある場合の検査
  （Stopped の内容、challenge、binding digest、address incarnation、ACK と消費）は変えていない。
- **停止の結果は構造化事象で出る**：DisplayOS は停止の観測を、既存の KLog2 `AppEffectObserved` 1 件で
  報告する（`bound_input_retirement.rs` の `BoundInputRetirementReportV1`）。host の検査は同じ bit 割り当てを
  独立に decode する。共通 library の公開面は増やしていない。内容は、機器ごとの reset 確認・queue 停止・
  bus master off、IRQ line の返却、DMA 登録の解除、親の完了通知の観測である。ABI の event ID は
  増やしていない。報告の後、reader が chunk を ACK するのを最長 2 秒だけ待つ。reader が居なければ
  2 秒で抜けるので、host の ACK は exit の条件ではない。

# 検査：固定の shell keyboard program

`xtask run --initial-export-capture-dir <dir> --initial-export-keyboard-probe` は、既存の
Display export の capture に、標準の PCI 入力一式を足して固定 program を打鍵する。
詳細は [workflow-gates.md](../ops/runbooks/workflow-gates.md#fixed-shell-keyboard-capture) を参照する。

| step | 打鍵 | 完了条件（次の `ShellCommandParsed`） | 示すこと |
| --- | --- | --- | --- |
| k1 | `echo kbd1` Enter | `echo kbd1` | 文字入力 |
| k2 | `zzzz` Ctrl-U `echo kbd2` Enter | `echo kbd2` | 制御キー |
| k3 | `echo ` Shift を押したまま `kbd` 離して `3` Enter | `echo KBD3` | modifier の押下と解放 |
| k4 | `echo kb4x` Backspace Left `d` Enter | `echo kbd4` | 編集と拡張キー |
| k5 | `poweroff` Enter | `poweroff` と、その後の完全な停止報告 | 機器の停止と親の完了 |

k5 の停止報告は、effect `0x494e0001`、status `0x3ff`（10 個の観測がすべて成立）、親 pid 1、
IRQ line 1〜2 本を要求する。1 bit でも欠けた報告、blocked の報告、`poweroff` より前の報告、
2 回目の報告は fail-closed で止まる。この報告は guest の停止経路が観測した内容であり、host 側の
独立した観測ではない。

key event は合計 118 個で、旧来の検査窓の上限 9 個を超える。各 step は、前 step の確認事象を
載せた chunk が durable・host ACK・guest 消費済みになった後だけ送る。期待と違う行、step の無い
dispatch、dispatch 番号の飛び、producer 違い、loss は fail-closed で止まる。

`ShellCommandParsed` が示すのは、行が期待どおりの内容で shell の parser に届いたことだけである。
`poweroff` 以外の command の実行結果、Ctrl-R の選択・取消・cursor 復元は示さない。#132 の本来の受入は、
下の program v2 が同じ経路の上で `ShellLineEditorObserved` によって確かめる（この表は v1 の記録である）。

# 固定 program v2：履歴検索と入力経路の観測（Issue #163）

#132 から #163 へ移管した受入（Ctrl-R の開始・検索文字・候補選択・取消、履歴選択時の Enter が
実行しないこと、Esc が編集行と cursor を戻すこと）を、同じ標準 image・同じ run の上で確かめる。
旧 lane `issue101-live-search`（`455339a94`）の `ShellLineEditorObserved`、10 段の program、
fail-closed verifier と負例を、現 source の通常経路へ移した。旧 lane は入力の経路が無いために
typed blocked で止まっていた（DisplayOS に virtio-mmio の keyboard が無く、PCI 入力は
`input-bootstrap-export` 付きでしか有効化されず、その build では Display の export が無かった）。
#132 の有効化の一本化で、この 3 条件はすべて解消している。

## 構造化事象

- ABI：`ShellLineEditorObserved`（`0x000b0024`、Proof、lossless-or-invalidate）と 64 byte の
  `KlogShellLineEditorV1`。中身は旧 lane と同じ（editor_seq、submit_seq、dispatch_seq、行と
  query の FNV-1a hash と長さ、cursor、history 長、transition 1..4、mode 1、flags、version 1）。
- DisplayOS：`shell/line_editor_projection.rs`（純関数）と `shell/line_editor_observation.rs` が、
  Ctrl-R の開始、検索中の変化（shell の 1 step ごとに合成）、Enter の選択、Esc の取消の境界で、
  shell 自身の line buffer と cursor を射影して出す。`reverse_isearch_surface.rs` には読み取り
  専用の `query()` だけを足した。編集状態・history・dispatch は変えない。合成入力の feature を
  持つ image は flag で自己申告し、verifier はその flag を拒否する。
- 入力経路の観測（kbd-04 の切り分け用、診断のみ）：DisplayOS の pump が、bound 機器を止めたとき
  （"IN" 3）、Running の bound 機器の used ring が driver の消費位置より先にあるまま 1 秒経った
  とき（"IN" 4）、その状態が終わったとき（"IN" 5）に `AppEffectObserved` を 1 件出す。payload は
  used / last_used / avail の index と line の状態 bit。verifier は記録だけ行い、`poweroff` の
  行より前の "IN" 3 は fail-closed にする。

## program v2（13 step、key event と QMP batch は source 固定）

| step | 打鍵 | 完了事象 | criterion |
| --- | --- | --- | --- |
| k1 | `echo kbd1` Enter | `ShellCommandParsed(echo kbd1)` | text_input |
| k2 | `zzzz` Ctrl-U `echo kbd2` Enter | `echo kbd2` | control_key |
| k3 | `echo ` Shift+`kbd` `3` Enter | `echo KBD3` | modifier_press_and_release |
| k4 | `echo kb4x` Backspace Left `d` Enter | `echo kbd4` | editing_and_extended_key |
| h1 | Ctrl-R | activated：行 `""`、cursor 0 | search_start |
| h2 | `d2` | updated：query `d2`、preview `echo kbd2` | search_query_input |
| h3 | Enter | selected：行 `echo kbd2`、submit/dispatch 不変 | search_candidate_select |
| h4 | ` x` Enter | 次の dispatch が `echo kbd2 x`（選択時の dispatch + 1） | search_select_does_not_execute |
| h5 | `echo kb5` Left Ctrl-R | activated：行 `echo kb5`、cursor 7 | search_start |
| h6 | `d1` | updated：query `d1`、preview `echo kbd1` | search_query_input |
| h7 | Esc | cancelled：行・長さ・cursor が h5 の activation と一致 | search_cancel |
| h8 | `d` Enter | `echo kbd5`（復元した cursor 7 への挿入） | search_cancel_restores_line_and_cursor |
| k5 | `poweroff` Enter | `poweroff` と完全な停止報告 | device_stop_and_parent_completion |

verifier（`shell_keyboard_input.rs`、schema は当初 `...shell_keyboard_input_live.v2`、drag を足した現在は v3）は旧 lane の検査を
そのまま持つ：editor_seq の欠落・重複、未知の transition・mode・version・flag、合成 build と
redaction の flag、program 外・検索中の dispatch、隠れた dispatch（editor の dispatch_seq と直前の
`ShellCommandParsed` の不一致）、検索中の submit・history の変化、選択行の実行、query の prefix に
対する独立参照の preview 不一致、release 前の query、Esc の行・cursor の非復元。

## kbd-04 の原因：shell の Proof 事象が公開を要求していなかった

- 最初の非進行点：guest が行または検索の確定を処理した後、その事象を載せた chunk が公開されない。
  host から見ると「key は QMP が受理した、確認事象が来ない」になり、#132 では「k4 の行が dispatch
  されない」と記録した。
- 再現：program v2 の最初の run（`kbd2-01`、HEAD `427b0acb`）で、h3（検索中の Enter）の後に同じ
  形で止まった。chunk 11（h2 の query 更新）を最後に新しい chunk は無く、その ACK は guest が消費
  済み（ack の producer と consumer の cursor が 1152 で一致）。178 秒で
  `INITIAL_EXPORT_CAPTURE_INCOMPLETE: operation_record`。
- guest の状態（serial、`role=diagnostic_fallback`、判定には使っていない）：Enter は処理され
  （`reverse_isearch done cancelled=0 preview_len=9`）、shell loop は回り続けていた。
- 機構：標準 build の Display export は、Wayland client がいると完了を defer する。その間の publish
  tick は、明示の freeze 要求が無い限り active chunk を凍結しない。`ShellCommandParsed` と
  `ShellLineEditorObserved` は要求を出していなかった。それまでの chunk は、別の subsystem の観測
  （spawn の consumer sample `0x5350_00xx` など、回数と時刻に上限がある）が偶然出す要求で
  公開されていた（chunk 6 / 9 / 10 / 11 の中身）。偶然の要求が来ないと、shell の事象は active
  chunk に残ったまま host は待ち続ける。#132 の 12 回中 1 回という頻度は、この偶然の時刻に
  依存する。
- 恒久修正（`a7f2f492`）：host の window が待つ shell の Proof 事象と入力経路の観測が、emit に
  成功したら自分で `request_artifact_stream_snapshot_freeze` を呼ぶ。frame digest、hello、
  wayland probe、停止報告と同じ契約である。
- 再発の監視：固定 keyboard probe そのもの（各 step の確認事象が公開されなければ step が
  完了しない）。停滞したときの失敗 JSON の `last_observed.last_status_dynamic` に、producer の
  frozen chunk 数・status generation・invalidation 理由を残す（cache 済みの status、RAM は読み
  直さない）。
- 残る範囲：force freeze 要求は、frozen slot が満杯の tick に来ると捨てられる（既存の挙動）。
  probe では host が各 chunk を直ちに ACK するので起きにくいが、閉じてはいない。

## force freeze 要求の latch（kbd-04 型の停止の再発防止）

- 変更前：publish tick は force freeze の要求数を `swap(0)` で読み、frozen slot が満杯
  （`KLOG2_MAX_FROZEN_CHUNK_SLOTS`）の tick や、ACK 事象の frontier を同じ tick で凍結した場合にも
  要求を消していた。完了が defer されている間は、要求が無いと chunk を凍結しない。そのため、
  消えた要求の事象は、無関係な後の freeze が来るまで公開されなかった。
- 変更後（`trace/klog2/snapshot_freeze_request.rs`）：要求は latch に残る。消えるのは次の場合だけ。
  - その tick が active chunk を凍結した（Frozen）
  - 未公開の記録が無かった（NothingToFreeze）
  - stream が完了した（Closed）
  満杯・backpressure・凍結してはならない tick では Deferred のまま残る。tick が読んだ数だけを引くので、
  後から来た要求は次の tick に残る。retry の回数や期限は無い。slot は host の ACK でだけ空く。
- 再発防止：production の関数を本物の `KlogRing` で動かす host test
  （`displayos/tests/initial_export_adapter_tests.rs`）。8 slot が満杯の tick に来た要求が残り、
  ACK で 1 slot が空いた次の tick に、待っていた事象を載せた chunk が凍結されることを確かめる。

## pointer の drag（program v3、19 step）

- ABI：新しい Display event `ShellPointerObserved`（`0x000b0025`、Proof）と 64 byte の
  `KlogShellPointerV1`。既存の `ShellLineEditorObserved` には field を足していない。
- guest：shell の step が pointer を処理した後に出す。出すのは位置か button が変わったときだけで、
  最初の sample は記録するだけにする。中身は次のとおり。
  - pointer の位置と button
  - 編集行の画素の矩形（`input_row_geometry`。最初の行 cell の左端、行の上端、cell の幅と高さ）
  - 行と選択の hash
  - cursor と選択の範囲
  - 今回の解放でコピーしたか
- host の program（h8 の後に d1〜d6 を置く）。pointer の batch は、guest が報告した geometry から
  window が導く。program digest が固定するのは cell と式で、画素は固定しない。
  1. d1：`echo drag9` を打ち、相対移動で左上の外へ送る。(0,0) の観測で geometry を受け取る。
  2. d2：cell 5 の中心へ移動する。
  3. d3：押下する。cursor 5、空の選択になる。
  4. d4：cell 9 まで drag する。選択 5..9、cursor 9 になる。
  5. d5：解放する。`drag` がコピーされる。
  6. d6：左、右の順に打ち、選択を解除して drag の終点にカーソルを戻す。`x` と Enter を打ち、
     dispatch が `echo dragx9` になることを確認する。
- verifier は次の場合に fail-closed で止まる。
  - program 外の pointer 事象
  - geometry の欠落、または途中での変化
  - 目標の cell が編集行の外
  - 押下・drag・解放の状態が期待と違う
  - コピーが無い
  - sequence の欠落、未知の flag、合成 build の事象
  分割された相対移動の中間位置は記録だけし、step は目標の位置で完了する。

## sid=32 の `virtio_iommu_translate no mapping`（意図した観測）

全 run の qemu stderr に、次の行が 1 件ずつ出る。

`virtio_iommu_translate no mapping for 0x6440x000 for sid=32`

これは activation の分離検査が意図して起こすものである。`endpoint_witness.rs` の step 3 は、2 台目の機器
（slot 1、`virtio-mouse-pci` 04.0、requester id 0x20 = 32）の status queue を guard IOVA に向ける。guard
IOVA は `endpoint_device.rs` の `guard_iova`（guard の res id << 12）で、mapping は作っていない。

機器がそこへ DMA すると IOMMU に拒否される。その拒否を `DeniedAudit`（`guard_iova` 一致）で記録して、
分離が効いていることを確かめる。行ごとに数字が違う（0x64401000 / 0x64402000）のは、guard の res id が
起動ごとに変わるためである。

QEMU のこの行は診断のみ（role=diagnostic_fallback）で、判定には使わない。

# 実 guest の結果

すべて `role=local_runtime_diagnostic`、`acceptance_eligible=false`、`release_proof=false` である。
証跡 root は作業 checkout の `out/review/issue132/`（追跡外）にある。

| run | tree | 結果 |
| --- | --- | --- |
| `base-pci-input`（master） | `ee2b28b6c` | serial 診断のみ。`input binding preparation=Err(SelfMmio(Unknown))`、Display 未生成 |
| `kbd-01` | 作業中（一時診断コードあり） | verdict=pass、4 基準 pass、QMP 46 batch がすべて `{"return":{}}`、DisplayOS の 10 chunk が ACK 済み |
| `kbd-02` | 作業中（一時診断コードなし、Root MMIO 経路の削除後） | verdict=pass、同上 |
| `presentable-02` | 同上 | PCI 入力なしの既存 capture が完了（capture / qemu / cleanup の error なし） |
| `kbd-03` | `f95b6d15d` と同じ内容 | verdict=pass（4 step） |
| `kbd-04` | 停止経路の実装中（5 step） | 未完了。k4 の 46 batch 送信後、`echo kbd4` の `ShellCommandParsed` が 180 秒届かなかった |
| `kbd-05` | 同上 | 5 step と停止報告（status `0x3ff`、IRQ 2 line）は届いた。報告の chunk の ACK を guest が消費する前に exit し、capture は未完了。exit 前の引き渡しを直した |
| `kbd-06`〜`kbd-15` | 引き渡しの修正後（10 回） | すべて verdict=pass、5 基準 pass、key event 118 個、QMP 55 batch |
| `kbd2-01`（#163） | `427b0acb`（program v2、公開要求の修正前） | 未完了。k1〜k4、h1、h2 は完了。h3 の後 chunk が出ず 178 秒で停止（上の「kbd-04 の原因」） |
| `kbd3-01`〜`kbd3-12`（#163） | `a7f2f492`（公開要求の修正後） | 12 回すべて verdict=pass、11 基準 pass、13 step、durable chunk 22、停止報告 status `0x3ff`・IRQ 2 line、入力経路の観測 0 件。各 run 8〜9 秒 |

`kbd-04` の停止の原因は、上の「kbd-04 の原因」（#163）で特定した。当時の記録：最初の非進行点は「k4 の key を QMP が受理した後、その行の
dispatch が出ない」である。capture mode は serial を保存しないので、guest 側の状態は残っていない。
停止経路の実装後の 12 回中 1 回で、4 step 版の 3 回には出ていない。回帰か既知の guest stall かは
切り分けていない（下の「未完了」6）。

## 一次診断（serial と一時的な診断出力。証跡判定には使っていない）

- PROJECT の拒否：Kernel の capture site は `UserAccess`、detail は `ReadersActive` と `Busy`、
  errno 16。nonwaiting の書込み admission が、動作中の receiver 自身の access に当たった。
- UNPROJECT の拒否：status `0x4d4d0001`（`UNPROJECT_DEFERRED_READERS_ACTIVE`）。
- 非 capture の `xtask run` は、macOS + HVF で QMP の key を serial へ橋渡しする
  （`xtask/src/qemu/qmp.rs` の keyboard serial bridge）。文字は Kernel の serial→scancode 表を
  通るので、この入口の結果は PCI 入力の確認に使えない。capture probe はこの橋を通らない。

# 専用 input VM capture の削除（Issue #163）

専用 input VM capture は、標準 build を contained VM の QEMU で起動し、固定 shell keyboard program を
外から打つ検査だった。2026-12-26 に、broker の入口、xtask の `build-all --input-workload`、Swift の部分を
削除した。実 guest で動かした記録は無く、日常の検査からも呼ばれていなかった。

同じ program は `xtask run --initial-export-keyboard-probe` が、標準 build を Mac の QEMU で起動して打つ。
窓（`ShellKeyboardInputWindowV1`）、step の列、機器の引数（`PCI_INPUT_QEMU_ARGS_V1`）は同じ定数を使うので、
入力経路の確認はこちらで行う。

- **負の guard**：`input-bootstrap-export` を mac graphics または GIO 無しで有効にすると、OrchestratorOS と
  DiagnosticsOS は compile 時に止まる。

## 残す検査専用の構成と削除条件

| 対象 | 現役 caller | 削除条件 |
| --- | --- | --- |
| feature `mac-graphics-workload` / `mac-graphics-interaction12` / `gtk-cold-search119` | なし。ホスト側の固定観測は 2026-12-26 に削除した | ゲスト側のコードを片付けるとき |
| feature `gio-proxy-diagnostic` | なし。同じ日に削除した | 同上 |
| feature `input-bootstrap-export`（OrchestratorOS / DiagnosticsOS） | 上の 4 feature 経由だけ（単独では compile しない） | 上の feature がすべて削除された後 |
| 非 mac build の観測 actor の入口（`bound_input_no_observer.rs` の何もしない関数 7 個） | bound-input の lifecycle が build を問わず呼ぶ：`bound_input_init.rs` の `init_bound_input`・`prepare_bound_input`・`bound_input_process_exit_permitted`・`shutdown_bound_input_exact`、`prelude_types.rs` の `pump` と used ring の配送 loop | lifecycle が観測 actor を mac graphics build でだけ呼ぶようになったとき（#190 の bound-input 一般化で、呼出しごと削除する） |
| `bound_input_init.rs` の `graphics_irq_failure_observation` と `bound_input_irq.rs` の `BoundGraphicsIrqBorrowV1::failure_observation`。その受理側として、common の失敗 record の IRQ 欄（`encode_failure` の `irq_failure` 引数、stage 5 で IRQ 原因 34〜46 だけを受ける規則と label） | 製品の caller は無い。唯一の caller だった `render_cpu_frame` は第 3 段で削除した。`failure_observation` は `bound_input_retirement_tests` の host test だけが呼ぶ | #190 の bound-input 一般化のとき（2 関数は他 lane が書き換える file にあるので触れない）。2 関数を消すとき、失敗 record の IRQ 欄と stage 5 を一緒に削る |
| OrchestratorOS の非 mac target window（`input_lifecycle.rs` の `ExpectedStoppedMode::Cpu2d`）と common の Cpu2d stopped decode | 非 mac build の `prepare_native_target_window` | 非 mac の DisplayOS は session を開かないので、この window は常に `Unobserved` で閉じる。#164（R2）の担当範囲で owner ごと外すとき |
| Kernel の serial→scancode 表 | hello hotload（`spawn hotload-hello` の固定 serial command）と surface-capture（`wayland probe xdg-toplevel`）。どちらも `FixedSerialProgram` と xtask の exact serial chardev から送る | 両 command が serial 以外の構造化された trigger へ移った後 |

残す構成はすべて診断であり、`acceptance_eligible=false` のままである。

# plain session の削除（Issue #163 第 3 段）

非 mac build の DisplayOS から観測 session を外した。challenge を出すのは mac graphics の DiagnosticsOS
だけで、GIO の DisplayOS は actor 自体を拒否するので、非 mac build で session が開くことはなかった。

- **actor**：`bound_input_evidence.rs` は `mac-graphics-workload`（GIO を含む）でだけ compile する。
  非 mac build は `bound_input_no_observer.rs` を使う。lifecycle が呼ぶ入口は残すが、状態を持たず、
  effect を出さず、拒否もしない。evidence page の map、READY 用の baseline 検査、event の capture、
  record の公開は行わない。標準 build の有効化・配送・停止は観測器に依存しない。
- **削除**：`bound_input_frames.rs`、`render_cpu_frame`、plain の `close_gpu`、`present_ops.rs` の
  `capture_full_frame_held` と `release_frame_hold`、`frame_hold.rs`（Cpu2d の hold、frame command の
  receipt、staging の RGB digest）、GPU runtime の `frame_hold` 欄とそれを見ていた guard、
  `GpuLifecycleSlotV1::Closed` の Cpu2d frame、`ClosedOutputV1::Cpu2d`、`shutdown_exact`（bool 版）、
  compositor の `prepare_cpu_virtio2d` と `CPU_VIRTIO2D_ACTIVE`、`ensure_window`、actor の
  `render_irq_failure`（値を入れる caller が無かった）。
- **置き換え**：閉じた GPU 出力の証拠は VirGL composition の物理 close だけになった
  （`ClosedOutputV1` は 1 種類の struct）。host test は Cpu2d の hold の test を削除し、Cpu2d が
  証拠を返さないこと、書き換えた response を持つ終端が staging のために退役しないことを確かめる
  test に置き換えた。
- **wire**：mac graphics の begin 観測の guard から frame hold の 2 bit（idle、完了 0）を外し、
  `GUARDS` は 9 bit になった。DisplayOS と DiagnosticsOS は同じ common の定数を使う。
- **dead code**：DisplayOS は crate 全体で `dead_code` を許可している（`main.rs`）。compile は削除を
  強制しないので、削除した code の caller を grep で追い、caller が無くなったものを消した。
  他 lane の file にあるものは上の表に残した。

計測（`3608729b` に対する code の差分、`git diff --numstat`）：18 file で +221 / −1904、純減 1683 行。
文書の変更はこの数に含めない。

# 受理側の削除（Issue #163 第 4 段）

第 3 段で作る側を消した CPU frame の受理側を、host library と common から削除した。

- **host library**（`crates/kagiroi_artifact_stream_host`）：`InputTargetWindowV1` は mac graphics の窓だけになった。
  `mac_graphics` 欄と `with_mac_graphics`、`capture_operation_policy_once` の `mac_graphics` 引数を削除した。
  呼び出す 2 経路（mac graphics の target と interaction12）は、もともと常に mac graphics だった。
- **削除した受理**：CPU frame（`HeldFrameV1`）、plain の FAILED（`Failure` 単体）、CPU の STOPPED の decode と、
  CPU surface の ROI 照合。`FrameCaptureOutputV1` の `From<Vec<u8>>`（CPU の capture だけが使っていた）。
  FRAME は GPU frame だけを受け、CPU frame の wire は frame として decode しない。
- **report**：`cpu_composition` と `virtio_gpu_2d_transfer` は常に false、`renderer_contract` は
  `MacGraphicsGpuCompositionV1` だけ、capture の receipt の schema は `kagiroi.graphics.gpu_held_frame_capture.v1` だけ。
- **common**（`mac_graphics_frame`）：`encode_frame`・`frame_with_seat`・`decode_frame`・`decode_frame_seat`・`FRAME_BYTES`
  と、これらだけが使っていた `ClearReadbackV1` / `DisplayConfigurationReceiptV1` の `matches_frame`。
  held capture の理由 code（1〜33 と 47）と `held_capture_reason_code`。stage 5 で受ける理由は IRQ 原因（34〜46）だけで、
  残す理由は上の表に書いた。公開面の記録（`common_public_surface_manifest.txt`）から 6 行を消した。
- **test**：CPU 経路だけの host test 4 件を削除した（同じ性質を GPU の test が見る）。
  2 件を GPU の fixture に移し、renderer の切替の test を「CPU frame の wire は GPU frame の前でも後でも拒否する」test に
  置き換えた。FAILED の 2 件は mac の失敗 wire にした。GPU の capture の test に、capture の失敗と foreign export の
  2 mode を足した。DiagnosticsOS の負例は CPU frame の wire そのものを使う。

# 未完了（この文書の status が in-progress である理由）

標準 build の有効化・配送・停止は 1 経路になった。検査専用の構成の削減は未達である。

1. **検査専用の feature の削除**：`input-bootstrap-export` を使うホスト側の検査は、2026-12-26 にすべて
   削除した。feature と actor の検査専用状態を、ゲスト側から削除する（上の「残す検査専用の構成と削除条件」）。
2. **DisplayOS の検査 actor の削除**：actor は mac graphics build にだけ残る。固定 9 event の窓、
   frame 数、段階管理、mailbox の ACK 順序は、1 の移行先（driver が出す構造化事象と host の検査）が
   揃ってから削除する。非 mac build の plain session と GPU driver の frame-hold 機構は第 3 段で
   削除し、標準 build は evidence page を map しなくなった（下の「plain session の削除」）。
3. **検査用 build の実 guest**：この変更（receiver の開始時期、session 外の event の扱い、session
   なしの retirement）を、mac graphics・GIO の実 guest で確かめていない。compile と unit test だけで
   ある。
4. **Kernel の serial→scancode 表**：hello hotload と surface-capture が固定 serial command の
   現役 caller である。caller の移行後に、入力変換と注入の経路だけを削除する。
5. **有効化と IRQ/DMA の観測**：標準 build には witness の読み手が無い。有効化の構造化事象と、
   Kernel が返した IRQ/DMA の観測値（address incarnation、line の状態）は、Display 側の KLog2 に
   出ていない。停止報告は成立・不成立の bit だけを運ぶ。
6. **`kbd-04` の停止**：原因を特定して直した（上の「kbd-04 の原因」、`a7f2f492`）。修正後の
   12 回はすべて完了したが、回数は race が無いことの証明ではない。frozen slot 満杯の tick で
   force freeze 要求が消える既存の挙動は残る。
7. **#132 の受入**：Ctrl-R の開始・選択・取消・cursor 復元は、program v2 で同じ run の構造化証跡に
   移した（上の「固定 program v2」）。pointer の drag は program v3 で足した（上の「pointer の drag」）。

# Rollback

`git revert` で戻す。有効化の commit を戻すと、probe の flag は child の起動前に未知の引数として
拒否され、標準 build は PCI 入力を発見すると再び Display を生成しなくなる（fail-closed）。検査用
build の挙動は、receiver の開始が host ACK の後に戻る。停止経路の commit だけを戻すと、標準 build の
`poweroff` は親の完了を待ったまま process を終えなくなる（変更前の挙動）。回帰を一次証跡で確認した
場合だけ検討する。
