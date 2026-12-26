---
doc_id: PLAN-STORAGEOS-EXOKERNEL-RESOURCE-CUTOVER-V1-2026-07-20
type: plan
title: StorageOS Exokernel Resource Cutover V1
status: active
owner:
  - architecture
  - kernel
  - storageos
  - orchestratoros
  - proof
version: 2026-07-20
source_of_truth: docs/goal.md
applies_to:
  - abi/src/storage.rs
  - abi/src/syscall.rs
  - kernel/src/storage/**
  - kernel/src/iommu/**
  - libraryOS/common/src/xchan2.rs
  - libraryOS/orchestratoros/src/**
  - libraryOS/storageos/src/**
  - xtask/src/cmd/verify.rs
  - docs/goal.md
related_tests:
  - xtask/src/cmd/boundary_policy.rs
  - xtask/src/cmd/verify.rs
supersedes: []
validated_at:
  commit: pending-storageos-exokernel-resource-cutover-v1
  ci_job: local-build-flight-broker
replaced_by: null
generated_from: docs/goal.md
release_proof: false
acceptance_eligible: false
direct_merge: false
---

# StorageOS Exokernel Resource Cutover V1

## Objective

Storage policyをKernelから完全に除き、Kernelを protection / isolation / resource
multiplexing の最小機構へ戻す。Kagiroiは成熟前のため互換shimを設けず、各段階を
新contractへ原子的に切り替え、旧syscall番号は再利用しないENOSYS tombstoneとする。

`SYS_STORAGE_DMA_REGIONS` は、caller指定capacityに比例してKernel heapを確保し、
StorageOS向けinventoryを組み立てるpolicy APIだったため先行廃止した。ABI番号は残すが、
x86_64 / aarch64とも実装を持たずENOSYSだけを返す。

## Target boundary

- Kernel: capability検証、IOMMU domain/endpoint bind、DMA map/unmap、IRQ/EventTx、
  XChan2 page/doorbell保護とresource multiplexingだけを所有する。
- StorageOS: device inventory、queue構成、request/completion state machine、retry、
  recovery、namespace policy、buffer copy方針を所有する。
- OrchestratorOS: fixed PIDではなく、世代付きservice endpoint leaseを発行・失効する。
- Client libOS: StorageOS endpointへXChan2で要求し、明示的に委譲されたcapabilityだけを
  request descriptorへ添付する。

Kernel内の `storage_pid()`、`DISPLAYOS_PID` / `ORCHESTRATOROS_PID` 例外、暗黙namespace
projector、StorageOS専用DMA inventoryはauthorityではないため廃止対象とする。

## 現行の境界状態と診断境界

- Kernel の VirtIO block queue/device driver は削除済みである。architecture bootstrap は検証済みの generic VirtIO discovery record（BootInfo `BOOTREC_VIRTIO`）だけを公開し、device negotiation と queue state は StorageOS が所有する。BootInfo record や device の可視性だけでは DMA を authorize しない。
- Target boundary の Kernel 機構には MappingLease を含み、StorageOS は feature negotiation と LogFS policy も所有する。
- Kernel に残る storage 専用 pending/completion queue、namespace policy、固定 service PID 探索、legacy client IPC は移行債務であり、target architecture ではなく acceptance-ineligible とする。
- QEMU の storage persistence / crash-recovery 実行は、same-run の structured queue/request/completion receipt を strict verifier が消費するまで diagnostic に留める。
- `storage.request_channel.v1`（#190 S1-chan）:
  - OrchestratorOS の native bootstrap は、StorageOS target を選んだときだけ SharedData RAM を 5 page 確保する。同じ token を `BOOTREC_STORAGE_CAPS` で StorageOS と client（DisplayOS）へ投影する。
  - StorageOS は、範囲・型・rights の検証、map、header の初期化（または前 incarnation の fail-closed 回収）を `StorageQueueAttachReceiptV1` に束ねて attach する。
  - 欠落・異形・map 失敗・header 不正は、typed `NotMapped` で fail-closed にする。
  - 両端とも `SYS_EXO_MAP_CAPS` で5ページをまとめて map する。DisplayOS は attach receipt、generation、request sequence、成功応答の形を照合してから結果を表示する。期限切れや generation の変更を再送条件にしない。
  - request は期待 sequence の slot だけから取り、descriptor と payload を StorageOS の bounce buffer へ copy してから検証・dispatch する。
  - `SYS_STORAGE_DMA_FETCH` / `SYS_STORAGE_DMA_COPY` は caller 0 になったため、両 arch で ENOSYS tombstone とした（実装は削除）。
  - channel には doorbell（EventTx）の投影がない。StorageOS と DisplayOS の pending request は kagiroi_rt の registered wait の `TIMER0` で観測する。
  - DisplayOS shell の `storage persist-write` と `storage persist-read` はこの channel を使う。消費した成功応答を `StorageFileCompleted` として KLog2 に出す。イベントには名前とデータの digest、attach receipt、save 時の durability receipt を含める。
  - 否定系の witness は DisplayOS の `StorageFileRejected` とする。発行前の `QueueNotMapped`・`QueueNotAttached` は sequence、generation、attach receipt を 0 にする。StorageOS の拒否応答は一致する published request と attach receipt を持ち、操作ごとに error と reason の組を検証する。保存要求は名前と書込み予定データの digest を記録する。
  - `FileNotCommitted` は成功応答を受け取っていない事実を表す。最後の FLUSH の成否が不明なときは再起動後の読戻しで確かめる。タイムアウト、世代変更、異形の応答を既知の拒否へ分類しない。異常系の受入には fault の発生点と同じ run の loss-free KLog2 / XChan2 証跡が必要になる。
- 名前付き file（#190 S1-format）:
  - 名前付きファイルの保存・読出しは、起動時にファイル表を復元する先頭のディスク（primary namespace）で扱う。他の namespace へのファイル要求はジャーナルや機器に触れる前に `channel_request_invalid` で完了する。ブロック操作は従来どおり宛先の namespace に従う。
  - このディスクのスナップショットには primary namespace の対象 epoch の履歴と証跡を格納する。他の namespace のブロック要求・拒否の履歴は実行中の独立したチェーンに保持する。圧縮は対象チェーンに限定し、ファイル表と履歴の結合をデバイスへの書込み前に検証する。
  - file は、FILE_COMMIT journal record が束ねる `StorageFileRecordV1`（name digest、payload digest、data LBA）として表す。KGAUTH01 には optional section として格納し、content は KGAUTH01 の2面の直後にある data lane（LBA 8448 から 2048 block）に置く。
  - 保存は、置き換える content の上には書かない。確定済みの file table と、もう一方の読める plane の file table のどちらも使っていない block のうち、最も小さい LBA から始まる連続領域に書く。置き換えられた block は、その2つの table から外れた後の保存で再び使う。
  - 両方の table を避けると空きがないときに限り、確定済みの table だけを避ける。この場合、これから書き換える側の plane は content を失うことがあるが、確定済みの generation は常に読める。それでも空きがなければ `capacity_exhausted` とし、device effect は 0 にする。
  - この割当ては disk format、wire、file record を変えない。旧版と新版は互いの disk を読める。
  - primary namespace の通常のブロック読書きは、2つの snapshot 面と全 file data lane に重なる範囲を `ChannelRequestInvalid` で拒否する。範囲はジャーナルへの記録とデバイスへの転送に先立って照合する。
  - StorageOS の回復処理と `storage-persist` のディスク観測は同じ file record codec と配置条件を使う。runner は保存直後の `FILE_COMMIT` から save receipt digest を再計算し、再起動後に同じ file record が残ったかを確認する。ディスクから得た値は診断証跡であり、受入には同一 run の guest KLog2 が必要となる。
  - KLog2 の厳密読み取りでは `StorageFileCompleted` の producer、形式、request sequence、channel generation、操作ごとの receipt を検査する。保存・読戻しの name digest、payload digest、長さを file record に照合し、保存 receipt は保存直後の `FILE_COMMIT` から再計算した digest と照合する。
  - macOS / arm64 の `storage-persist` は、標準 aarch64 開発イメージを HVF で起動し、既存の retained XChan2 reader で guest KLog2 を回収する。通常系では保存 receipt とディスクの FILE_COMMIT が一致したときだけ同じディスクで再起動する。異なる QEMU 起動、同じ実行・source・boot image、ACK 済みの loss-free チャンク、ディスクの連続性を照合する。
  - [固定シェル入力の標準 profile](../ops/runbooks/workflow-gates.md#fixed-shell-keyboard-capture) の `build-all` でイメージを用意する。同じ環境で、checkout の broker を通して prebuilt `out/cargo/debug/xtask --arch aarch64 storage-persist --no-build --artifact-dir <未使用の絶対パス>` を実行する。
  - `storage-persist --scenario capacity-exhausted` は、file data lane を1ファイルで使い切った診断用の入力を作る。ACK 済みの `CapacityExhausted` と、再起動後の `FileNotFound` を照合する。2回の起動を通じてディスク全体の digest と既存ファイルが一致したときだけ合格とする。
  - `stop-before-flush` は最初の data write、`stop-mid-write` は data FLUSH 後の snapshot 書込みで QEMU `blkdebug` のエラーを注入する。ACK 済み `ShellReady` を確認して固定の保存要求を送り、同じ QEMU の `BLOCK_IO_ERROR`、`STOP`、`query-status=io-error` を照合する。停止した I/O を再開せずに同じディスクを起動し、ACK 済み `FileNotFound` を回収する。前者ではディスクに変更がないこと、後者では data lane の対象 bytes だけが残ることをディスク全体の digest で照合する。
  - `overwrite-stop-before-flush` と `overwrite-stop-mid-write` は、1回目の boot で実際に保存を確定し、2回目で同じ名前を別の内容に上書きする。上書き data write または data FLUSH 後の plane B 書込みで停止し、3回目の boot で元の保存 receipt と読戻しの digest を照合する。 `overwrite-readback` は2回目の保存 receipt を回収してから終了し、3回目で revision 2 を検証する。各 boot の identity は相互に異なり、image の連続性は全体 digest で照合する。
  - 保存に必要な heap は、最初の device effect の前にすべて確保する。確保できなければ、channel が payload を複製できないときと同じ typed 応答（`io_error`）で完了し、journal・file table・disk を変えない。起動時の plane 選択で heap が足りないときは、読めない plane とみなさずに quarantine する。
  - StorageOS の heap は 1 MiB とする。journal が面の上限に達した保存の最大使用量は、host 試験で guest と同じ allocator と heap 容量を使い、3/4 未満であることを確かめる。
  - 応答できない経路で確保に失敗した場合と panic の場合は、処理中の request を typed な結果不明（`recovery_missing_precondition`）で完了し、channel を DETACHED にしてから登録待機に入る。DMA を device が保持している可能性があるため、process は終了しない。
  - 保存の順序は data → FLUSH → snapshot payload → header（最後）→ FLUSH とする。2回目の FLUSH 成功後にだけ commit し、receipt を返す。それ以外は typed 非成功（`file_not_committed`、`capacity_exhausted` など）にする。
  - block write または FLUSH が失敗した場合は直前の確認済み generation を保持する。再起動時の面選択が成立するまで、後続の snapshot 書込みを `snapshot_quarantined` で拒否する。
  - KGAUTH01 は2面（plane A: LBA 8192、plane B: LBA 8320、各 64 KiB、version 2）とする。header の nonzero `generation` と plane LBA を digest に含める。
  - 新しい generation は committed generation を持たない側の plane にだけ書く。書込み途中で停止しても、旧 generation は読める。
  - 起動時は両面を decode し、隣接する generation のうち新しい方を選ぶ。次の場合は fail-closed で何も選ばず、以後の snapshot 書込みを quarantine する: 同じ generation、隣接しない generation、両面とも decode 不能。
  - 一方の面が空で、もう一方が decode 不能な場合は、初回書込みが未 commit とみなす。
  - journal が面の上限（64 KiB）を超える場合は、同じ書込みの中で journal を compaction する。compaction 後の journal は、`JOURNAL_COMPACTED` 1件（捨てた chain の root・件数・namespace・epoch を束ねる）と、生きている file 1件ごとの FILE_COMMIT から成る。
  - compaction は他の書込みと同じ A/B と durability 順序を通るため、途中で止まっても旧 generation が残る。
  - 捨てた record に束ねられた commit witness / receipt / replay は、compaction で落とす。
  - compaction しても上限に収まらない場合は、`capacity_exhausted` とし、device effect は 0 にする。
- device 権限:
  - aarch64 の標準 boot では、検証済みの PCI block endpoint の binding、MMIO window、専用 IRQ を StorageOS に投影する（#190 S1-dev）。IRQ の付与には、対応するファームウェア検出情報も含める。
  - 対象ディスクがない場合、primary namespace への request は typed `device_unavailable` で完了する。
  - 標準 boot で `StorageFileRejected`（`DeviceUnavailable`）を回収した場合、`storage-persist` は `guest_save_rejected` を記録して終了する。このローカル診断は `acceptance_eligible=false`、`release_proof=false`、`direct_merge=false` を固定する。
  - aarch64 の `storage-persist` は PCI 入力 profile と同じ IOMMU を使い、block を modern `virtio-blk-pci` として追加する。デバイスを見つけても StorageOS の DMA 権限を表すものではない。
  - 構成の参照は 2026-11-18 時点の [Virtual I/O Device (VIRTIO) 1.3 §4.1・§5.2](https://docs.oasis-open.org/virtio/virtio/v1.3/virtio-v1.3.html) と [QEMU の `virtio-iommu-pci` オプション](https://www.qemu.org/docs/master/system/qemu-manpage.html) とする。検証ホストにある QEMU は 11.1.2。
  - 旧 `storage-crash` は、現行の自動実行からの呼出しがなく、`storage-persist` で同一 run の保存・中断・回復を検証できるため廃止した。旧 CLI と named serial scenario は起動前に拒否する。既存の旧レポートは `role=diagnostic_fallback`、`acceptance_eligible=false`、`release_proof=false`。旧 CLI の rollback 基点は `cafa84e7a`。

## Replacement contracts

### `storage.service_endpoint.v1`

OrchestratorOSが `service_instance_id`、`generation`、XChan2 endpoint capability、
失効epochを一つのleaseとして公開する。PID観測からservice identityを推測しない。
stale generation、失効済みlease、別holderによる利用はeffect前に拒否する。

### `storage.request_channel.v1`

ClientとStorageOS間のbounded XChan2 ring。descriptorはsequence、operation、namespace
capability、buffer capability、offset/length、completion tokenを持つ。credit/backpressure、
duplicate、gap、reset、consumer cursorを明示し、drop時はtyped invalidationを発行する。
Kernelのstorage専用fetch/copy/wait queueは置き換え後に削除する。

DisplayOS は空きスロットを `WRITING` として確保し、接続世代を照合してから
`SUBMITTED` への CAS で要求を公開する。StorageOS は再接続時に受付を閉じ、
未公開の予約を取り消す。公開済みの未完了要求には旧世代の回収結果を返し、
新世代の受付はスロット走査と完了通知の後で再開する。

### `iommu.resource_authority.v2`

DMA resourceの発見・委譲はgeneric `ResId` / capability / endpoint-domain bindを使う。
StorageOSは自分に委譲されたexact resourceだけを列挙し、Kernelへ任意長inventory生成を
依頼しない。DMA attach/map/unmapはowner、range、rights、generationをexactに検証する。

### `storage.namespace_authority.v1`

namespace accessはOrchestratorOSが発行する世代付きcapabilityで表現する。StorageOSが
request受付時に検証し、Kernelはfilesystem/storage policyやroot特例を解釈しない。

### `storage.completion.v1`

completionはrequest sequenceとsame-channel generationへbindする。consumer ACK後だけ
cursorを進め、loss/resetはstructured invalidationとcomplete=false receiptで閉じる。
serial marker、timeout survival、任意PID queue pollをacceptanceに用いない。

### `storage.device_queue_incarnation.v1`

StorageOSのvirtio-blk device queueは、driver-ownedのnonzero incarnation、avail cursor、
used cursor、descriptor-head inventoryを一つのmove-only runtime ownerとして保持する。
shared ring memoryは観測対象でありsequence authorityではない。completionは同じ
incarnation、local one-step used generation、full-width head id、operation固有のexact
written length、recognized statusをすべて満たして初めてcursorを進める。

descriptor headは同一incarnation内で再利用しない。有限ringが枯渇する前に、in-flightが
なくshared generationがlocal cursorと一致することを確認し、bounded device reset、status
zero readback、queue-enable clear readback、ring再初期化、feature/queue再activationを一つの
typed transitionとして完了させてから新しいnonzero incarnationへ進む。reset、readback、
再activationのどこかが不確定なら旧incarnationとDMA/config authorityをquarantineし、同じ
runtimeをLiveへ戻さない。timeout、late completion、notify失敗をcursor resyncやhead reuseで
回復させない。

この境界により、ring一周後の古いduplicate completionが、偶然同じhead idと次のused
generationを持って現在requestを完了させることを防ぐ。descriptor rotationだけをreplay
防止証跡にせず、incarnation transitionのstructured receiptを一次情報とする。

#### Device-queue transaction checkpoint

queue reincarnationは `QueueReincarnationTransactionV1` だけが所有する。transactionは
actual `VirtioQueue` / `QueueState` / DMA capability identityを束ねたowner、shared/local/state
のavail/used 6 cursor、no-in-flight、exact incarnationを封印した
`ExactIdleQueueReceiptV1`、live queue readback、旧device stop receipt、ring-clear receipt、
activation candidate/receiptをmove-onlyで保持する。idle receiptはactual ownerだけが発行し、
fieldは外部構築不能とする。transactionはreceiptを同じownerへ再bindした後に内部でのみ
`PreparedQueueIncarnationV1`を生成し、foreign prepared authorityを入力として受け取らない。
`QueueState` のincarnation commitは `configure_queue`成功後のinfallible suffixに限る。途中失敗
では旧incarnationのままactual ownerとtyped progressをStopped runtimeまたはfixed quarantineへ
移し、scalar identityからcustodyを再構築しない。

split-ring publicationは descriptor chainのnon-mutating allocation plan -> 各descriptor write ->
各descriptor exact-range cache-maintenance receipt -> 各descriptor readback -> slot write ->
slot exact cache-maintenance receipt -> slot readback -> descriptor allocator commit ->
`avail.idx` writeとlocal avail cursorの同時indeterminate化 -> idx exact cache-maintenance receipt ->
idx/slot readback -> in-flight -> doorbell の順で閉じる。descriptor/cache tamper失敗ではshared
`avail.idx`、local avail cursor、in-flight、doorbellをmutation-zeroのまま保つ。cache-maintenanceは
void/log-only成功を持たず、range、operation、pageをbindしたreceiptかtyped failureを返す。
publication開始後のfailureはdevice reset/typed quarantineへ進み、同じgenerationを再publishしない。

`avail.idx` publicationに必要なindex rangeはpublication前に取得する。publication後はmove-only
`QueuePostPublicationTokenV1`を `finish_queue_publication_exact` だけが消費し、index cache receipt、
queue-wide cache完了、idx/slot readback、同一owner上のin-flight遷移、doorbellを一つのsuffixで閉じる。
このsuffixではfallibleなqueue/state/owner accessorを再取得せず、cache、readback、owner invariant、
doorbellのどの失敗もexact stopまたはtyped quarantineへ明示的に接続する。productionと同じ
`QueuePublicationProgressV1` transitionをfault-injection modelでも使い、descriptor cache、slot
cache/readback、allocator commit、idx cache/readback、doorbellの各故障についてmutation-zero、
notify-zero、no-republish、exact stop/quarantine postureを固定する。

## Device endpoint activation（#190 S1-dev）

StorageOS へ virtio-blk を渡すため、#163 の入力有効化経路のうち device の種類に依存しない部分を
OrchestratorOS の `iommu_bootstrap/endpoint_*` に置く。

- 共通の部分：Root controller（`endpoint_controller`）、queue program（`endpoint_queue`）、PCI
  config・BME・guard（`endpoint_device`）、queue RAM（`endpoint_ram`）、receiver の lease
  （`endpoint_receiver_queue`・`endpoint_receiver_refusal`）、手順 step 0〜23（`endpoint_witness`）。
- Display の観測 window と停止の parent lifecycle は `input_target` と `input_lifecycle` が所有する。
  PCI window の projection と回収では、対象プロセスごとに同じ owner を使う。
- device の種類は `endpoint_class.rs` の表 `EndpointClass` の行で表す。
  - 行が持つもの：vendor/device id、台数、binding の purpose、binding を受け取る pid、driver
    features、通常の queue、qualification の queue、IRQ route の要否。
  - 現在の行：INPUT（0x1af4:0x1052、2 台、eventq 0、statusq 1）、GRAPHICS（0x1af4:0x1050、0 か
    1 台、controlq 0）、STORAGE（0x1af4:0x1042、0 か 1 台、StorageOS pid 3、requestq 0）。
  - IOMMU root は 1 つで、cohort は表の順に member を並べる。
- 起動順：STORAGE を発見した場合、native bootstrap では検証用の DiagnosticsOS を先に作成する。
  この作成順の依存関係は、実行時の `storage.mount_complete` と各 service の readiness から独立する。
  StorageOS の作成は、同じ cohort の denied window、block の positive window とその回収、
  activation commit の完了を待つ。未完了は pending、失敗は fail-closed とする。
- デバイス投影：検証完了後の binding と PCI window を、作成された StorageOS の同一 Root に束ねる。
  `BOOTREC_STORAGE_TRANSPORT_V1` はバインド先の namespace、endpoint と BAR 内の範囲を伝える。
  起動時の `QUERY_SELF_WINDOW` で実際の投影と照合する。
  StorageOS がその window と PCI IRQ receipt を検証し、当該 binding の IOVA で queue を構成する。
  完了の検証には、同じ run の ACK 済み KLog2 と KGAUTH01 の commit・再起動読戻しが必要となる。
- 待機の条件 `NextWake`：`service_input_lifecycle` は手順の結果に加えて、次に進める条件を返す。
  - `now`：今回進んだので、その結果を読む段（Display readiness、native creation、cleanup）を待たずに回す。
  - `tick`：doorbell の無い memory を読む。次の timer tick に回す。
  - `events`：待つ waitset bit。停止要求は EventTx の signal で、この process には `WAITSET_IPC_STOR` として届く。
  - 3 つとも無ければ、待つものはない。
  - native bootstrap の driver は `next_wake` で同じ形を返す。wait loop を event 駆動にする変更
    （#164）が読むまでは host test 専用である（`dead_code` は deny）。
- doorbell の無い読み元：DiagnosticsOS の export mailbox と receiver の返信 page、receiver の lease
  越しの used ring、観測者の ACK page、receiver が自分の access を持つ間の Kernel の延期。
  - doorbell を足したときは、その step の条件だけが `events` に変わる。
- 表と待機の条件は libOS の policy と scheduling の入力である。capability も acceptance も与えない。

## Atomic cutover order

1. 旧実装不在、ABI番号保持、両arch ENOSYSをsource-contract testで固定する。
2. OrchestratorOSに `storage.service_endpoint.v1` lease発行・失効を実装する。
3. StorageOSとclient libOSにbounded `storage.request_channel.v1` を実装し、generic
   IOMMU/capability authorityだけでpositive/negative corpusを閉じる。
4. DisplayOS、LinuxCompat、IOOSを新endpointへ一斉移行し、旧syscallへのcallsiteを0にする。
5. 同じcommitでKernelのnamespace grant、DMA attach/fetch/copy、wait-resume share、
   `SYS_STORAGE_GET_PID`、fixed service PID例外、storage専用pending/completion queueを削除し、
   全番号をENOSYS tombstoneへ切り替える。
6. `storage_pid()` と固定PID定数のproduction referenceが0であることをboundary gateで固定する。

旧経路と新経路を同時に成功扱いする期間は設けない。移行前は旧経路のみ、切替commit後は
新経路のみとし、substrate不足はtyped blockedで閉じる。legacy queue、PID fallback、
namespace fallback、host-side proxyへの暗黙fallbackは追加しない。

## Required tests

- Positive: exact endpoint generation、namespace cap、DMA capでrequest/completionが一往復する。
- Missing authority: missing service lease、wrong holder、wrong namespace、wrong DMA owner/rightsを
  queue mutation前に拒否する。
- Lifecycle: stale/revoked generation、service restart、client exitでleaseとcursorが回収される。
- Transport: sequence gap、reorder、duplicate request/ACK、credit exhaustion、ring full、resetを
  fail-closedにし、loss/invalidation receiptを生成する。
- Device queue: shared avail tamper、used gap/reorder、unknown status、wrong length、head replayを
  mutation-zeroまたはtyped quarantineで拒否する。descriptor inventory枯渇時はexact reset後の
  新incarnationだけが再利用でき、delayed-zero resetとnever-zero resetを実device lifecycle
  slotで検証する。
- Bounds: offset+length overflow、unaligned/out-of-range DMA、oversized descriptorを拒否し、
  allocationやcopy effectを残さない。
- Legacy rejection: 旧storage syscallは両arch ENOSYS、旧実装/callsite/fixed PID例外は0、
  diagnostic fallbackはacceptance verdictを変更できない。
- Proof: KLog2 / Contract VM artifactをrun identity、channel generation、digestへbindし、
  screenshot、serial text、host-only smokeをrelease proofへ昇格しない。

## Completion and rollback

Complete条件は、新channelのguest一次証跡、全negative corpus、旧callsite 0、両arch tombstone、
boundary-policy greenが同じrevisionへbindされること。途中段階やbuild greenだけではcompleteに
しない。rollbackは切替commitの `git revert` のみとし、runtime compatibility shimや旧番号の
再有効化は行わない。
