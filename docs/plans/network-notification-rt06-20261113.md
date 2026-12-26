---
doc_id: PLAN-NETWORK-NOTIFICATION-RT06-20261113
type: plan
status: in_progress
owner:
  - networkos
  - linux_compat
  - kernel
  - xtask
version: 2026-11-13
source_of_truth: docs
applies_to:
  - libraryOS/networkos/src/**
  - libraryOS/linux_compat/src/net/socket/**
  - kernel/src/event/tx.rs
  - libraryOS/linux_libos/src/image/inet.rs
related_tests:
  - libraryOS/linux_compat/src/net/socket/api.rs
  - libraryOS/networkos/src/ipc_only.rs
  - kernel/src/event/tx.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: pending
replaced_by: null
generated_from: null
---

# RT06: response notification を現 Linux caller へ接続する

Linux ソケットの移設後の呼び出し元は `libraryOS/linux_libos/src/image/inet.rs`。以下は RT06 作業時のカーネル内アダプターを基準とした記録。

RT07 の socket FSM 統合と v0 退役は含めない。

## 境界と切替

- 現 Linux caller は Kernel 内の既存互換 adapter。libOS initializer を修正しても
  この caller には届かない。Kernel 変更はこの一次情報に基づく notification
  capability の機構接続だけに限定する。新しい socket demux / retry / protocol
  state machine は追加しない。既存の pending request / trace identity を使う。
- EventTx の生成・自己宛て target・正確な PID generation・cap publication custody
  を再利用する。producer への delegation と公開を完了してから request を発行する。
  failure prefix は capability と resource の custody を巻き戻し、半公開を残さない。
- response header の owner / namespace と EventTx の owner / target を一致させる。
  generation / header / alias / capability query が不正なら、request consumption と
  response publication を拒否する。通知失敗後の entry は poison で無効化する。
- 複数 Linux thread の既存応答振分けは維持する。R を持つ実際の waiter は EventTx の
  世代付き購読へ登録し、取消で解除する。resource retirement は観測者を起こし、
  notification counter を増やさず失効を伝える。通知 capability は slot の owner
  に結合し、応答の一致判定は既存 req_id / trace_id が担う。owner handoff では旧通知を
  継承せず、空 ring と pending の既存条件を確認して新 owner の通知へ切り替える。
- request consumption は両 backend の採用済み socket-state owner に結合する。
  通知の再取得が新しい header owner へ cache を切り替えても、古い namespace の
  state で新 owner の要求を処理しない。handoff 前なら未消費、消費との競合は
  response lane を fail-closed にする。
- 購読は登録時に R から導出する wake 専用の観測権とする。cap の削除後も
  取消・resource retirement・PID retirement までは wake できるが、応答読出しは
  live cap の再検証を要求する。timer IRQ の配送は CapTable lock を取得しない。
- VirtioNet / IPC-only は同じ server transport の admission / response push を使う。
  APP_SLOT 番号で成功規則を変える分岐と notify 不要 response API は撤去する。
- 応答は毎回 EventTx へ signal し、rate / burst による抑制と coalescing は機構側へ
  一元化する。queue が非空の間に参加した waiter にも通知する。
- 正常送受信、cancel、同一 owner の retry と owner handoff を実コードで検査する。
  native libOS client の初回起床は後述の admission doorbell が担う。Linux APP_SLOT
  request は Kernel adapter の既存 waitset signal を使う。

## 証跡と停止条件

### native bootstrap の共有ページ供給

同一 guest の初回 probe は SpawnResponse failure で停止した。
service 起動前の診断では Root の minimal BootInfo に旧固定 xchan pool がなく、
service grant resolution が NotFound になっていた。旧 allocator の固定 PFN を
参照する Kernel adapter と、rights だけで最大連続領域を選ぶ libOS caller も
native resource supply と接続していなかった。

Root libOS の NativeResources が SharedData の連続 12 ページを一度だけ確保し、
既存の allocation / claim receipt とともに保持する。BootNetSocketCapsV1 は
論理 slot、CAP_ARRAY の範囲、全 token の digest を記述する。record 自体は権限を
付与しない。NetworkOS へ全 3 slot、Diagnostics へ slot 2、明示 admission 済み
UserPosix caller へ APP_SLOT 1 を渡し、それぞれ NET domain の resident grant と
一致させる。DMA grant、Display projection、任意の dynamic caller へは混ぜない。

既存 Kernel Linux adapter は caller と NetworkOS の resident capability snapshot
を generic shared-page identity 機構で比較する。正確なページ数、連続性、権限、
namespace、live token、subset offset が異なる場合は拒否する。socket FSM や
allocation policy を Kernel に追加せず、caller-zero の固定 PFN getter を除去する。
v0 の caller と退役は RT07 に残す。両 peer の v1 mapping は同じ UC 属性とする。

resident snapshot の取得失敗・欠落・geometry・権限・認証失敗は型で分ける。
既存 Linux adapter は対応する ENOMEM / ENOTCONN / EINVAL / EPERM / EACCES を
返し、backend が無いという Optional result に潰して別の socket 経路へ流さない。
保留中 request も同じ失敗で終了させる。成功条件と capability の検証は維持し、
Kernel に再試行や追加の socket state machine を入れない。

bind 後に要求 EventTx が NET domain へ公開される既存 libOS 経路を確認した。
domain は resource kind ではないため、generic shared-page 照合は RAM だけを
operand にし、同じ domain の EventTx をページと誤認しない。追加 RAM や通知に
置換された欠損ページは拒否する。v1 の要求・応答通知の delegation は
EVENTTX_OBSERVE_V1 の正規 PID-domain 契約にそろえ、データページは NET に保つ。
v0 の現行 caller とその退役は別段階のままとする。

loopback の宛先判定は外部送信の許可判定より先に行う。127/8 と ::1 は root を
含む全 namespace で既存の namespace 内 queue へ送り、NIC へ外出しない。
root の非 loopback 外部許可と非 root の外部拒否は維持する。これは NetworkOS の
route policy であり、Kernel の通知機構や socket 状態機械には追加しない。

Native negative corpus は descriptor 欠落・破損・alias・過剰権限・token drift、
異なる domain、重複 delivery、role 外 projection、DMA alias、部分 allocation failure。
実 guest closure は後述の request / response / wait / resume と同一 run の完全性を
別途要求し、この native 検査のみでは成立しない。Rollback anchor は `5baa313d4`。

Contract は v1 doorbell-required。State before は APP_SLOT だけ通知欠落でも成功。
Missing transition は client capability creation / publication / binding。
既存 NetworkSocketRequestConsumed / NetworkSocketReceipt / waitset readiness を
同じ実行の req_id / trace_id / owner に結合する。live は #196 の待機変更と統合した
guest で request、consume、response、resume と ArtifactStream completeness を要求する。
host tests、serial、screenshot は live acceptance に使わない。

Negative corpus: missing / invalid / aliased notify、owner change、queue full、
signal failure、cancel。両 backend と production transport を対象とする。

Effect class は local implementation と bounded diagnostic / contained verification。
Authorization mode は user-requested RT06 completion。Evidence root は
`out/review/issue165-rt06-complete/`。Rollback anchor は `757831b`、回帰確認時は
`git revert`。preference / trust / memory mutation なし。release proof / direct merge は false。

`descendant-contained` の boundary-policy 固定 Containerization 入口は PR #215 で
接続する。元の `containerization_lifecycle_command_shape_invalid` は、host の Cargo
コマンドが許可された固定 VM workload grammar に一致しなかったための pre-exec 拒否である。
検査を VM 内で実行し、missing / wrong command / wrong source / timeout / cleanup failure
を拒否する。診断 receipt を昇格せず、ネットワークの同一 guest closure とは別に検証する。
正確な採用 head、コマンドと結果は PR の検証欄および source-bound artifact に保持する。

## Registered close and request dispatch integration

The IPC-only window accepted caller one,
then caller two failed bind. Explicit close can publish an unanswered request
and return before the owner exits. The next owner cannot adopt that request.
Another run also captured an exact correlated service
wait with EBUSY; successful payload transfer alone does not close this gate.

Connect explicit close to the existing pending RPC / notification completion.
Detach its final fd once using existing reference custody. A delayed response
must never inspect or modify a reused fd. Req/trace/opcode, socket identity
and notification advancement remain mandatory. Remove the old direct service
switch, handoff lease and repeated polling; request publication signals IPC_STOR
and the existing registered pending return owns resumption. No new socket FSM,
timer fallback or retry policy belongs in Kernel.

General exit/cancel resource retirement remains distinct from explicit close.
Evidence: two actual callers, owner handoff after close, counters, wait return,
terminal and durable ACK in one guest. Invalidations: duplicate close, shared fd,
wrong response identity, wait error and signal failure. Rollback anchor b32de1739.

The c5954899e guest exposed the unmigrated saved-context boundary: bind returned
its original fd (3), recorded by FailureDiagnosticV1, rather than a completion.
Connect the existing prepare_local_registered_syscall_context before request
publication, preserve it through exact blocked-wait registration, and transfer
it to the canonical trap-return owner. Synchronous/error exits cancel only that
local revision. This reuses the registered-exit mechanism; no completion is
inferred from a scheduler switch. Guard tests mutate save/order/transfer/cancel.

## RT06 review: implicit-Bind send and native bootstrap admission

Review of #212/#238 found two control-flow gaps that the IPC-only probe did
not reach (it binds explicitly and uses the Kernel adapter only).

1. Implicit-Bind send. A first send on a never-bound UDP socket published a
   Bind; a deferred Bind response completed the send syscall with 0 and
   published no Send. The adapter now sends with sock_id 0; NetworkOS binds an
   ephemeral socket together with a delivered Send and answers its id, which
   the Send completion records. A registered resume only completes and never
   publishes another request. Accounting: burndown plan, 2026-11-14.
2. Native bootstrap wake. NetworkOS publishes a client's request doorbell only
   after it finds that client's request header, and a native client had no
   capability that wakes NetworkOS before that. With an event-only NetworkOS idle
   (#196) a native client that starts after NetworkOS parked never ran.

Admission doorbell contract (libOS only; no Kernel mechanism is added):

- NetworkOS creates one self-targeted EventTx, grants it to the Root, and
  writes it into every served slot's response ring trailer
  (`NetSockAdmissionDoorbellV1` at `NET_SOCK_V1_ADMISSION_DOORBELL_OFFSET`, the
  span between the last entry and the tail canary; ring geometry is unchanged).
  Publication grants nothing; signalling needs the delegated capability.
- The Root validates the published doorbell (owner and target are NetworkOS)
  and delegates it, PID domain, in the spawn grant plan of every native socket
  client. A dynamic APP_SLOT client is refused while it is unpublished. A
  reserved service created before NetworkOS ran (DisplayOS) is delegated by the
  Root's native bootstrap service step once NetworkOS published, followed by one
  signal; a NetworkOS failure never blocks that service's creation.
- A native client signals the doorbell after publishing its request header
  (initial init and owner re-init) and after an enqueue while its request
  doorbell is unpublished. A refused signal (delegation pending) is counted and
  covered by the Root's post-delegation signal; a corrupt trailer fails closed.
- Effect class: local implementation. Authorization: user-approved design
  (Root delegation, 2026-11-14). New authority: one wake-only EventTx per
  NetworkOS instance, held by the Root and native socket clients. Rollback:
  `git revert` of the admission commit; the Linux adapter path is unaffected.

- Root wake (user-approved, 2026-11-14): the Root creates one wake-only
  EventTx of its own and delivers it only to NetworkOS (PID-domain grant plus
  the `BOOTREC_NET_ADMISSION_NOTIFY_V1` token). NetworkOS signals it right after
  each publication, so a Root that waits only for events (#196 slice 5) still
  runs the deferred delegation. A missing record is a structured diagnostic and
  the deferred delegation stays visible; no periodic rescue is added.

Residual: NetworkOS restart re-publication reuses the same signal, but
re-delegation to clients that already hold a retired doorbell is not covered.
Live evidence for the native client library (NetworkOS parked first, native
client second; owner re-initialization) requires a native caller in the fixed
guest window and is a separate gate.
