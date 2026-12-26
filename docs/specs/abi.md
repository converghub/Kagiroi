---
doc_id: SPEC-ABI-V1
type: spec
status: active
owner:
  - abi
  - kernel
version: v1
source_of_truth: docs
applies_to:
  - abi/src/**
  - kernel/src/**
  - xtask/src/cmd/abi_docs.rs
related_tests:
  - abi/src/proc.rs
  - abi/src/initial_image_export.rs
  - abi/src/syscall.rs
  - abi/src/execution_creation.rs
  - kernel/src/sched/execution_creation.rs
  - kernel/src/sched/execution_retirement_core.rs
  - xtask/src/main.rs
  - xtask/src/cmd/verify.rs
  - xtask/src/cmd/boundary_policy.rs
supersedes:
  - docs/abi.md
validated_at:
  commit: 298e8d6520d4b46646fb5598c74f53b02f24e7dc
  ci_job: local-source-review
replaced_by: null
generated_from: null
---
# Exo ABI
最終更新: 2026-07-24 (JST)

## 0. この文書の目的と位置づけ
- Exo-ABI v0.1 の **正規仕様** と拡張計画/実装境界を一冊に整理する
- 正規性: v0.1 仕様（Part B）が **最終参照**。計画/草案は明示的に分離する

## 1. TL;DR
- 正式仕様は Part B（Exo-ABI v0.1）。拡張計画・草案は Part A/E
- resID / Capability 仕様は Part C/D に統合し、Part D は現行実装（Cap v0.2）と一致させる
- SPEC_HASH 一致が本番の必須条件で、フォールバックは縮退/ブート失敗のみ

## 1.1 実装同期注記（As-Is）
- 検証コミット: `fd054a6b29b8f82e5d0dd61b58e8c5a01df7a83c`（2026-02-28）。
- ABI 番号は `abi/src/syscall.rs` を正とする。raw IOMMU syscall 570/571 は定数・dispatch・libOS adapter を削除して未割当てとし、572 以降の現行 surface を `xtask` テストで継続検査する。
- `feature_bits` と実装挙動（Handled/ENOSYS）の整合は `xtask` テストで継続検査する（lease/commit/cache_maint/linux_forward/pinned_mapping_lease）。
- `feature_bits` は `abi::version::exo_abi_feature_words_for_arch()` を SSoT とし、arch ごとの主要機能差（lease/commit/cache_maint/linux_forward/pinned_mapping_lease）を表現する。可否は `exo_abi_query` を優先参照すること。
- 2026-02-28の履歴上のABIは `major=0x0001 / minor=0x0011`。minor `0x000E` の PinnedMappingLeaseV1 syscall 605 / feature bit 11 は予約のまま両 arch で off、minor `0x000F` は `SchedPreemptEventV1` QUERY/ACK 609/610 / feature bit 12、minor `0x0010` は initial-image delivery/reconcile syscall 617..624 / feature bit 13 を追加した。bit 12/13 は対応するgeneration-safe mechanismが実装済みのaarch64だけがadvertiseし、x86_64は明示`ENOSYS`とする。minor `0x0011`はproducer-isolated SPSC grant、execution-lifecycle制御面、local-projection correlation wire、rights、budget、type `0x08`を凍結したが、`EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1` bit 15は両archともoff、protected-endpoint surface 625..631は両archとも明示`ENOSYS`であり、runtime activationではない。次のproduction cutoverはminor `0x0012`でsyscall 608をV2単一wireへ置換し、両archのexact BootInfo read-only sealを含む全protected-endpoint条件とproduction origin `0 -> 1`を同一snapshotで閉じた場合だけbit 15を両archでonにする。
- storage legacy syscall（`SYS_STORAGE_IPC_SUBMIT` / `SYS_STORAGE_QUEUE_DMA_INFO` / `SYS_STORAGE_QUEUE_DEBUG_SLOT` / `SYS_STORAGE_COMPLETION_{PUSH,POLL}`）は x86_64/aarch64 とも ENOSYS。
- B2.3A4.0はlocal `ExecutionCreationV1` record/FSM、A4.1はinitial-image production createと
  opaque `ENV_CREATION_PHASE_*` admission mirrorを一つのclosed publication transactionへ接続した。
  clone/thread creationはA4.2まで未接続である。

## 2. クイックインデックス
- Part A: 概要 / 拡張計画 / 実装境界 / 不変条件
- Part B: Kagiroi Exokernel — Exo-ABI v0.1（正規仕様）
- Part C: ResID 仕様（統合）
- Part D: Capability Model v0.2（gen/key_id/expiry）
- Part E: Drafts（MemObj/Cap-Range/Damage Ring/Fence）

---
# Part A. 概要 / 拡張計画 / 実装境界 / 不変条件

## Exo-ABI 概要と拡張計画  
最終更新: 2026-01-07 (JST)

## 1. 参照元
- 正式仕様: `docs/specs/abi.md`（v0.1）。Syscall 番号・resID フォーマット・Capability モデルが最新の参照元。

## 2. 拡張計画（実装中/計画段階）
- **Domain/SpawnRequest/KEX**: 起動・隔離・権限付与の上位境界を SpawnRequest に統一し、ELF/PE/OCI は Importer として正規化。設計は `docs/specs/spawn_kex.md` を正とする。
- **ExoAbiHeader + TLV + feature bits**: BootInfo を TLV 化し、共通 ABI ヘッダ (`ExoAbiHeaderV1`) と `SYS_EXO_ABI_QUERY(581)` を追加。未知 record/field を skip して後方互換を維持する。
- **Lease/Visible Revocation**: ABI として `SYS_EXO_LEASE_{POLL,ACK,QUERY}(575..577)` / `SYS_EXO_LEASE_STATS(580)` を定義。x86_64 は実装済み、aarch64 は dispatch 配線済みだが現状 ENOSYS 応答（2026-02-28）。`exo_grant(..., out_lease_id!=NULL)`（CAP_D の opt-in）で lease_id を発行し、`exo_revoke(..., lease_id, deadline_ticks, flags=0)` で **Revoking** を開始する設計自体は共通。
- **Doorbell rate-limit (EventTx)**: v0 実装では `SYS_EXO_EVENT_CREATE(572)` / `SYS_EXO_EVENT_SIGNAL(573)` / `SYS_EXO_EVENT_QUERY(574)` を追加し、resID `type=0xD (EVENT_TX)` にトークンバケット上限柵を提供する。tokens==0 の間は **通知だけ抑制**して pending を保持し、refill 時に **1 回だけ coalesce** して通知する（詳細は本書）。
- **pt_commit(MapTx)**: ABI として `SYS_EXO_PT_COMMIT(578)` を定義。x86_64/aarch64 とも実装済み。
- **IOMMU / DMA influence**: raw `iommu_map/unmap` syscall は retire 済み。exact page capability から作る DMA registration と、今後の endpoint/domain/binding authority V2 だけを公開境界にする。production IOMMU activation は V2 completion まで `Disabled` で、DMA capability publication は fail-closed する。
- **Namespace fail-closed**: 未バインド PID の root fallback を廃止し、`unbound` という最小権限 namespace へ落とす（互換が必要な場合も短寿命 bootstrap lease のみ root を許可）。
- **Capability v0.2 (gen/expiry/key_id)**: cap MAC を ResTable の `meta={gen,key_id,expiry}` にバインドし、`release/revoke` の `gen++` により旧 cap を即失効（fail-closed）。MAC は本書の式に準拠。
- **Spec→Codegen 連携**: KXPS/KIR-X の生成物を boot 時の初期 cap/quotas/bindings に適用し、**SPEC_HASH 一致を強制**する。本番では未生成/不一致は縮退かブート失敗のみ。
- **Power / ACPI 最小公開**: ACPI テーブルの公開を **値の列挙に限定**し、BootInfo TLV (RSDP/Tables) を運用実装。サスペンド/レジュームは libOS がオーケストレートする（詳細は Part E）。

### 2.1 ordinance kernel への移行で重視する安全ギャップ
- IOMMU design/00 の PID/device-kind domain 推定、default/first-pool fallback、implicit endpoint attach、VT-d backend、aarch64 software-journal selftest は削除済み。virtio-iommu transport implementation は残るが production activation ではない。replacement は `docs/plans/iommu-endpoint-domain-authority-v2.md` とし、完成まで両archとも `Disabled` である。doorbell rate-limit（EventTx）は v0 実装済み（self-target のみ）。
- 次のギャップ: EventTx は libxchan/Orchestrator の既定 IPC 経路へ接続済み（receiver-driven: self-target EventTx を grant）。Unlock storm / interactive priority の回帰は EventTx generation、token accounting、gate release、latency sample を bind する structured KLog2 / typed receipt と Contract VM で検出する。
- lease v0 の制約: upcall は poll 方式。deadline は tick 基準（実時間ではない）。owner==consumer の場合は teardown を先行し、owner!=consumer の場合は cap_table 除去のみ。
- Capability v0.2 は実装済み（gen/key_id/expiry にバインド、meta 無しは fail-closed）。鍵ローテ運用（`key_id` の更新計画）や短命 expiry の実運用は後続。
- Namespace root fallback: `create_env cfg=NULL → root` は **廃止済み**（cfg==NULL/len==0 は unbound へ fail-closed）。
- Spec→Codegen フォールバック常態化: SPEC_HASH 強制と validator 前置で「憲章と実行系の乖離」を許容しない運用へ移行する。

## 3. 現行の実装境界
- Namespace V1 + Namespace ACL（KXPS→gen→kernel）。既定は unbound/inherit の fail-closed（暗黙昇格なし）。複数バージョンは未実装。
- IOMMU: V1 activation と raw map/unmap surface は retire 済み。Kernel は hardware endpoint/domain/binding resource と exact transaction mechanism だけを持ち、service placement policy は OrchestratorOS/libOS が担う。`IommuActivationReceiptV2` と KLog2 verifier が完成するまで hardware enforcement を advertise しない。
- ABI minor `0x002B`: syscall647の同一Root/nonce/device requestへ独立normal denied window/ARM/STOP/read-only auditを追加する。strict NoFaultとdiagnostic FaultAuditV2は変更せず、全retained mapping-fault batchとguard不変を明示する。途中状態・audit dataは通常DMA/HardwareEnforcedのauthorityではない。
- ABI minor `0x002C`: syscall645へRoot/nonce認証付きの読取専用evidence操作を追加する。実Frame/CPU-write seal下のRAM前後観測と、実ARM/STOP・sealed窓・known MAP/UNMAP/退役を元候補に保持して384-byte summaryへ束縛する。physical-table readback、epoch、activation-complete、release flagsはadvertiseしない。
- ABI minor `0x002D`: syscall645 opcode4は認証済み元Rootの592-byte拒否監査を返す。実syscall646の6種拒否をpending-before-effect、元errno、同一owner/address/backendとoperational-state不変で記録する。opcode3は416-byte evidence（wire kind4）へ監査count/mask/SHA-256を束縛する。監査はMAP authorityを与えず、epochと通常DMA有効化は引き続き未発行。
- ABI minor `0x002E`: syscall645 opcode5は同一Root候補の完全な実証跡・退役済みroute/journalと実used frontierを再検証し、96-byte receiptの出力後にprivate committed ownerへ一度だけ移す。nonceをnoncycling domain epochへ束縛し、通常DMAは各Binding custodyとsubmit直前に同じepochを再検証する。AArchのcaller-zero global mode入口は削除し、他BindingやGPUへの暗黙拡張はしない。
- ABI minor `0x002F`: syscall645 opcode6は元のRoot/nonceを認証する読取り専用 NormalDmaAudit（2352 bytes）を返す。最大16件の通常DMA command/Binding/epoch/holder/page identityに、MAP ACK・実Cap公開・UNMAP ACK・実資源退役の四つの事実を別々に記録する。容量はCOMMIT出力前に確保し、欠落・重複・未知effect・容量喪失はcompleteにしない。通常641/revokeの権限と容量、quarantine寿命を変更しない。
- ABI minor `0x0030`: AArch syscall648はcallerのactual active DMA Capを入力に、保持Binding/epoch/target address-spaceを再認証して単一region endpointのBME ENABLE/DISABLE/OBSERVEを行う。88-byte Observationはデータのみで、ENABLE時の実domain routeはexact一件、on/unknown中はDMA RES pinとdomain MAP/UNMAP拒否を保持する。DISABLEの実offと出力成功後だけpinを解放し、未知ownerのDropは解放にならない。未開始siblingのoffは実PCI読取りが必要で、観測後の競合は実REVOKE guardで拒否する。IRQ/GPU複数regionの権限を暗黙追加しない。
- ABI minor `0x0031`: syscall645 opcode7 `RETIRE_COMMITTED` は元のRoot/nonceと現在の通常DMA全ACK・実Cap/RES退役・BME既知off・holder/projection解放を確認し、実backend fenceと現在auditを144-byte RetirementReceiptへbindする。成功した出力公開後だけcommitted ownerを外し、epoch tombstoneで同bootの再activationを拒否する。候補ABORTとは別契約で、未知出力・途中失敗は再実行せず保持する。
- ABI minor `0x0032`: syscall648の単一wireはRequest V2（40 bytes）、Observation V2（112 bytes）へ置換する。ENABLEはactual DMA Mとtarget-owned IRQ Xを同じCAP batchで検証し、firmware由来level INTxのexact binding/root/incarnation/ring generationへ束縛する。BME有効中/未知はDMAとIRQの両RES依存を保持する。通常機器専用のimmutable PCI commandはBME onとINTx enableを同時にreadbackし、DISABLEは元commandのexact復元を確認する。別endpointのquarantineは各retained ownerの安全STOPを妨げず、再ENABLEと候補/probeの制限は維持する。terminal RequestのIRQはzero固定、旧V1 wireは拒否する。GPU複数regionの契約は含まない。
- ABI minor `0x0033`: AArch syscall650はRAM Sourceのactual R+D/RES/incarnationを認証し、R-only signed previewをdataとして返す。PUBLISHはactual unprepared Creating Root/creator、実sealから保持したinput/final BootInfo commitment、宣言R token、target vacantを同custodyで確認して一度だけ公開する。Request112/Reply120bytes、inputとKernel追記後のsealed digestは別fieldであり、preview/呼出し側digestだけでは権限にならない。Root full escrow、一般CLAIM/503 exact性は保持する。x86は現時点でENOSYSで、role配送と外部mapping ceilingのlive検証は未完了。
- ABI minor `0x0034`: bit33/34は既存AArch syscall643/644のauthenticated EventTx projection/observe機構の利用可否を広告する。Source Dとactual target Root Mの同batch/namespace/RES認証、PREVIEW data-only、hidden PUBLISHのcopyout後commit、exact epoch WITHDRAW、R holderによる実stats観測を維持する。機構広告はserviceのtarget consumption・入力・親退役・live closureを意味しない。x86とunknown archはoff、x86 dispatchはENOSYSのまま。libOSのABI/header/feature必須guardは削除せず、Binding delegation予約bit32もoffを保持する。
  ABI minor `0x0031` のBootInfo `0x0018/0x0019` は実DTB・PCI pin・firmware digest・source/targetにbindしたPCI IRQ grantとtyped探索結果を運ぶ。X|Tの実RES所有者移管後、AArch syscall649で同bound owner/root/incarnation/ring generationのOBSERVE・level REARM・RETIREを行う。IRQ pinはGIC効果前から保持し、RWP/ISENABLER既知offと退役出力成功までT移管を拒否する。未公開prefixもexact target寿命に保持する。初期pairの新IRQ依存は未対応のままpreblockedで、Display ISR/PCI INTxとBMEの明示連携はminor `0x0032` で実装・host検証済みで、実target到達・実入力証跡は未確認である。
- doorbell rate-limit（EventTx）v0 は実装済み（self-target のみ）。Capability v0.2（gen/expiry/key_id）と pt_commit(MapTx) も実装済み。lease/commit は ABI 定義済みで dispatch parity は揃ったが、aarch64 は現状 ENOSYS 応答（575..577, 579, 580）で意味実装 parity は未収束。
- IRQ リングの登録には x86_64 / aarch64 ともに `exo_bind_irq2`（538 番）を使う。旧 `exo_bind_irq`（506 番）は両方で `-ENOSYS` を返す。

## 4. 不変条件（Invariants）
- doorbell は token bucket の rate/burst 上限を超えて IRQ を発火しない。tokens 枯渇時は pending を保持し、refill で coalesce 通知する。
- lease は deadline 以内に Revoked へ到達する（v0 は tick deadline + teardown(可能なら) + cap_table 除去）。Capability は ResTable の gen/expiry にバインドされ、meta 無し/期限切れ/世代不一致は fail-closed で拒否する。
- 未バインド principal/PID は unbound namespace に拘束され、root へ暗黙昇格しない。
- SPEC_HASH 不一致の生成物は本番で適用しない（縮退かブート失敗）。
- `commit(tx, cert)` は単一裁可点として `SPEC_HASH` / `constitution_hash`、verifier-computed `tx_hash`、V2 では verifier-computed `witness_hash` にバインドされる。current apply は `kind==MapTx` のみで、汎用 mutation acceptance（IOMMU/Event/CapGraph/StorageCommit）は後続の作業とする。ECK-B1 では DMA witness の wire 型を `abi::iommu` に固定したが、Kernel の汎用 `commit` acceptance へ昇格するのは v1+ である。

## 5. 関連ドキュメント
- `docs/specs/spec_codegen.md` — KXPS/KIR-X/CEGIS/Codegen
- `docs/architecture/as-is/runtime.md` — 非ブロッキング mainloop, waitset, scheduler
- `docs/architecture/as-is/orchestrator.md` — フェンス管理と gate 解放
- `docs/architecture/as-is/network_ipc.md` — UDP socket API v0/v1（shared-mem ring）
- `abi::proc_ipc` — 最小 proc IPC（shared page + doorbell, PIPC v1）

# Part B. Kagiroi Exokernel — **Exo-ABI v0.1**

## Kagiroi Exokernel — **Exo-ABI v0.1**

> **目的**
> 
> * カーネルが担保するものを *資源の保護* と *安全な多重化* に絞る
> * カーネルに **抽象 (ファイル, ソケット, TTY …) を新しく導入しない**。いまカーネルにあるものは [全体設計の A1.6.2](../architecture/as-is/architecture.md#a162-いまカーネルにあるもの) に示す
> * 本文は「ユーザランドに開示される *最低限の機械語インタフェース*」である
> * これを超える機能は **Library OS / アプリケーションが自律的に構築** する

---

## 0. バージョニング

| フィールド                              | 意味                           |
| ---------------------------------- | ---------------------------- |
| `EXO_ABI_MAJOR` = `0x0001`         | 後方互換を破る変更時に +1               |
| `EXO_ABI_MINOR`（現在値は `abi/src/version.rs`） | バグ修正・追加 syscall / capability envelope 時に +1 |
| `CPUID` Leaf `0x4B474F52 (“KGOR”)` | `EAX`=major, `EBX`=minor を返す |

ユーザ側は起動時に `cpuid` で ABI を検証し、不一致なら自己終了して構わない。

Minor `0x003E` のbit 40・41はそれぞれ全online CPUのEL0 SHA-1とLSEを保証する。IOOSはLinux AArch64の `AT_HWCAP` bit 5・8へ独立に写す。SHA-1はEL0 SIMDも検査する。新たなCPUは既に公開した全機能を満たす場合だけ参加できる。

Minor `0x0041` の AArch64 syscall `SYS_EXO_BOOT_WALLCLOCK_BASE_V1`（656）は、物理カウンタがゼロの時点の Unix 秒を返す。6 引数はすべてゼロとし、予約値は `EINVAL` とする。起動時の値を採用できない場合は 0 を返す。この値は同じ起動の終了まで固定する。古いカーネルや未対応のアーキテクチャでは `ENOSYS` となる。IOOS は対応時だけ GNU の読取り専用時計ページにこの値を埋め込み、`CLOCK_REALTIME`、`CLOCK_REALTIME_COARSE`、タイムゾーン指定のない `gettimeofday` で用いる。

Minor `0x0043` の AArch64 bit 46 は、EL0 に戻るたびに `TPIDRRO_EL0` の下位32ビットへ現在の完全なタスクID、上位32ビットへそのタスクの公開識別値を設定することを示す。公開識別値の初期値は自身のIDで、Linux互換のタスクでは、自身のPID名前空間から見えるスレッドグループIDを使う。同じ名前空間のinitは1で、同じグループのスレッドはこの値を共有する。どちらも照会用の値であり、資源の操作には従来どおり capability を要する。IOOS の AArch64 vDSO は `__kagiroi_getpid` で Linux のプロセスIDを返す。この関数は bit 46 がある起動で読み取り専用レジスタを使い、それ以外の起動で通常のシステムコールを呼ぶ。

Minor `0x0047` の `SYS_EXO_RANDOM_BYTES_V1`（661）は、呼出元の書き込み可能なバッファ（x0/rdi）へ1〜32バイト（x1/rsi）の暗号乱数を格納し、成功時に長さを返す。残り4引数は0とする。AArch64は信頼済みブート入力で初期化したKernel生成器、x86_64は利用可能なRDRANDを使用する。入力不正はEINVAL、出力先不正はEFAULT、乱数源が利用不能ならENODEV、x86_64の再試行上限はEAGAIN。ELFローダは初期イメージとexecごとにこの入口から16バイトを得て `AT_RANDOM` を構成する。取得に失敗したイメージは起動されない。

Minor `0x0045` の AArch64 Linux 互換構成では、OrchestratorOS が新規プロセスの初期 UID と GID を指定できる。syscall `SYS_EXO_LINUX_INITIAL_USER_V1`（658）は x0 に対象のルート capability、x1 に初期スタック、x2 に任意の初期 cwd、x3 と x4 に UID と GID、x5 に一時ワークスペースのバイト上限を受け取る。登録された LinuxCompat サーバーに新しいプロセス専用のマウントを結び付ける。他のプロセスに割当済みの場合は EBUSY を返す。両 ID は 1 以上 0xfffffffe 以下とし、稼働中の OrchestratorOS と対象のルート・世代の権限を検査する。既に登録された状態は拒否する。実・実効・保存 ID を最初のプロセスイメージと同時に公開する。古い syscall 603 の引数は従来どおりである。

`SYS_EXO_LINUX_INITIAL_USER_V1` の x5 の bit 62 は署名照合済みデスクトップ要求の NetworkOS ソケットを指定する。カーネルは初期のプロセス世代と資格情報を記録し、最初のソケットを開く際にブラウザ専用スロットの実ページを NetworkOS の capability と照合する。スレッドは同じ権限を使い、別プロセスへの fork と新イメージへの exec ではネットワーク操作を失効させる。署名済み親の直系子には、一度の exec でのみ引き換えられる候補を保持する。IOOS が同一の公開ブート ELF から Chromium のネットワークサービスを読み込み、引数と環境を確認した場合は、`KXCOMMIT` の byte 12 を 1 とする。カーネルは確定時に親と実行ファイルを照合する。子は独自の要求・待機状態を持ち、ネットワークスロットは生存中の親の世代に束縛される。

Minor `0x0046` では x5 の bit 63 で FIDO HID の利用を要求できる。下位ビットのバイト上限は別に検証する。実機を明示的に接続した起動設定と、検証済み Chromium の新規イメージがそろった場合に限り、そのスレッドグループに利用を許可する。別プロセスの fork と exec にこの権限は引き継がない。

`SYS_EXO_LINUX_INITIAL_SERVICE_V1`（659）は、まだ起動していない検証済みの初期 Linux 像へ、公開済みサービスが所有する Unix ストリームの接続先を一つ登録する。x0、x1、x3、x4、x5 は 658 と共通で、x2 はリトルエンディアンの u64 を3個並べた入力を指す。先頭から初期 cwd の文字列へのポインタ（省略時0）、サービス所有者の完全な PID、ソケットの絶対パスの NUL 終端文字列へのポインタである。リスナーを検証した後に資格情報と接続先を一つの初期像に登録する。呼び出せるのは初期像の作成権限を持つ OrchestratorOS だけで、接続時にも登録時と同じリスナー実体が公開されており、所有者が変わっていないことを確認する。



Minor `0x0044` の AArch64 syscall `SYS_EXO_MACHINE_POWER_V1`（657）は、機械の電源を切る（x0=1、PSCI `SYSTEM_OFF`）か再起動する（x0=2、PSCI `SYSTEM_RESET`）。x1〜x5 はゼロとする。EL0 は HVC / SMC を発行できないため、libOS だけでは実現できない。Kernel は呼出元を自分の記録から判定し、公開中の実行世代に属する OrchestratorOS（予約 PID 1。ほかのプロセスには割り当てられない）だけを受け入れる。ほかの呼出元には `EPERM`、不正な操作と予約引数には `EINVAL`、PSCI の経路がない機械では `ENOSYS`、ファームウェアが実行しなかったときは `EIO` を返す。成功したときは戻らない。いつ切るか、何を先に保存するかは Kernel の外で決める。DisplayOS は保存の完了を待ってから、制御要求 `SPAWN_CTRL_OP_MACHINE_POWER`（7）で OrchestratorOS に期限つきで頼む。x86_64 ではこの番号を割り当てず `ENOSYS` となる。

`SYS_EXO_PROC_STATS`（537）の `ProcStatEntryV1.total_ticks` は、AArch64 では PID が実行した時間（1 kHz、`scheduler_ticks` と同じ単位）である。待機（WFI とその前の起床待ち）は含まず、同じ PID で減ることはない。2 回の差を経過時間で割ると CPU の使用率になる。`current_core` と `running_count` は、観測した時点で実行中のコアだけを数える。レイアウトは変わらない。

Minor `0x0042` の AArch64 bit 45 は、全オンライン CPU が EL0 で仮想・物理カウンタと周波数を読めると起動時に確定した場合に公開する。この起動では Linux の単調時計とその絶対期限に `CNTVCT_EL0` を使い、実時間時計は従来の物理カウンタと Unix 秒の基準を使う。旧 IOOS が単調時計に物理カウンタを選ぶ bit 44 は bit 45 と排他的に公開する。旧 IOOS はこの起動でシステムコールを使い、新 IOOS は旧カーネルが bit 44 を公開した場合に物理カウンタを使う。

Minor `0x0040` の AArch64 bit 44 は、参加する全 CPU で EL0 から物理カウンタとその有効な周波数を読めるときに使う。
IOOS は bit 44 または bit 45 を確認した Linux イメージ置換で、ELF 領域とスタックから独立した読取り・実行専用ページを
`AT_SYSINFO_EHDR` に載せる。bit 44 の起動では `__kernel_clock_gettime` が `CLOCK_MONOTONIC` を物理カウンタから計算する。
ページを配置できる空き範囲がない場合はシステムコールで時刻を取得する。


Minor `0x003D` の任意 feature bit 39（`EXO_ABI_FEATURE_AARCH64_EL0_CRC32`）は、起動時の全 online CPU が CRC32 命令を実装し、後から参加する CPU にも同じ条件を確認することを示す。IOOS は確認できた場合に Linux AArch64 の `AT_HWCAP` bit 7 を公開する。

Minor `0x003B` の任意 feature bit 37（`EXO_ABI_FEATURE_AARCH64_EL0_SHA256`）は、起動時に全 online CPU が EL0 で SHA-256 命令を実行でき、以後の CPU 参加でもその条件を守ることを表す。Kernel が各 CPU で確認してから BootInfo と `SYS_EXO_ABI_QUERY` の同じ feature word に公開する。IOOS はこの bit を Linux AArch64 の `AT_HWCAP` bit 6 に対応させる。確認できない場合は従来の FP/ASIMD の組だけを返す。

現行freezeと次のproduction cutoverは次のとおり区別する。

| Minor | 契約 | feature bit 15 |
| --- | --- | --- |
| `0x0010` | initial-image delivery/reconcileまでの直前実装truth | 未定義/off |
| `0x0011` | type `0x08` evacuation後の`PROTECTED_ENDPOINT` kind 1/2、execution-lifecycle制御面、local-projection correlation、BootInfo `0x0012` freeze。625..631は両archで明示`ENOSYS` | 両arch off |
| `0x0012` | syscall 608 V2・唯一のproduction origin・両archのprotected endpoint/BootInfo seal/service-admissionをatomic cutover | 両arch on（全条件同時成立時だけ） |

`0x0011`から`0x0012`への途中で旧608と新608を同時解釈しない。

### Initial-image completed BootInfo and export input — ABI 0x0018

ABI `0x0013` activated the AArch64 UART RX lease and absent-only private-file
mechanisms (feature bits 16/17). ABI `0x0018` replaces the earlier ABI `0x0014`
input envelope: syscall 617 x4/x5 and syscall 623 x3/x4 now carry
`InitialImageCreationInputsV2` pointer/exact length. The other arguments,
raw PID/delivery epoch, and 621/622 reconciliation keys are unchanged. Feature
bit 18 advertises this input contract on AArch64 only; x86_64 retains ENOSYS.

The 336-byte, alignment-8 envelope contains version/size/reserved (offset 0), inline
`NamespaceConfig` (8), base BootInfo pointer (24), length (32), content digest (40),
export kind and zero-reserved fields (72), and a 256-byte inline export request (80).
Null/default input, the old 16-byte namespace and 72-byte V1 grammars, unknown version/size,
nonzero reserved words, invalid namespace, overflowing range, and blobs above
`BOOTINFO_MAX_BYTES_V1` are rejected. Unbound membership is an explicit namespace.
The digest uses the existing `kagiroi.bootinfo-seal.content.v1` domain, u64 LE
byte length, and exact bytes; it is not capability authentication or origin proof.

The Kernel copies descriptor and bounded blob once into fallibly allocated owned
memory before acquiring output MappingLease custody or allocating the target.
It checks actual BootInfo structure, AArch64 identity and input digest, then prepares
any requested bootstrap export before allocating the final BootInfo block. It copies
the final bytes into typed allocation custody, verifies their physical content digest,
and seals the existing read-only/NX mapping exactly once. Output aliases and later
caller mutation cannot change the sealed bytes. No service policy or post-seal
write/reseal mechanism is introduced.

BootInfoLite encodes fixed header fields explicitly with zeroed padding. Updating
the length changes only its four wire bytes; it never rewrites Rust struct padding
over existing committed content.

Both Orchestrator request versions prepare signed-cache bytes and final rootfs/
mount records before IOOS creation. IOOS retains immutable bytes, checks the exact
reserved plan or the dynamic-only class, and binds the final BootInfo digest into
registration domain `kagiroi.initial_image.registration.admission_bound.bootinfo.v2`.
Existing exact target-result validation and cleanup-before-grants remain required.

`INITIAL_IMAGE_EXPORT_NONE=0` requires every request byte to be zero.
`INITIAL_IMAGE_EXPORT_BUNDLE_V1=1` describes exactly seven ordered, nonoverlapping,
page-aligned regions, two local EventTx configurations, at most 134 pages and one
bundle. The Kernel enforces writer isolation and bounds; surface-capture role geometry remains
libOS policy. The 880-byte `BOOTREC_INITIAL_IMAGE_EXPORT_GRANT_V1=0x0013` carries
three CAP_ARRAY ranges (projection R; two EventTx R|W|S), target/root/revision,
allocation/mapping generations and input/identity/local-projection digests. No
page capability, D/T/M right, or token is exported to the host authority page.
The creator base must contain one CAP_ARRAY, no generated export grant, and room
for the 936-byte final growth. The Kernel-generated final BootInfo seal digest
is distinct from the immutable base/request commitment.

Creator-owned bootstrap 623 now prepares the actual seven-region allocation and
mapping journal, two hidden local EventTx resources, and three hidden CapSlots
under its existing unpublished Proc/CapTable owner. Projection kind 3 shares the
type-0x08 monotonic allocator with kinds 1 and 2; it adds one fixed registry slot
(total capacity 258). Its tokens exist only in the target's final sealed BootInfo.
The allocation-free encoder appends the three CAP_ARRAY entries without changing
existing indices and adds the grant before the existing terminator.

The existing publication suffix retains the actual mapping lease and owners before
opening the existing creation admission. Hidden failures roll back CapSlots,
EventTx/projection resources, mappings and physical extents in dependency order.
Retirement closes the actual Proc/admission, preclaims the MappingLease mirror
writer, unmaps only the journal's exact leaves and uses the existing last-root
terminal for the remaining image. Export data backing stays retained until VM
destruction; host ACKs cannot authorize its reclamation or another bundle.

The Kernel-writer region contains a fixed little-endian 4096-byte ownership
description (896 bytes of fields, zero padding). It projects actual root allocation
generation, Proc revision, MappingLease receipt, seven extents and token-free
resource identities. No CapToken, MAC, cap range or local-projection digest is
serialized. A single 128-byte `KAGIROI_INITIAL_IMAGE_EXPORT_ANCHOR_V1` points to
this page and binds its digest. Its tail and page are written before the release
publication word, after the complete bundle enters resident custody. Neither
retirement nor another creation clears or repoints this one-publication anchor.

Publication is not activation. Four physical addresses identify only the existing
creation-admission word and Proc PID/root/revision cells (8/4/8/8 bytes). A host
reader must bind these addresses to the exact loaded ELF's named static objects
and retained RAM generation, then coherently observe admission/revision before
and after PID/root. These cells do not include all execution-introduction fences.
The optional exact-ELF resolver rejects partial/duplicate symbols and invalid
writable segment geometry; it does not itself read RAM or grant host authority.

Feature bit 22 advertises the initial-export mechanism on AArch64 only. The exact
reserved native Display creation requests the fixed seven-region bundle; other
initial images request none. A valid sealed BootInfo without an export record
selects no export, including the existing direct Kernel Display diagnostic lane.
A present invalid record, feature mismatch, or wrong target is an error, never an
implicit retry without export. The requested 623 transaction cannot publish
without its generated grant. Dynamic 617 rejects export requests with EOPNOTSUPP
before output custody or target allocation.

Display uses its native PID syscall and checked sealed grant; Linux syscall 172
is not admitted for the reserved Display process. Artifact publication does not
depend on the separate diagnostic log mesh being ready. The joined host capture retains the
actual loaded-ELF and RAM generation through cleanup. Split rings use separate 4096-byte producer and
consumer pages, monotonically increasing cursors and the existing descriptor,
frame and ACK payloads. Reading a record never advances the consumer cursor;
live adapters must accept the exact record before publishing that advance.
Each side initializes only its own pages and publishes their magic last with
Release ordering. Display publishes coherent status slots before the frame
cursor. The host acquires the record before reading status, persists the exact
payload and record durably, then publishes the digest-bound ACK. Display advances
the ACK consumer only after KlogRing acceptance and the structured ACK event.
The host can write only RecordConsumer and AckProducer; no CapToken or endpoint
MAC is serialized. Zero endpoint hashes explicitly denote the absent legacy
XChan2 endpoint contract and do not satisfy its verifier.

The explicit token-free `run --initial-export-capture-dir` diagnostic reuses the
existing paused exact-load verifier and retained RAM cleanup. It fixes a
one-chunk window, disables QEMU networking with `-nic none`, and requires an
explicit deadline. A successful result needs durable bytes, ACK publication,
the actual guest ACK cursor and matching, advanced `last_host_commit_seq`.
`accepted_ack_progress` is a pending presentable-surface notification count, cleared by its
consumer; it is not cumulative and may decrease after a fresh status publication.
Worker join and
unmapping precede backend truncation. All results retain
`acceptance_eligible=false`, `release_proof=false`, and `direct_merge=false`;
neither a point observation nor this one-chunk window closes surface-capture completeness.
The existing strict/auth class and Kernel-event verifier are unchanged. There
is no V1 dual-read, implicit export omission, self-Prepare, or new syscall.
Local tests and compile do not establish surface-capture communication acceptance.
The old BootInfo `exo_memcpy` writers are removed. AArch64 syscall 513 now admits
bounded initial-image copying under the exact retained unprepared image owner;
it cannot rewrite sealed BootInfo. Entry/cache and composed failure cleanup
still require closure before native execution is accepted. Missing cache remains an error. This cutover
requires all Kernel/libOS images to be rebuilt together and is not live acceptance.

---

## 0.1 拡張性・マルチアーキ対応の設計

v0.1 互換を維持しつつ、**共通ABIヘッダ + feature bits + TLV** を導入する。
ヘッダが無い場合は v0.1 旧形式へフォールバックする。

### 共通ABIヘッダ（ExoAbiHeaderV1）

```c
typedef struct {
    u32 magic;          // 'KABI'
    u16 abi_major;      // EXO_ABI_MAJOR
    u16 abi_minor;      // EXO_ABI_MINOR
    u16 header_len;     // bytes (includes feature_bits)
    u8  arch_id;        // 0x01=x86_64, 0x02=aarch64
    u8  endian;         // 1=LE, 2=BE
    u8  ptr_width;      // 32 or 64
    u8  callconv;       // 1=SysV64, 2=AAPCS64
    u16 feature_bits_len; // number of u64 entries
    u16 reserved0;
    u32 bootinfo_len;   // total bytes (header + TLV records)
    u64 feature_bits[]; // 可変長
} ExoAbiHeaderV1;
```

- `feature_bits` は拡張機能の有無を示す。未知bitは無視可能。
- `header_len` は **feature_bits を含む** ヘッダ長。TLV レコードは `header_len` 直後から始まる。
- `bootinfo_len==0` の場合のみ `BOOTREC_END` を終端として扱う（通常は `bootinfo_len` を使用）。
- ABI 取得は **BootInfo 先頭ヘッダ** か、`SYS_EXO_ABI_QUERY` で取得する（x86_64 は CPUID 併用可）。

### feature bits

`abi/src/version.rs` の `EXO_ABI_FEATURE_*` 定数と、`EXO_ABI_FEATURES_X86_64_V1` / `EXO_ABI_FEATURES_AARCH64_V1` に含まれるかどうか（advertise）を転記する。

```
bit 0: BOOTINFO_TLV (advertise: 両arch)
bit 1: EXO_ABI_QUERY (advertise: 両arch)
bit 2: WAITSET_V1 (advertise: 両arch)
bit 3: SCHED_RESERVATION_V1 (advertise: 両arch)
bit 4: PGFAULT_UPCALL_V1 (advertise: 両arch)
bit 5: RECLAIM_NOTIFY_V1 (advertise: 両arch)
bit 6: LEASE_V1 (advertise: x86_64のみ)
bit 7: COMMIT_V1 (advertise: x86_64のみ)
bit 8: CACHE_MAINT_V1 (advertise: aarch64のみ)
bit 9: LINUX_FORWARD_V1 (advertise: 両arch)
bit 10: LOG_SINK_CAPABILITY_V1 (advertise: 両arch)
bit 11: PINNED_MAPPING_LEASE_V1 (advertise: なし)
bit 12: SCHED_PREEMPT_EVENT_V1 (advertise: aarch64のみ)
bit 13: INITIAL_IMAGE_DELIVERY_V1 (advertise: aarch64のみ)
bit 14: DMA_POOL_GRANTS_V1 (advertise: 両arch)
bit 15: PROTECTED_ENDPOINT_V1 (advertise: 両arch)
bit 16: OPAQUE_UART_RX_LEASE_V1 (advertise: aarch64のみ)
bit 17: LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_V1 (advertise: aarch64のみ)
bit 18: INITIAL_IMAGE_CREATION_INPUTS_V2 (advertise: aarch64のみ)
bit 19: ALLOC_UNMAPPED_RAM_V1 (advertise: aarch64のみ)
bit 20: SHARED_UNMAPPED_RAM_V1 (advertise: aarch64のみ)
bit 21: SHARED_DATA_RAM_V1 (advertise: aarch64のみ)
bit 22: INITIAL_IMAGE_EXPORT_V1 (advertise: aarch64のみ)
bit 23: WAIT_OBSERVE_V1 (advertise: 両arch)
bit 24: IOMMU_CONTROL_V2 (advertise: aarch64のみ)
bit 25: IOMMU_PAGE_MAPPING_V2 (advertise: aarch64のみ)
bit 26: ENDPOINT_MMIO_V1 (advertise: aarch64のみ)
bit 27: IOMMU_PCI_CONFIG_V2 (advertise: aarch64のみ)
bit 28: IOMMU_MAP_RUN_V2 (advertise: aarch64のみ)
bit 29: IOMMU_PROBE_V2 (advertise: aarch64のみ)
bit 30: IOMMU_FAULT_AUDIT_V2 (advertise: aarch64のみ)
bit 31: BOUND_DMA_REGISTRATION_V2 (advertise: 両arch)
bit 32: IOMMU_BINDING_DELEGATION_V2 (advertise: aarch64のみ)
bit 33: EVENTTX_PROJECTION_V1 (advertise: aarch64のみ)
bit 34: EVENTTX_OBSERVE_V1 (advertise: aarch64のみ)
bit 35: DISPATCH_WAIT_OBSERVATION_V1 (advertise: aarch64のみ)
bit 36: INITIAL_IMAGE_ACTIVATION_V1 (advertise: aarch64のみ)
```

注記（2026-02-28）:
- ここで示す feature bits は ABI 拡張の有無のみを示す。
- arch 差分は `exo_abi_query` の feature bits で明示する（lease/commit は x86_64 のみ、cache_maint / sched_preempt_event / initial_image_delivery は aarch64 のみ、linux_forward は両 arch、pinned_mapping_lease はM0では両archともoff）。
- `DMA_POOL_GRANTS_V1` はレコードschemaを解釈できることだけを示す。grant recordの存在、対象processへのgrant、role lease取得可否を意味せず、authorityはvalidated recordとexact owner PIDからのみ導出する。
- canonical定数はexactly `EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1 = 1 << 15` である。旧 `EXO_ABI_FEATURE_EXECUTION_LIFECYCLE_V1` はtype `0x08`の旧callerと同じcaller-zero確認後に削除し、alias、re-export、互換定数、dual interpretationとして残さない。
- `PROTECTED_ENDPOINT_V1` はsyscall番号の予約だけを示さない。両archのdedicated exact BootInfo read-only seal、protected endpoint owner、exact target CapSlot projection、internal four-range MappingLease、EventTx split projection、lifecycle small profile、structured roundtrip、caller-zero guard、唯一のproduction origin、syscall 608 V2 cutoverが同一snapshotでcompleteであることを示す。minor `0x0011`では定数を定義しても両archでadvertiseせず、minor `0x0012`で全条件とproduction origin `0 -> 1`を同時に閉じた場合だけ両archでadvertiseする。

### 0.2 BOOTCHK 対応リング共通ヘッダ（最小仕様）

BOOTCHK は **ring 汚染/破壊を早期検知**するため、各 shared‑mem ring に共通の最小不変条件を要求する。
既存 ABI と互換を保つため、**物理レイアウトは ring ごとに異なって良い**が、以下の論理フィールドは取得できる必要がある。

```c
// Logical header fields (ring-specific mapping allowed)
struct RingHeaderV1 {
    u32 magic;        // ring magic
    u32 version;      // ring version
    u32 entry_count;  // number of entries (capacity)
    u32 entry_stride; // bytes per entry
    u32 head;         // consumer index (mod entry_count)
    u32 tail;         // producer index (mod entry_count)
    u64 seq;          // optional sequence (0 allowed)
    u32 latch;        // init latch (1=ready, 0=not ready)
    u64 canary_hdr;   // header canary (ring-specific)
    u64 canary_tail;  // tail canary (ring-specific)
};
```

- `latch` は **初期化完了の Release/Acquire 境界**。`latch==1` のときのみヘッダ整合性を厳密に検証する。
- `canary_hdr/canary_tail` は ring 汚染検知用（ヘッダ領域と末尾領域の sentinel）。配置は ring ごとに異なる。
- `head/tail` は `entry_count` 未満でなければならない（over/underflow は BOOTCHK fail‑closed）。
- 各 ring の実際のレイアウト（どのフィールドがどこに置かれるか）は該当セクションで定義する。

---

## 1. アーキテクチャ前提

| 項目            | 内容                                                                                                 |
| ------------- | -------------------------------------------------------------------------------------------------- |
| ISA           | x86-64 (64 bit long mode)                                                                          |
| 呼び出し規約        | **SysV ABI** + Linux 同等 syscall 方式<br>`RAX` = syscall No. / `RDI, RSI, RDX, R10, R8, R9` = arg 0-5 |
| エラーレポート       | 戻り値 `RAX` < 0 を **負 errno** とみなす (`-EPERM`, `-EINVAL` …)                                           |
| アドレス空間        | 上位 256 GiB (`0xFFFF_8000_0000_0000–`) は常時カーネル専用で **ユーザ不可**                                         |
| TLB shootdown | カーネルが必要時に IPI で自動発行；ユーザは気にしない                                                                      |
| IOMMU         | production activation は `Disabled`。旧 PID/device-kind domain、implicit attach、VT-d backend は削除済み。virtio transport readiness は enforcement ではなく、V2 endpoint/domain authority と activation receipt 完成まで DMA capability を publish しない |

### 1.1 aarch64（実装）

| 項目            | 内容                                                         |
| ------------- | ---------------------------------------------------------- |
| ISA           | AArch64 (EL1)                                               |
| 呼び出し規約        | **AAPCS64** + Linux 同等 syscall 方式<br>`x8` = syscall No. / `x0..x5` = arg 0-5 |
| エラーレポート       | 戻り値 `x0` < 0 を **負 errno** とみなす                     |
| アドレス空間        | ユーザ/カーネル分離は arch 実装に従う（TLB/TTBR は EL1 管理）   |

---

## 2. 一意資源 ID (**resID**)

```
u32 resID   =  tttt_pppp_pppp_pppp_pppp_pppp_pppp_pppp
               ↑↑↑↑                                 ↑↑↑↑…
               │└── 4 bits type (0-F)
               └──── 28 bits payload (type依存)
```

| `type` | 資源カテゴリ | `payload` 意味 / generic claim observation |
| ------ | ------------ | ------------------------------------------ |
| `0x0`  | **PHYS_PAGE** | 28-bit PFN (4 KiB 単位) / `fs, GENERIC` |
| `0x1`  | **IRQ_LINE** | 0–255 / `fs, GENERIC` |
| `0x2`  | **IO_PORT** | port + len / `fs, GENERIC` |
| `0x3`  | **MMIO_RANGE** | base PFN + page count / `fs, GENERIC` |
| `0x4`  | **DMA_REGION** | allocator generation identity / exact resident `pid, PID` only |
| `0x5`  | **PREEMPT_EVENT_CONSUMER** | core_id+1 / `NotObservable` |
| `0x6–0x7` | **GENERIC_EXTENSION** | owner-defined payload / `fs, GENERIC` |
| `0x8`  | **PROTECTED_ENDPOINT** | opaque nonzero Kernel allocator ID + immutable object-kind registry / `NotObservable` |
| `0x9`  | **SPAWN_ENDPOINT** | exact endpoint PID / `NotObservable` |
| `0xA`  | **ENV_ABORT** | exact target PID / `NotObservable` |
| `0xB`  | **SCHED_RESERVATION** | reservation slot (idx+gen) / `NotObservable` |
| `0xC`  | **LOG_SINK** | sink id + generation / `NotObservable` |
| `0xD`  | **EVENT_TX** | idx + generation / exact resident `pid, PID` only |
| `0xE`  | **ENV_ROOT** | exact PID / exact resident `pid, PID` only |
| `0xF`  | **KERNEL_RESERVED** | Kernel private / `NotObservable` |

上表はminor `0x0011`の現行分類である。先行commitでtype `0x08`の
production/test/fixture callerを0にした後、同一snapshotで
`0x6–0x7 GENERIC_EXTENSION`へ縮小し、`0x8 PROTECTED_ENDPOINT`
（opaque nonzero Kernel allocator ID、`NotObservable`、immutable object-kind
registry）へ置換した。kind 1は
`PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1=1` /
`SpscRegionProjection`、kind 2は
`PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1=2` /
`ExecutionLifecycleBinding`であり、type/rightsだけでdispatchしない。generic
claim/grant/transfer/`SYS_EXO_REVOKE lease_id=0`/page-map、cross-kind利用、
evacuation前の予約、同時二解釈、compatibility tokenは許可しない。旧
`PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_V1` / `SpscRegion`はaliasではなく
source/schema/parser/fixture/generated-input guardで拒否する。

> **設計意図**
> 
> * resID = *完全に具体的* な機械資源
> * 「2 種類の page」や「4 種類の IRQ」等の抽象は一切置かない
> * resID の発行・所有は **res-table** で一元管理する（K1-1 タスク）

---

## 3. ケーパビリティ構造 (Secure Binding)

```
struct capability {
    u32  res_id;          // 資源 ID
    u32  rights;          // R/W/X, level, cookie (ユーザ定義 8bit ×4)
    u64  mac;             // HMAC-SHA256 上位 64bit (kernel-secret で生成)
} __packed;
```

*128 bit 固定長*。
カーネルは res-table のメタデータ `meta = {gen, key_id, expiry}` を用いて `mac` を検証する（fail-closed）。
**meta が存在しない / `expiry` 超過 / `gen` 不一致**の Capability は `-EPERM`。

- `k(key_id) = HMAC-SHA256(boot_secret, "kagiroi-cap-key" ∥ key_id)`
- `mac = Trunc64(HMAC-SHA256(k(key_id), "kagiroi-cap-v2" ∥ res_id ∥ rights ∥ gen ∥ key_id ∥ expiry))`

各フィールドは little-endian で連結する。`expiry==0` は無期限。`gen` は `release/revoke` で `gen++` され、旧 cap が即失効する。

**right bits (32 bit)**

```
31 24 23 16 15  8 7 6 5 4 3 2 1 0
 └user──┘└user─┘  │ │ │ │ │ │ │
                  │ │ │ │ │ │ └── CAP_R   (Read)
                  │ │ │ │ │ └──── CAP_W   (Write)
                  │ │ │ │ └────── CAP_X   (eXecute / IRQ ack)
                  │ │ │ └──────── CAP_M   (Map/unmap 他 proc)
                  │ │ └────────── CAP_T   (Transfer/grant)
                  │ └──────────── CAP_S   (Set owner after revoke)
                  └────────────── CAP_D   (Delegate/share without transfer)
```

`CAP_D` は所有権を移さずに Capability を複製するための権限です。`CapabilityDomain`
は低位値 (0–3) を従来の namespace (`FS/NET/PID`) に、上位ビット `0x8000` が立った値を
LibOS パーティション用に割り当てます (`libos(n) = 0x8000 | n`)。カーネルは LibOS ドメインで
の委譲時に FS namespace が一致することを検証し、POSIX 互換／Win 互換 libOS を安全に並列実行
できるようにします。

---

## 4. 初期プロセスへの **BootInfo** 受け渡し

カーネルは最初に生成する PID 1 (bootstrap / OrchestratorOS) の **stack top –16 bytes** に以下レイアウトを指すポインタを置き、**ELF `_start`** の第一引数 (`RDI`) として渡す。  
PID1 以外の初期イメージでは OrchestratorOS が BootInfoLite を生成し、IOOS が immutable input として create request に渡す。Kernel は作成中にコピーと digest 検証を行い、`BOOTINFO_UVA` を read-only/NX に seal する。旧 `exo_memcpy` による作成後の注入経路は削除済みである。
非サービス domain には **cap 配列が空の最小 BootInfo** を供給し、full BootInfo は PID1 のみに限定する。

```c
struct BootFbInfo {
    u32 width;
    u32 height;
    u32 pitch;              // bytes per line
    u32 bpp;                // bits per pixel
    capability fb_range_cap;// type=MMIO_RANGE (Rights: R|W|M)
};

// Legacy BootInfo (v0.1, magic無しのフォールバック形式)
struct BootInfo {
    u16   abi_major;        // 0x0001
    u16   abi_minor;        // EXO_ABI_MINOR
    u64   mem_bytes_total;  // 物理メモリ合計（DMA 下限に利用）
    u32   cap_count;        // cap_array の件数
    u32   dma_cap_offset;   // legacy DMA pool (DisplayOS), cap_array 内の先頭
    u32   dma_cap_count;    // legacy DMA pool 件数
    u32   input_cap_offset; // input pool (優先予約)
    u32   input_cap_count;
    u32   storage_cap_offset; // storage pool (DisplayOS virtio-blk など)
    u32   storage_cap_count;
    u32   net_cap_offset;   // net pool (DisplayOS virtio-net など)
    u32   net_cap_count;

    capability cap_array[cap_count];

    // --- 可変長: VirtIO 記述 ---
    BootVirtioHeader      virtio_header;     // total_length, counts
    BootVirtioDevice      virtio_devices[virtio_header.device_count];
    BootVirtioPciConfig   virtio_configs[virtio_header.config_count];

    // --- 末尾 ---
    BootFbInfo            fb;                // Graphics framebuffer 情報
};
```

### 4.1 BootInfo TLV（v1）

BootInfo を **TLV（type-length-value）レコード列**として再構成し、未知レコードを安全にスキップ可能にする。

```c
typedef struct {
    u16 type;
    u16 version;
    u32 len;     // payload bytes
    u8  payload[];
} BootRecordHeader;

// BootInfo = ExoAbiHeaderV1 + feature_bits + BootRecordHeader...
```

**TLV タイプ**

```
0x0001 BOOTREC_CAP_ARRAY     // capability[]
0x0002 BOOTREC_MEM_TOTAL     // u64 mem_bytes_total
0x0003 BOOTREC_VIRTIO        // BootVirtioHeader + devices + configs
0x0004 BOOTREC_FB            // BootFbInfo
0x0005 reserved              // retired raw DMA range; parser rejects it
0x0006 BOOTREC_INPUT_CAPS    // BootCapRangeV1
0x0007 BOOTREC_STORAGE_CAPS  // BootCapRangeV1
0x0008 BOOTREC_NET_CAPS      // BootCapRangeV1
0x0009 BOOTREC_TELEMETRY_RING_CAPS // BootCapRangeV1
0x000A BOOTREC_LOG_RING_CAPS       // BootCapRangeV1
0x000B BOOTREC_SPAWN_RING_CAPS     // BootSpawnRingCapsV1 {req, resp}
0x000C BOOTREC_ACPI_RSDP           // BootAcpiRsdpV1 {rsdp_phys}
0x000D BOOTREC_ACPI_TABLES         // BootAcpiTableEntryV1[]
0x0011 BOOTREC_DMA_POOL_GRANTS     // digest-bound exact page grant array
0x0012 BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1 // minor 0x0011 frozen; exact 160-byte dual-digest entries; runtime production disabled
0x0013 BOOTREC_INITIAL_IMAGE_EXPORT_GRANT_V1 // minor 0x0018; exact 880 bytes; feature 22 off
0x7FFF BOOTREC_END           // required exact final terminator (len=0)
0x8000-0xFFFF vendor/reserved
```

BootInfo record type `0x0012`のcanonical identifierは
`BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1`だけである。短縮名
`BOOTREC_PRODUCER_ISOLATED_SPSC_V1`はalias、re-export、parser input、generated
identifier、文書上の同義名として全て禁止する。

**TLV レイアウト規約**
- BootInfo は `ExoAbiHeaderV1` 直後に `BootRecordHeader` を連結する。
- `BootRecordHeader` は 8 byte 固定（`type:u16, version:u16, len:u32`）。
- 各 record の payload 長は `len`。次の record は `align_up(8, header+len)` で配置。
- `bootinfo_len` は exact final `BOOTREC_END` までを含み、END の欠落・重複・後続 record を拒否する。
- 単一レコード（`CAP_ARRAY / MEM_TOTAL / VIRTIO / FB / DMA_POOL_GRANTS / PRODUCER_ISOLATED_SPSC_GRANTS / INPUT_CAPS / STORAGE_CAPS / NET_CAPS`）は重複禁止。
- `ACPI_RSDP / ACPI_TABLES` は **任意**（未提供は未公開扱い）。
- `ACPI_TABLES` は **RSDT/XSDT 自身 + 配下テーブルの SdtHeader** を列挙する（signature/length/phys_addr）。
- 非authority recordの既知 `type` / 未知 `version` はskipできる。
  `DMA_POOL_GRANTS`と`PRODUCER_ISOLATED_SPSC_GRANTS`を含む
  authority-bearing recordはversion不一致を**fail-closed**で拒否する。
- 未知 `type` は authority-bearing BootInfo では **fail-closed** で拒否する。

**互換性方針**
- 先頭に `ExoAbiHeaderV1.magic` が無い場合は v0.1 旧形式として解釈。

補足

- `BootVirtio*` は ABI `abi::virtio` に準拠した構造体。`BootVirtioHeader.total_length` は `virtio_devices` と `virtio_configs` の合計バイト数を示し、今後の拡張で追加フィールドが入っても後続オフセットを計算できる。
- `cap_array` には **PID=0 (未割当)** の PFN capability 群、MMIO／IRQ／IO Port capability、および StorageOS 起動に必要な DMA/IRQ capability が含まれる。StorageOS 用には少なくとも以下が挿入される：
  - VirtIO ブロックデバイスの MMIO/IRQ capability
  - IPC キュー用 DMA capability（**2ページ連続**、Rights=`R|W|M|D|S`）
  - StorageOS プロセスを再開させるための resume stack 用 PFN 群
    以降の資源割当は Library OS／StorageOS が自前ポリシーで決めてよい。
- BootInfo 全体は `alignof(capability)` (=8) で詰められており、`BootRecordHeader` から `payload` までは `align_up()` 済み。
- `BootVirtio*` の各フィールドは下記の通り（`abi::virtio` と同一）。

```c
typedef struct {
    u32 offset;
    u32 count;
} BootCapRangeV1;

// minor 0x0011 frozen wire; exact size 160 bytes; runtime production disabled
typedef struct {
    u16 version;                  // = 1
    u16 size;                     // = 160
    u16 local_role;               // 1=Producer, 2=Consumer
    u16 flags;                    // = 0
    u64 endpoint_generation;      // nonzero, nonwrapping
    u32 local_pid;                // exact full generation
    u32 peer_pid;                 // exact full generation
    u64 local_window_uva;         // page aligned
    u64 window_bytes;             // page aligned
    BootCapRangeV1 request_data;     // SpscRegionProjection, count=1
    BootCapRangeV1 request_control;  // SpscRegionProjection, count=1
    BootCapRangeV1 response_data;    // SpscRegionProjection, count=1
    BootCapRangeV1 response_control; // SpscRegionProjection, count=1
    BootCapRangeV1 request_eventtx;  // count=1
    BootCapRangeV1 response_eventtx; // count=1
    u8 endpoint_digest[32];        // common to producer and consumer
    u8 local_projection_digest[32];
    u8 reserved0[8];              // all zero
} ProducerIsolatedSpscBootGrantV1;

typedef struct {
    u16 version;                  // offset 0, = 1
    u16 size;                     // offset 2, = 264
    u32 local_pid;                // offset 4, exact full PID
    ProducerIsolatedSpscBootGrantV1 grant; // offset 8, exact 160 bytes
    capability ordered_tokens[6]; // offset 168, exact grant-field order
} ProtectedEndpointLocalProjectionVerificationRequestV1; // exact size 264, align 8

typedef struct {
    u16 version;                  // offset 0, = 1
    u16 size;                     // offset 2, = 120
    u8 acceptance_eligible;       // offset 4, = 0
    u8 release_proof;             // offset 5, = 0
    u16 reserved0;                // offset 6, = 0
    u32 local_pid;                // offset 8, exact full PID
    u32 reserved1;                // offset 12, = 0
    u64 endpoint_generation;      // offset 16, nonzero and nonwrapping
    u8 normative_endpoint_digest[32]; // offset 24
    u8 local_projection_digest[32];   // offset 56
    u8 verification_digest[32];       // offset 88, nonzero Kernel correlation
} ProtectedEndpointLocalProjectionVerificationReceiptV1; // exact size 120, align 8

// Exact little-endian shared-page publication:
// bits 0..7 state, 8..15 direction, 16..63 zero.
// state: 1=Empty, 2=Reserved, 3=Ready, 4=Consuming,
//        5=Invalidating, 6=Invalidated. Zero is invalid.
// direction: 1=Request, 2=Response. Zero is invalid.
typedef struct __attribute__((aligned(64))) {
    u32 magic;                    // offset 0, LE bytes "PISD"
    u16 version;                  // offset 4, = 1
    u16 size;                     // offset 6, = 128
    u64 publication;              // offset 8, the only atomic publication word
    u64 endpoint_generation;      // offset 16
    u64 tail_sequence;            // offset 24
    u64 direction_generation;     // offset 32
    u32 payload_len;              // offset 40
    u32 reserved0;                // offset 44, = 0
    u8 payload_digest[32];        // offset 48
    u8 reserved1[48];             // offset 80, all zero
} ProducerIsolatedSpscDataPageHeaderV1; // exact size/alignment 128/64

typedef struct __attribute__((aligned(64))) {
    u32 magic;                    // offset 0, LE bytes "PISC"
    u16 version;                  // offset 4, = 1
    u16 size;                     // offset 6, = 64
    u64 publication;              // offset 8, the only atomic publication word
    u64 endpoint_generation;      // offset 16
    u64 head_sequence;            // offset 24
    u64 ack_sequence;             // offset 32
    u64 ack_direction_generation; // offset 40
    u64 event_sequence;           // offset 48
    u16 runtime_reason;           // offset 56
    u16 reserved0;                // offset 58, = 0
    u32 reserved1;                // offset 60, = 0
} ProducerIsolatedSpscControlPageHeaderV1; // exact size/alignment 64/64

typedef struct {
    u16 version;                  // offset 0, = 1
    u16 size;                     // offset 2, = 32
    u16 operation;                // offset 4, 1=CleanForPeer,
                                  //           2=InvalidateForLocal
    u16 region_role;              // offset 6, exact four-region role
    u32 flags;                    // offset 8, = 0
    u32 reserved0;                // offset 12, = 0
    u64 offset;                   // offset 16
    u64 len;                      // offset 24, nonzero and in-region
} ProducerIsolatedSpscCacheRangeV1; // exact size 32, align 8

typedef struct {
    u16 version;                  // offset 0, = 1
    u16 size;                     // offset 2, = 256
    u16 kind;                     // offset 4, exact runtime event kind
    u16 direction;                // offset 6, Request=1 / Response=2
    u8 acceptance_eligible;       // offset 8, = 0
    u8 release_proof;             // offset 9, = 0
    u16 runtime_reason;           // offset 10
    u16 local_role;               // offset 12, Producer=1 / Consumer=2
    u8 state_before;              // offset 14
    u8 state_after;               // offset 15
    u32 local_pid;                // offset 16, exact full PID
    u32 peer_pid;                 // offset 20, exact full PID
    u64 endpoint_generation;      // offset 24
    u64 direction_generation;     // offset 32
    u64 slot_sequence;            // offset 40
    u64 event_sequence;           // offset 48
    u32 payload_len;              // offset 56
    u32 reserved0;                // offset 60, = 0
    u8 endpoint_digest[32];       // offset 64
    u8 local_projection_digest[32]; // offset 96
    u8 payload_digest[32];        // offset 128
    u8 verification_digest[32];   // offset 160, correlation only
    u8 event_digest[32];          // offset 192
    u8 reserved1[32];             // offset 224, all zero
} ProducerIsolatedSpscRuntimeEventV1; // exact size 256, align 8

typedef struct {
    u16 version;                  // offset 0, = 1
    u16 size;                     // offset 2, = 64
    u16 region_role;              // offset 4, 1=RequestData, 2=RequestControl,
                                  //           3=ResponseData, 4=ResponseControl
    u16 flags;                    // offset 6, = 0
    u32 base_pfn;                 // offset 8
    u32 page_count;               // offset 12, 1..=2048
    u64 extent_generation;        // offset 16, nonzero and nonwrapping
    u8  extent_digest[32];        // offset 24
    u8  reserved0[8];             // offset 56, all zero
} ProtectedEndpointContiguousExtentV1; // exact size 64, align 8

typedef struct {
    BootCapRangeV1 req;
    BootCapRangeV1 resp;
} BootSpawnRingCapsV1;

typedef struct {
    u64 rsdp_phys; // RSDP physical address
} BootAcpiRsdpV1;

typedef struct {
    u32 signature; // 'FACP','APIC','HPET' 等の 4CC (LE)
    u32 length;    // ACPI table length
    u64 phys_addr; // table physical address
} BootAcpiTableEntryV1;

typedef struct {
    u32 total_length;    // devices[] + configs[] の合計バイト数
    u16 device_count;
    u16 config_count;
} BootVirtioHeader;

typedef struct {
    u16 vendor_id, device_id;
    u16 subsystem_vendor_id, subsystem_id;
    u8  class_code, subclass, prog_if, revision_id;
    u16 config_index_base;
    u16 config_count;
    u32 capability_flags;  // VIRTIO_DEVICE_FLAG_* bit
    u32 reserved;
} BootVirtioDevice;

typedef struct {
    u8  cfg_type;  // VIRTIO_PCI_CAP_*
    u8  bar;
    u8  id;
    u8  reserved0;
    u32 offset;
    u32 length;
    u16 cap_index;          // extra capability index (INVALID=0xFFFF)
    u16 reserved1;
    u32 notify_off_multiplier;
    u32 reserved2;
} BootVirtioPciConfig;
```

`ProtectedEndpointContiguousExtentV1`は上記offsetをexactに固定する。
`region_role`は4値以外を拒否し、`base_pfn + page_count - 1`はchecked arithmeticで
overflowしてはならない。`base_pfn`単体にはnonzero制約を置かず、各pageを次の
ordered authority tupleへ照合してcontiguityを証明する。

```text
extent_digest =
  SHA-256(
    "kagiroi.protected_endpoint.contiguous_extent.v1\0"
    || descriptor_with_extent_digest_and_reserved0_zeroed
    || authority_tuple[0]
    || ...
    || authority_tuple[page_count - 1]
  )

authority_tuple = raw_res_id:u32_le
               || exact_owner_full_pid:u32_le
               || res_generation:u16_le
               || key_id:u8
               || tuple_reserved0:u8=0
               || expiry:u32_le
               || incarnation:u64_le
```

各tupleはexactly 24 bytesである。`raw_res_id`はtype `PHYS_PAGE`かつpayload
`base_pfn + i`、owner / generation / incarnationはlive nonzeroでなければならない。
`key_id` / `expiry`はResTableのexact opaque値をbindし、zeroを一律拒否しない。
duplicate、order gap、fragmentation、stale authority、tuple reserved nonzero、
descriptor offset/size/alignment driftをfail-closedで拒否する。

`BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1` payloadは160-byte entryの
nonempty配列で、1 processあたり最大16件、重複なし、`len % 160 == 0`を要求する。
system endpoint registryは最大64件だが、64-entry payloadを1 processへ投影しては
ならない。4 region rangeはimmutable kind-1
`SpscRegionProjection` type-`0x08` tokenを各1件だけ参照し、2 EventTx rangeも各1件だけ
参照する。従ってtarget resident CapSlotはendpointあたりexact 6件であり、
underlying PHYS_PAGE tokenはBootInfoにもtarget CapTableにも存在しない。

common `endpoint_digest`は次の単一canonical byte streamだけをhashする。domainは
終端NULを含むexact ASCIIであり、producer entry、consumer entryの順に置き、両entryの
`endpoint_digest`（bytes `88..120`）と`local_projection_digest`
（bytes `120..152`）をzeroにする。後続component frameは
`tag:u16_le || reserved:u16_le=0 || len:u32_le || payload[len]`であり、次のtag順を
変えない。

| Tag | Payload |
| ---: | --- |
| `0x0001..=0x0004` | RequestData、RequestControl、ResponseData、ResponseControl順のexact 64-byte `ProtectedEndpointContiguousExtentV1`。各descriptorには計算済み`extent_digest`を含める |
| `0x0005` | producer側4-range/4-span Kernel-owned MappingLeaseのcanonical 32-byte typed receipt digest |
| `0x0006` | consumer側4-range/4-span Kernel-owned MappingLeaseのcanonical 32-byte typed receipt digest |
| `0x0007` | request EventTx exact source/target identity/projectionのcanonical 32-byte typed receipt digest |
| `0x0008` | response EventTx exact source/target identity/projectionのcanonical 32-byte typed receipt digest |
| `0x0009` | `producer_full_pid:u32_le || consumer_full_pid:u32_le || producer_local_uva:u64_le || consumer_local_uva:u64_le || endpoint_generation:u64_le`（exact 32 bytes） |

```text
endpoint_digest =
  SHA-256(
    "kagiroi.producer_isolated_spsc.endpoint.v1\0"
    || producer_entry_with_both_digests_zeroed
    || consumer_entry_with_both_digests_zeroed
    || component_frame[0x0001]
    || ...
    || component_frame[0x0009]
  )
```

現行snapshotにexact wireが固定されていないMappingLease/EventTx参照componentは、
ambient bytes、host observation、可変長self-descriptionではなく、上表のcanonical
32-byte typed receipt digestをbindする。target-local BootInfoだけではcommon digestを
再計算できないため、このdigestはKernel retained endpoint registryだけがmint/verifyする。
local parserはpeer entry/tokenをambient trustせず、exact target CapSlot/RES generationと
typed Kernel endpoint-verification receiptを照合する。

`local_projection_digest`は次の単一canonical byte streamだけをhashする。domainは
終端NULを含むexact ASCII、local entryはcommon `endpoint_digest`をinstalledのまま、
local `local_projection_digest` bytes `120..152`だけをzeroにする。tokenは各16 bytesを
BootCapRange順（request data、request control、response data、response control、
request EventTx、response EventTx）で連結し、range indexやambient CapTable順で
並べ替えない。

```text
local_projection_digest =
  SHA-256(
    "kagiroi.producer_isolated_spsc.local_projection.v1\0"
    || local_entry_with_only_local_projection_digest_zeroed
    || request_data_cap_token[16]
    || request_control_cap_token[16]
    || response_data_cap_token[16]
    || response_control_cap_token[16]
    || request_eventtx_cap_token[16]
    || response_eventtx_cap_token[16]
  )
```

The ABI-only validator fixes the six structural positions, exact
type/rights/payload/MAC shape, duplicate identity rejection, and local digest
recomputation. It does not prove semantic order when equal-rights tokens and a
recomputed digest are supplied. The Kernel must compare all six field-ordered
tokens with its retained endpoint owner before minting the correlation receipt.
Neither request nor receipt grants authority, acceptance eligibility, or
release proof.

The shared data payload begins at offset 128. Live code accesses `publication`
only through a raw naturally-aligned `AtomicU64` overlay; it never forms a Rust
reference over a writer-mutable shared header. ABI validators accept only
detached immutable snapshots captured after the exact Acquire observation.
Data publication initializes metadata/payload while `Reserved`,
Release-publishes `Ready`, cleans exact `[0, 128 + payload_len]` including the
publication word, then signals the direction EventTx. After the wake, the
reader invalidates `[0,128]`, Acquire-observes the publication and validates
the bounded length, then invalidates `[128,payload_len]`. Control publication
Release-publishes the ACK/state, cleans exact `[0,64]`, then signals the
opposite-direction EventTx; observation invalidates that same exact range. A
wake alone is never success.
Cache/EventTx failure latches typed invalidation, with no polling, timeout,
retry-as-success, or PHYS_PAGE cache-maintenance fallback.

Runtime event kinds are `ProjectionPrepared=1`, `LocalParserReady=2`,
`SlotReserved=3`, `SlotReady=4`, `SlotConsuming=5`, `SlotConsumed=6`,
`Invalidated=7`, and `Complete=8`. `event_digest` hashes the exact canonical
fields through `verification_digest` under the NUL-terminated domain
`kagiroi.producer_isolated_spsc.runtime_event.v1\0`; the digest field itself
and zero reserved tail are excluded. In minor `0x0011`, this wire is frozen but
the feature and syscall 631 remain off/`ENOSYS`, so production cannot mint
`LocalParserReady` or activate payload use. A copied event or receipt is never
authority. A feature/projection/retained-owner failure before a verified
candidate is a typed blocker, not a runtime event, and must not fabricate
endpoint/PID/digest identity.

4 region rightsはproducer/consumerで
`R|W|M`と`R|M`を補完し、request/response EventTxはsignaller exact `W`、
receiver exact `R|S`とする。regionに`D/T/S/X/A`、EventTxに`D/T/M/X/A`を含めない。
BootInfo、peer bytes、copyable digest、Kernel verification receiptは単独ではauthority
ではなく、resident CapSlot、exact RES generation/incarnation、immutable object kind、
retained endpoint owner、Kernel-owned MappingLeaseが全てliveでなければ利用できない。

各regionのPHYS_PAGEはKernel ownerだけが1 contiguous extentとしてretainし、
fragmentationはmutation-zeroで拒否する。各targetの4 regionは1つのinternal
Kernel-owned MappingLease（4 ranges / 4 spans / 最大2051 pages）で固定UVAへmapする。
public PinnedMappingLeaseV1 M0はfeature off/`ENOSYS`のままで代替にならない。
BootInfoは両archでtarget runnable/endpoint Active前にcollision-freeなdedicated
exact leaf/page rangeだけをread-only sealする。現行AArch64 user-writable BootInfoは
implementation blockerであり、隣接mutable boot dataを含み得る2 MiB block全体の
permission downgradeは禁止する。

BootInfoはprocess-generation construction時に一度だけ作るimmutable initial
imageである。runnable processへのrecord append/replace/rewrite、後付けCapSlot
projection、live parser更新はABI違反であり、
`protected_endpoint_live_bootinfo_mutation_forbidden`としてmutation-zero拒否する。
canonical boot orderは、全participantのfull PID、address-space/root generation、
initial CapSlot、BootInfo storage、endpoint object/extent/EventTx/MappingLeaseを
全process unpublishedのままreserveし、両sideをprojectし、complete BootInfoをwrite/
dual-digest verify/read-only sealした後、endpoint `BootInfoSealed -> Active`と
runnable/service-generation selectionを一つのvisibility-last transactionでcommit
する順序だけである。途中にparticipant実行を挟まない。

required peer/serviceが既にrunnableなら、libOS policyはold generationとimmutable
BootInfoをretainしたままreplacement affected generation(s)をunpublishedで構築し、
new endpoint seal/Active後にservice-generation routeをatomic switchし、その後だけ
old generationをretireする。失敗時はunpublished replacementを破棄しold generationを
変更しない。Kernelはrestart/route policyを持たず、unpublished reservation、
protection publication、rollback、retirement mechanismだけを提供する。

現行`exo_grant`は同一rights委譲であり、このtarget-specific attenuationを作る
authorityとして使わない。generic type-`0x08` operationとcross-kind利用も拒否する。
KEX `type_tag=0`はPHYS_PAGEとwildcardが衝突するためauthorityにしない。正規契約は
`docs/plans/producer-isolated-spsc-transport-v1.md`である。

Normative V1 budgets are: system endpoints 64, local BootInfo entries 16,
regions 256, protected objects 258（kind-1 `SpscRegionProjection` 256 +
kind-2 `ExecutionLifecycleBinding` 1 + initial-image export kind 3 one slot）、region max 2048 pages、endpoint max
2051 pages、active total
4352 pages、1 extent/region、4 extents/endpoint、16 endpoints/address space、
6 CapSlots/endpoint、96 endpoint CapSlots + 32 mandatory non-endpoint
headroom、core 512 KiB、syscall scratch 2 KiB。17th endpoint、local entry
17件、6 free CapSlot未満、64-entry system registryを1 processへ投影、または
各budget overflowはmutation-zero `ENOSPC`であり、`MAX_CAPS_PER_PROC=128`を
増やさない。

Kernel endpoint owner state is exactly
`Empty -> Reserved -> Projected -> BootInfoSealed -> Active -> Invalidating -> Retired|Poisoned`.
`BootInfoSealed -> Active` and runnable/service-generation selection publish
visibility atomically. Pre-active failure rolls back every staged
object/extent/lease/CapSlot/EventTx/record. Post-active
failure retains custody in `Poisoned`; PHYS_PAGE reuse and legacy fallback are
forbidden.

---

## 5. Syscall 一覧（v0.1）

| #  | 名前                    | 引数                                                    | 成功時          | ミス時       | 説明                                  |
| -- | --------------------- | ----------------------------------------------------- | ------------ | --------- | ----------------------------------- |
| 501 | **`exo_revoke`**      | `(const capability *cap, u32 lease_id, u64 deadline_ticks, u32 flags)` | 0 | `-ENOENT` / `-EPERM` / `-EINVAL` | `lease_id==0` は所有資源の release。`lease_id!=0` は lease の revoke を開始（deadline は tick 基準、v0 は poll/ack）。 |
| 502 | **`exo_claim`**       | `(u32 res_id, u32 rights, claim_receipt_v1 *out)` | `0` | `-EPERM` / `-EBUSY` | exact 24-byte receiptへ capability と `NewlyAcquired` / `AlreadyOwnedByCaller` を同時copyoutし、copy成功後だけclaim publicationをcommitする。capability-only outputは存在しない。 |
| 503 | **`exo_grant`**       | `(u32 pid, const capability *cap, u16 domain, u32 *out_lease_id)` | 0 | `-EPERM` / `-EBUSY` / `-EINVAL` | `CAP_D` の委譲時に `out_lease_id!=NULL` を指定すると lease_id を発行（v0 opt-in）。EventTx/DMA の委譲は influence 検査で `-EPERM` になりうる。 |
| 504 | **`exo_page_map`**    | `(capability *page_cap, void *vaddr, u32 perm)`       | 0            | `-EACCES` | page_cap 検証後 PTE 設定                |
| 505 | **`exo_set_pgfault`** | `(void *handler)`                                     | 0            | —         | 互換用の PF ハンドラ登録（v0 は記録のみ）              |
| 506 | **`exo_bind_irq`**    | 旧 ABI の予約番号 | — | `-ENOSYS` | 廃止。538 番の `exo_bind_irq2` を使う。 |
| 507 | **`exo_abort`** | `()` | x86_64 は現在の PID があれば `0` | x86_64 で PID がなければ `-EPERM`、AArch64 は `-ENOSYS` | 自己終了用に定めた番号。現状はどちらの CPU でも終了処理と資源の回収を行わない |
| 509 | **`exo_set_entry`**   | `(const capability *root, void *entry, void *stack)` | 0            | `-EINVAL` | 子空間のエントリポイントとユーザスタックを記録                |
| 510 | **`exo_yield_to`**    | `(u32 pid)`                                           | 0            | `-ESRCH`  | 自 CPU を明示的に `pid` へ譲渡               |
| 511 | **`exo_wait`** | `(u32 pid, u32 nohang, u64 flags)` | 終了status | `-EAGAIN` / `-ENOENT` / `-EINVAL` / `-EPERM` | `flags=0`は既存の終了状態消費。bit 23がある場合だけ`flags=1,pid!=0,nohang=1`で非消費の終了状態観測。未知flags、観測のblocking/cooperative指定はeffect前に拒否。 |
| 512 | **`exo_set_resume`**  | `(void *entry, void *stack)`                         | 0            | — | scheduler handoff/PF 復帰先を登録。現行は **DisplayOS のみ有効**、他 PID の更新は無視 |
| 513 | **`exo_memcpy`**      | `(const capability *dst_root, void *dst, const void *src, usize len)` | exact `bytes` | `-EINVAL/-ENOMEM/-EFAULT/-EPERM/-EBUSY` | AArch64 の未 prepared 初期イメージへ 1..65536 bytes をコピー。exact creator/root・所有 4 KiB backing・MappingLease/RES custody を要求。x86_64 は `-ENOSYS` |
| 514 | **`exo_alloc_and_map`** | `(const capability *root, void *vaddr, u32 perm)` | 0 | `-EPERM` | 4KiB を確保し target の page table に map。`root==NULL` は rootless window のみ許可 |
| 516 | `SYS_EXO_RESET_RING` | 未記載 | 未記載 | 未記載 | 説明未記載 |
| 517 | `SYS_EXO_FORCE_REBIND_RING` | 未記載 | 未記載 | 未記載 | 説明未記載 |
| 518 | `SYS_EXO_BIND_STDOUT` | 未記載 | 未記載 | 未記載 | 説明未記載 |
| 520 | `SYS_EXO_MAP_CAPS` | 未記載 | 未記載 | 未記載 | 説明未記載 |
| 528 | **`log_register_sink`** | `(void *ring, usize len, log_sink_capability_v1 *inout_cap, usize cap_len)` | `sink_id` | `-EINVAL` / `-EFAULT` / `-EBUSY` | `inout_cap==NULL && cap_len==0` は legacy registration。strict request envelope と exact size を渡すと Kernel が owner PID / generation / W|D CapToken を safe-copy で返す。active slot を上書きしない。 |
| 529 | **`log_bind`** | `(u32 sink_id, const log_sink_capability_v1 *cap, usize cap_len)` | `0` | `-EINVAL` / `-EFAULT` / `-EACCES` / `-ENOENT` | `cap==NULL && cap_len==0` は legacy numeric sink のみ。strict sink は exact-size capability envelope、current generation、token、owner/resource binding を必須とし、numeric bind を `-EACCES` で拒否する。`sink_id=0,cap=NULL,cap_len=0` は serial route restore。 |
| 530 | **`exo_sched_handoff`**（alias: `exo_run_for` legacy） | `(u32 pid, u32 budget)` | 0 | `-EPERM` / `-EBUSY` / `-EAGAIN` | 指定 pid へ bounded scheduler handoff し、caller continuation は scheduler が管理する。`exo_run_for` 名は互換 alias。 |
| 531 | **`exo_telemetry`**   | `(telemetry_v1 *out, usize len)`                     | 0            | `-EINVAL` | scheduler / preempt / fault カウンタを取得 |
| 532 | **`exo_namespace_query`** | `(u32 pid, namespace_config *out, usize len)` | 0 | `-ESRCH` / `-EINVAL` | 指定 PID（0=呼出元）の namespace バインディングを `namespace_config` 形式で取得 |
| 533 | **`cap_query`**       | `(u32 pid, capability_info_v1 *out, usize len)`       | `total_caps` | `-ESRCH` / `-EINVAL` | 指定 PID（0=呼出元）の Capability を最大 `len` 件コピーし、総件数を返す |
| 535 | `SYS_EXO_PORT_IN` | 未記載 | 未記載 | 未記載 | 説明未記載 |
| 536 | `SYS_EXO_PORT_OUT` | 未記載 | 未記載 | 未記載 | 説明未記載 |
| 537 | `SYS_EXO_PROC_STATS` | 未記載 | 未記載 | 未記載 | 説明未記載 |
| 641 | **`exo_register_dma_v2`** | `(DmaRegistrationRequestV2 *request, capability *out, usize reserved_zero)` | `0` | `-EPERM` / `-EINVAL` / `-EBUSY` / `-ENOSYS` / `-EIO` | explicit bindingとcaller-owned exact page-capability列を同一CAP guardで検証する。activationがない場合はDMAを公開しない。`-EIO`は結果不明であり、leaseを再利用できない。 |
| 538 | **`exo_bind_irq2`**   | `(capability *irq_cap, u32 ring_len, u64 *out_uva3)` | `0`          | `-EINVAL` / `-EPERM` / `-EACCES` / `-ENOMEM` | IRQ ring v2。カーネルがページを確保し、`out_uva3[0..3]` に `state/buffer/doorbell` の UVA を返す。state/buffer は RO、doorbell は RW。 |
| 545 | `SYS_EXO_SCHED_CONFIG_SET` | 未記載 | 未記載 | 未記載 | 説明未記載 |
| 546 | `SYS_EXO_SCHED_CONFIG_GET` | 未記載 | 未記載 | 未記載 | 説明未記載 |
| 547 | `SYS_EXO_SCHED_AFFINITY_SET` | 未記載 | 未記載 | 未記載 | 説明未記載 |
| 548 | `SYS_EXO_SCHED_AFFINITY_GET` | 未記載 | 未記載 | 未記載 | 説明未記載 |
| 555 | **`exo_reclaim_poll`** | `(exo_reclaim_request_v1 *out, usize len)`           | `0`          | `-EAGAIN` / `-EINVAL` | 低メモリ時のリクレーム要求を取得。要求が無い場合は `-EAGAIN` を返す |
| 556 | **`exo_reclaim_release`** | `(u32 session_id, const exo_reclaim_release_v1 *entries, usize count)` | `released_pages` | `-EPERM` / `-EINVAL` | 指定 PFN をカーネルへ返却し、必要に応じて swap-out 済みであることを通知 |
| 557 | **`exo_reclaim_status`** | `(u32 session_id, u32 status_flags, u32 released_pages)` | `0` | `-EINVAL` | セッション完了・延期を報告し、追加要請やデッドラインを調整 |
| 549 | **`storage_ipc_submit`**（legacy） | `(storage_ipc_request *req, usize len)`           | — | `-ENOSYS` |（deprecated）I/O 要求 enqueue は shared-mem queue を libOS が直接操作する。旧 syscall は無効化（ENOSYS）。 |
| 550 | **`storage_namespace_grant`** | `(u32 namespace_id, u32 device_mask)`      | `0`          | `-EPERM` / `-EINVAL` | FS namespace に対し StorageOS デバイス (bitmask) へのアクセス権を付与 |
| 570..571 | —（未割当て） | — | — | `-ENOSYS` | 旧 raw IOMMU map/unmap route は削除済み。ABI 定数、arch dispatch、linux_compat adapter を置かず、unknown/unassigned syscall として fail-closed にする。 |
| 572 | **`exo_event_create`**  | `(capability *out, u32 rate, u32 burst, u32 target_pid, u32 flags)` | `0` | `-EINVAL` / `-EBUSY` / `-EPERM` | EventTx(doorbell) を生成。`target_pid=0` は self。v0 は self-target のみ許可。 |
| 573 | **`exo_event_signal`**  | `(const capability *cap, u32 flags)`                  | `0`          | `-ENOENT` / `-EPERM` / `-EINVAL` | EventTx を signal。tokens==0 の間は通知せず pending を立てる（成功扱い）。 |
| 574 | **`exo_event_query`**   | `(eventtx_stats_v1 *out, usize len, u32 event_id, u32 flags)` | `0` | `-EINVAL` / `-ENOENT` / `-EPERM` | EventTx 統計を取得。`event_id=0` はグローバルサマリ。 |
| 575 | **`exo_lease_poll`**    | `(lease_notice_v1 *out, usize len)`                   | `0`          | `-EAGAIN` / `-EINVAL` | 自プロセス宛の lease revoke 通知を 1 件取得（無ければ `-EAGAIN`）。x86_64 実装済み。aarch64 は dispatch 配線済みだが現状 ENOSYS 応答。 |
| 576 | **`exo_lease_ack`**     | `(u32 lease_id)`                                      | `0`          | `-ENOENT` / `-EPERM` / `-EBUSY` | lease revoke を受理し、(owner==consumer の場合は EventTx 停止/DMA IOMMU unmap/ResTable release を先に実施して) cap_table から除去する。失敗時は `-EBUSY`。x86_64 実装済み。aarch64 は dispatch 配線済みだが現状 ENOSYS 応答。 |
| 577 | **`exo_lease_query`**   | `(u32 lease_id, lease_info_v1 *out, usize len)`        | `0`          | `-ENOENT` / `-EPERM` / `-EINVAL` | lease の状態を取得（provider/consumer のみ許可）。x86_64 実装済み。aarch64 は dispatch 配線済みだが現状 ENOSYS 応答。 |
| 578 | **`exo_pt_commit`**     | `(const maptx_header_v1 *tx, usize tx_len, maptx_result_v1 *out, usize out_len)` | `0` | `-EINVAL` / `-EPERM` / `-EBUSY` / `-EACCES` | MapTx（pt_commit）を検査し、現在の PID/CR3 の page table に適用（v0: 4KiB 単位、self のみ）。 |
| 579 | **`exo_commit`**        | `(const void *tx, usize tx_len, const commit_cert_v1/v2 *cert, usize cert_len, commit_result_v1 *out, usize out_len)` | `0` | `-EINVAL` / `-EPERM` / `-EBUSY` / `-ENOSYS` / `-EACCES` | `commit(tx, cert)` を検査し、許可された特権遷移のみを適用（現状 apply は kind=MapTx のみ）。x86_64 は V1 互換と V2 domain-separated tx/witness hash 検査を実装済み。aarch64 は dispatch 配線済みだが現状 ENOSYS 応答。 |
| 580 | **`exo_lease_stats`**   | `(lease_stats_v1 *out, usize len)`                     | `0`          | `-EINVAL` | lease 状態（Active/Revoking/Revoked）のサマリを取得（HUD 用）。x86_64 実装済み。aarch64 は dispatch 配線済みだが現状 ENOSYS 応答。 |
| 581 | **`exo_abi_query`**     | `(void *out, usize len)`                               | `0`          | `-EINVAL` | `ExoAbiHeaderV1 + feature_bits` を返す（len が不足なら `-EINVAL`）。 |
| 582 | **`exo_cache_maint`**   | `(const capability *buf_cap, u64 offset, u64 len, u32 op)` | `0` | `-EINVAL` / `-EPERM` / `-EIO` / `-ENOTSUP` | キャッシュ操作（FLUSH/INVALIDATE/FLUSH_INVALIDATE）。INVALIDATE は CAP_R 必須、FLUSH/FLUSH_INVALIDATE は CAP_W 必須。範囲は cacheline に丸めて処理。aarch64 実装済み。x86_64 は dispatch 配線済みだが現状 ENOSYS 応答。 |
| 583 | **`exo_waitset_wait`**  | `(u64 mask, u64 timeout_ns, void *out_events, usize out_len)` | `n_ready` | `-EINVAL` | WaitSet V1。`timeout_ns=0` は無期限。`out_events=NULL` は待機のみ。 |
| 584 | **`exo_waitset_ctl`**   | `(u32 op, u64 handle)`                                 | `0`          | `-EINVAL` | WaitSet V1 の拡張制御（v1 は no-op 互換）。 |
| 585 | **`sched_reservation_create`** | `(const sched_reservation_v1 *spec, usize spec_len, capability *out, usize out_len)` | `0` | `-EINVAL` / `-EBUSY` | Reservation を生成し capability を返す。 |
| 586 | **`sched_reservation_update`** | `(const capability *cap, const sched_reservation_v1 *spec, usize spec_len)` | `0` | `-EINVAL` / `-EPERM` | Reservation spec を更新。 |
| 587 | **`sched_reservation_attach`** | `(const capability *cap, u32 pid)`              | `0`          | `-EINVAL` / `-EPERM` | Reservation を PID に attach。 |
| 588 | **`sched_reservation_stats`**  | `(const capability *cap, sched_reservation_stats_v1 *out, usize len)` | `0` | `-EINVAL` / `-EPERM` | Reservation stats を取得。 |
| 589 | **`exo_irq_affinity_set`** | `(u32 irq_line, const irq_affinity_v1 *cfg, usize len)` | `0` | `-EINVAL` / `-EPERM` | IRQ の CPU affinity を設定。mask は online CPU に AND される。 |
| 590 | **`exo_irq_affinity_get`** | `(u32 irq_line, irq_affinity_v1 *out, usize len)` | `0` | `-EINVAL` | IRQ の CPU affinity を取得（未設定時は mask=0）。 |
| 591 | **`exo_set_pgfault_v1`** | `(const exo_pgfault_config_v1 *cfg, usize len)` | `0` | `-EINVAL` / `-EPERM` | pgfault upcall の handler/stack を登録（v1）。 |
| 592 | **`exo_pgfault_return`** | `()` | `0` | `-EINVAL` / `-EPERM` | pgfault upcall から復帰し、元のコンテキストを再開。 |
| 593 | **`exo_kill`** | `(u32 pid)` | `0` | `-EINVAL` / `-EPERM` / `-ENOENT` | 指定 PID を終了させる最小制御 API。 |
| 594 | **`exo_linux_stdin_feed`** | `(u32 target_pid, const u8 *buf, usize len)` | `bytes` | `-EINVAL` / `-EFAULT` / `-ENOSYS` | Linux compat stdin キューへ bytes を投入。aarch64/x86_64 の双方で dispatch 配線済み。 |
| 595 | **`exo_linux_fwd_cfg`** | `(u64 op, u64 arg1, u64 arg2)` | `0` | `-EINVAL` / `-EFAULT` / `-EPERM` / `-ENOSYS` | Linux forward 制御。`SET_MODE(1)` / `SET_MASK(2)` / `GET_STATE(3)` を受ける。現行 kernel 実装は aarch64 のみで、制御面は OrchestratorOS PID に限定する。 |
| 596 | **`exo_linux_fwd_bind`** | `(u32 server_pid)` | `0` | `-ENOENT` / `-EPERM` / `-ENOSYS` | Linux forward server PID を登録する。現行 kernel 実装は aarch64 のみで、bind 前に caller 権限と target PID の存在を検証する。 |
| 597 | **`exo_linux_fwd_recv`** | `(void *req_out, usize req_len, u64 timeout_ticks)` | `0` | `-EINVAL` / `-EFAULT` / `-EPERM` / `-EAGAIN` / `-ETIMEDOUT` / `-ENOSYS` | `LinuxForwardReqV1` を 1 件受信する。aarch64 のみ実装で、queue transport から request を取り出す。 |
| 598 | **`exo_linux_fwd_resp`** | `(const void *resp, usize resp_len)` | `0` | `-EINVAL` / `-EFAULT` / `-EPERM` / `-ENOENT` / `-EBUSY` / `-ENOSYS` | `LinuxForwardRespV1` を 1 件返す。aarch64 のみ実装で、queue transport 上の inflight request に対応する response を返す。 |
| 599 | **`exo_trace_arm`** | `(u64 kind, u64 target_pid, u64 fd_hint, u64 flags)` | `0` | `-EINVAL` / `-EPERM` / `-ENOSYS` | moment-scoped observability control。bounded trace window を arm する制御面であり、trace output 自体を release proof にしない。 |
| 600 | **`exo_agent_process_image_broker_bind`** | `(u32 server_pid)` | `0` | `-EINVAL` / `-EPERM` / `-ENOENT` / `-ENOSYS` | bounded process-image broker endpointをbindする。kernelはdelivery先の相関だけを所有する。 |
| 601 | **`exo_agent_process_image_broker_recv`** | `(agent_process_image_broker_delivery_record_v1 *out, usize out_len, u64 timeout_ticks)` | `0` | `-EINVAL` / `-EFAULT` / `-EPERM` / `-EAGAIN` / `-ETIMEDOUT` / `-EBUSY` / `-ENOSYS` | Linux `execve` process-image request を kernel の bounded delivery queue から bound libOS broker へ渡す。payload は `kagiroi.abi.agent_process_image_broker_delivery_record.v1`。kernel は policy/spawn 判断を持たない。 |
| 602 | **`exo_agent_process_image_broker_resp`** | `(const agent_process_image_broker_response_record_v1 *resp, usize resp_len)` | `0` | `-EINVAL` / `-EFAULT` / `-EPERM` / `-ENOENT` / `-EBUSY` / `-ENOSYS` | bound libOS broker が `kagiroi.abi.agent_process_image_broker_response_record.v1` を返す。kernel は delivery/request digest と caller lineage の相関だけを検査し、process replacement / stdio / wait / ledger の意味判定は AgentWorkspaceOS/libOS 側に置く。 |
| 603 | **`exo_linux_proc_image_enroll`** | `(u32 pid, u64 stack, u64 initial_cwd)` | `0` | `-EINVAL` / `-EPERM` / `-ENOSYS` | libOS loader が構築済み Linux process image を明示登録する。 |
| 604 | **`exo_rootfs_read_at`** | `(member_or_path, path_len, offset, out, len, mode)` | `bytes` | `-EINVAL` / `-EFAULT` / `-ESTALE` / パス解決エラー / `-ENOSYS` | AArch64 の rootfs 読み取り。出力先の先頭32バイトに 653 で得た SHA-256 を置く。モード4は 653 が返した書庫メンバー番号と `path_len=0` を取り、固定された実体から最大1 MiB を返す。モード5はパスとその長さを取り、global view の inline データを最大64 KiB 返す。EOF は0を返す。 |
| 605 | **`exo_mapping_lease_bind`** | `(const mapping_lease_bind_request_v1 *req, usize req_len, mapping_lease_receipt_v1 *receipt, usize receipt_len, mapping_lease_physical_span_v1 *spans, usize span_capacity)` | — | `-ENOSYS` | PinnedMappingLeaseV1 のM0 ABI予約。feature bit 11は両archともoffで、protection/lease stateはM1まで未実装。 |
| 606 | **`exo_abort_env`** | `(const env_abort_capability_v1 *authority, env_abort_receipt_v1 *receipt)` | `0` | `-EINVAL` / `-EPERM` / `-EBUSY` / `-ENOSYS` | creator・target・root・resource generation に束縛された one-shot authority で未commit環境を回収する。aarch64のみ実装。 |
| 607 | —（未割当て） | — | — | `-ENOSYS` | 旧unkeyed create routeは削除済み。ABI定数、descriptor、arch dispatchを置かず、両archともunknown/unassigned syscallとしてfail-closedにする。reserved/bootstrap createは623/622だけを使用する。 |
| 608 | **`exo_commit_env`** | `(const env_abort_capability_v1 *authority)` | `0` | `-EINVAL` / `-EPERM` / `-EBUSY` / `-ENOSYS` | creation generationをexact消費して環境をcommitし、abort authorityを失効させる。aarch64のみ実装。 |
| 609 | **`sched_preempt_event_query`** | `(usize core_id, sched_preempt_event_v1 *out, usize out_len)` | `0` | `-EINVAL` / `-EFAULT` / `-EPERM` / `-EAGAIN` / `-EBUSY` / `-ESRCH` / `-ENOSYS` | full PID generation、core、nonwrapping token、publication state の exact 32-byte snapshot。aarch64 は `PUBLISHED` query を registered scheduler-consumer generation に claim し、x86_64 は replacement 完了まで `ENOSYS`。 |
| 610 | **`sched_preempt_event_ack`** | `(const sched_preempt_event_v1 *event, usize event_len)` | `0` | `-EINVAL` / `-EFAULT` / `-EPERM` / `-EAGAIN` / `-EBUSY` / `-ESRCH` / `-ENOSYS` | caller-owned QUERY claim と同一の `PUBLISHED` event だけを exact consume。missing/foreign/duplicate/wrong identity は fail-closed。 |
| 611 | **`exo_linux_terminal_completion_dequeue`** | 予約 | — | `-ENOSYS` | 旧 Linux 終了処理の予約番号。 |
| 612 | **`exo_linux_terminal_completion_ack`** | 予約 | — | `-ENOSYS` | 旧 Linux 終了処理の予約番号。 |
| 613 | **`exo_linux_terminal_arm_reservation_dequeue`** | 予約 | — | `-ENOSYS` | 旧 Linux 終了処理の予約番号。 |
| 614 | **`exo_linux_terminal_arm_submit`** | 予約 | — | `-ENOSYS` | 旧 Linux 終了処理の予約番号。 |
| 615 | **`exo_linux_terminal_origin_dequeue`** | 予約 | — | `-ENOSYS` | 旧 Linux 終了処理の予約番号。 |
| 616 | **`exo_linux_terminal_origin_submit`** | 予約 | — | `-ENOSYS` | 旧 Linux 終了処理の予約番号。 |
| 617 | **`exo_create_env_v3`** | `(env_create_result_v3 *out, usize out_len, const env_create_request_v3 *request, usize request_len, const initial_image_creation_inputs_v2 *inputs, 336)` | `full_pid` | `-EINVAL` / `-EFAULT` / `-EPERM` / `-EBUSY` / `-EOPNOTSUPP` / `-ENOSYS` | caller-held request key（initiator、endpoint generation、nonce、digest）へ束縛したdynamic initial-image create。返却PIDはfull generation identity。aarch64のみ実装。 |
| 618 | **`exo_initial_image_prepared`** | `(const capability *root)` | `0` | `-EINVAL` / `-EPERM` / `-EBUSY` / `-ENOSYS` | exact root authorityを保持するcreatorがinitial imageのprepared transitionを一度だけ公開する。Root RESのowner/genを変えない遷移は既存dependencyと併存するread pinで全identityを保持し、退役/transfer権限を持たない。 |
| 619 | **`exo_spawn_endpoint_bind`** | `(spawn_endpoint_lease_v1 *out, usize out_len)` | `0` | `-EINVAL` / `-EFAULT` / `-EPERM` / `-EBUSY` / `-ENOSYS` | current callerへgeneration-exact spawn endpoint leaseをbindする。shared-memory markerはauthorityにしない。 |
| 620 | **`exo_initial_image_quarantine`** | `(u32 target_pid, const env_abort_capability_v1 *authority)` | `0` | `-EINVAL` / `-EPERM` / `-EBUSY` / `-ENOSYS` | exact creator/target/root/RES authorityでunknown-outcome initial imageをquarantineし、terminal ACKを返す。 |
| 621 | **`exo_create_env_v3_reconcile`** | `(env_create_reconcile_receipt_v1 *receipt, usize receipt_len, const env_create_request_v3 *request, usize request_len, u32 returned_full_pid, u64 reserved0)` | `0` | `-EINVAL` / `-EFAULT` / `-EPERM` / `-EBUSY` / `-ENOSYS` | V3 result copyout不一致をoriginal request keyとraw full PIDだけでTargetAbsentへ閉じる。未検証result/abort tokenは入力にしない。 |
| 622 | **`exo_create_bootstrap_initial_image_reconcile`** | `(bootstrap_initial_image_reconcile_receipt_v1 *receipt, usize receipt_len, u32 expected_reserved_pid, u64 delivery_epoch, u64 reserved0, u64 reserved1)` | `0` | `-EINVAL` / `-EFAULT` / `-EPERM` / `-EBUSY` / `-ENOSYS` | current creator、623のraw exact nonzero epoch、expected reserved PIDをretained bootstrap bindingとexact abort RES authentication snapshot（owner/generation/incarnation）へ照合し、同一transactionだけをTargetAbsentへ閉じる。未検証resultからauthorityを復元しない。 |
| 623 | **`exo_create_bootstrap_initial_image`** | `(bootstrap_initial_image_delivery_v1 *out, usize out_len, u32 expected_reserved_pid, const initial_image_creation_inputs_v2 *inputs, 336, const bootstrap_initial_image_admission_v1 *admission)` | `delivery_epoch` | `-EINVAL` / `-EFAULT` / `-EPERM` / `-EBUSY` / `-EOPNOTSUPP` / `-ENOSYS` | libOS-selected reserved targetと、callerが保持するgeneration-exact Kernel-minted spawn endpoint authorityをdistinct admissionで束縛してinitial imageを生成する。成功returnはretained bindingのseal generationと同一のnonzero epoch（`<= isize::MAX`）で、PIDでも単独authorityでもない。aarch64のみ実装。 |
| 624 | **`exo_abort_env_reconcile`** | `(u32 target_pid, const env_abort_capability_v1 *selector, env_abort_receipt_v1 *receipt)` | `0` | `-EAGAIN` / `-EINVAL` / `-EPERM` / `-EBUSY` / `-ENOSYS` | 606でteardown成功後にreceipt copyoutだけが失敗した場合、release前に保持したexact creator/target generation・root・abort RES authority incarnation selectorへ照合し、既生成のTargetAbsent receiptだけを再copyoutする。abort/teardown/quarantineを再実行せず、copyout成功ACKまたはexact creator exitまでPID-slot reuse fenceを保持する。aarch64のみ実装。 |
| 625 | **`exo_execution_lifecycle_bind`**（minor `0x0011` reserved; both arch explicit `ENOSYS`） | `(const bind_request_v1 *req, 40, bind_result_v1 *out, 72, 0, 0)` | `0` | `-EINVAL` / `-EBADMSG` / `-EFAULT` / `-EBUSY` / `-ENOSYS` | activation後はrequest/resultを非overlapとし、40-byte requestを1回copyし、72-byte prepared copyout成功後だけinfallible suffixでexact S-only endpointをpublishする。同一PID/role replayはretained resultを再copyし、remintしない。 |
| 626 | **`exo_execution_lifecycle_offer_submit`**（minor `0x0011` reserved; both arch explicit `ENOSYS`） | `(const execution_lifecycle_offer_submit_v1 *in, 704, 0, 0, 0, 0)` | `0` | `-EINVAL` / `-EBADMSG` / `-ESTALE` / `-ENOSPC` / `-ENOSYS` | activation後はexact fixed offerを64-slot mailboxへmutation-zero reserveする。 |
| 627 | **`exo_execution_lifecycle_endpoint_dequeue`**（minor `0x0011` reserved; both arch explicit `ENOSYS`） | `(execution_lifecycle_endpoint_event_v1 *out, 1024, 0, 0, 0, 0)` | `0` | `-EAGAIN` / `-EFAULT` / `-ENOSYS` | activation後はexact claimを二相copyし、copy faultは同一eventをrestoreする。 |
| 628 | **`exo_execution_lifecycle_endpoint_ack`**（minor `0x0011` reserved; both arch explicit `ENOSYS`） | `(const execution_lifecycle_endpoint_decision_v1 *in, 768, 0, 0, 0, 0)` | `0` | `-EINVAL` / `-EBADMSG` / `-ESTALE` / `-ENOSYS` | activation後はpermit/reject/invalidationをACKする。KernelはLinux policyを解釈しない。 |
| 629 | **`exo_execution_lifecycle_creator_dequeue`**（minor `0x0011` reserved; both arch explicit `ENOSYS`） | `(execution_lifecycle_creator_event_v1 *out, 512, 0, 0, 0, 0)` | `0` | `-EAGAIN` / `-EFAULT` / `-ENOSYS` | activation後はpermit/admitted receipt/invalidationをnon-authoritative dataとして二相copyする。 |
| 630 | **`exo_execution_lifecycle_creator_ack`**（minor `0x0011` reserved; both arch explicit `ENOSYS`） | `(const execution_lifecycle_creator_ack_v1 *in, 256, 0, 0, 0, 0)` | `0` | `-EINVAL` / `-EBADMSG` / `-ESTALE` / `-ENOSYS` | activation後はreceipt/invalidationだけをACKする。permit消費はminor `0x0012`のsyscall 608 V2だけが行う。 |
| 631 | **`exo_protected_endpoint_local_projection_verify`**（minor `0x0011` wire-only reserved; both arch explicit `ENOSYS`） | `(const protected_endpoint_local_projection_verification_request_v1 *in, 264, protected_endpoint_local_projection_verification_receipt_v1 *out, 120, 0, 0)` | `0` | `-EINVAL` / `-EBADMSG` / `-EFAULT` / `-ESTALE` / `-ENOSYS` | policy-free correlation用。requestのgrantとfield-ordered six tokensをKernel retained endpoint ownerへexact照合し、proof-falseの120-byte receiptだけを返す。現行snapshotはhandler、libOS wrapper、production callerを持たない。 |
| 632 | `SYS_EXO_COMMIT_LOCAL_INITIAL_IMAGE` | 未記載 | 未記載 | 未記載 | ABI minor `0x0012` activates the admission-bound local initial-image commit on AArch64. |
| 634 | `SYS_EXO_OPAQUE_UART_RX_LEASE_V1` | 未記載 | 未記載 | 未記載 | AArch64-only, policy-free ownership of the physical UART RX drain. |
| 635 | `SYS_EXO_LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_V1` | 未記載 | 未記載 | 未記載 | AArch64-only, policy-free publication/revocation of one bounded private in-memory Linux-compatibility file. |
| 636 | `SYS_EXO_ALLOC_UNMAPPED_RAM_V1` | 未記載 | 未記載 | 未記載 | AArch64-only unmapped, zeroed, contiguous RAM allocation. |
| 637 | `SYS_EXO_IOMMU_CONTROL_V2` | 未記載 | 未記載 | 未記載 | Exact IOMMU resource control. |
| 638 | `SYS_EXO_ENDPOINT_MMIO_V1` | 未記載 | 未記載 | 未記載 | x0=operation, x1=request pointer (QUERY: generation selector), x2=QUERY output. |
| 639 | `SYS_EXO_IOMMU_MAP_RUN_V2` | 未記載 | 未記載 | 未記載 | AArch64-only exact binding-owned contiguous RAM mapping. |
| 640 | `SYS_EXO_IOMMU_PROBE_V2` | 未記載 | 未記載 | 未記載 | AArch64 diagnostic-only exact-resource probe. |
| 642 | `SYS_EXO_IOMMU_BINDING_DELEGATION_V2` | 未記載 | 未記載 | 未記載 | Exact ENV_ROOT-bound IOMMU binding holder delegation/revoke. |
| 643 | `SYS_EXO_EVENTTX_PROJECTION_V1` | 未記載 | 未記載 | 未記載 | AArch64-only rights-reduced EventTx projection. |
| 644 | `SYS_EXO_EVENTTX_OBSERVE_V1` | 未記載 | 未記載 | 未記載 | Exact authenticated local read capability, CAP/RES lifetime and EventTx counters. |
| 645 | `SYS_EXO_IOMMU_ACTIVATION_PREPARE_V2` | 未記載 | 未記載 | 未記載 | Root-bound candidate preparation/abort data; never DMA activation authority. |
| 646 | `SYS_EXO_IOMMU_ACTIVATION_MAPPING_V2` | 未記載 | 未記載 | 未記載 | Root/nonce/Binding-scoped bootstrap mapping, never normal DMA activation. |
| 647 | `SYS_EXO_IOMMU_ACTIVATION_DEVICE_V2` | 未記載 | 未記載 | 未記載 | Exact normal candidate device/fence custody; no BME ARM operation. |
| 648 | `SYS_EXO_ENDPOINT_DMA_V1` | 未記載 | 未記載 | 未記載 | Current target active DMA Cap selects exact normal endpoint BME lifetime. |
| 649 | `SYS_EXO_PCI_IRQ_CONTROL_V1` | 未記載 | 未記載 | 未記載 | Exact currently bound PCI IRQ cap, line rearm/retirement/observation. |
| 650 | `SYS_EXO_INITIAL_IMAGE_READONLY_CAP_V1` | 未記載 | 未記載 | 未記載 | Source-authenticated RAM R-only preview / exact Creating BootInfo publication. |
| 651 | `SYS_EXO_INITIAL_IMAGE_ACTIVATE_V1` | 未記載 | 未記載 | 未記載 | ENV_ROOT(S)-bound initial runnable-source publication after actual creator ACK. |
| 652 | `SYS_EXO_IMAGE_REPLACEMENT_V1` | 未記載 | 未記載 | 未記載 | Request-owned unpublished image preparation and exact same-PID exchange. |
| 653 | `SYS_EXO_ROOTFS_METADATA_V1` | `(name, name_len, out, out_len, query, directory)` | 固定長属性は `0`、公開書庫は返信バイト数 | `-EINVAL` / `-EFAULT` / `-ESTALE` / パス解決エラー | query=0 の属性は global view。 `PUBLIC_COMPONENT_QUERY_V2` は同じ版のディレクトリにある一要素を返す。IOOS が名前とリンクを解決し、Kernel が公開範囲と選択済みメンバーを照合する。 |
| 663 | `SYS_EXO_INITIAL_IMAGE_FILE_RANGE_V1` | `(root_cap, archive_member, 0, request)` | `0` | `-EINVAL` / `-ESTALE` / `-EPERM` / `-EBUSY` / `-EAGAIN` | 呼び手の Creating イメージに、メンバー番号・長さ・SHA-256 が一致するページ範囲を取り付ける。 |
| 668 | `SYS_EXO_BOOT_VIEW_V1` | `(op, a1, a2, a3, a4, a5)` | op依存 | op依存 | 起動索引を扱う。op 5 は、制限資格でワークスペースのない呼び手が保持する起動書庫の dirfd を、現在のマップ世代に結合する。`(5, dirfd, out, room, epoch, 0)` は相対名の基点のバイト数を返す。フィルターや変更・共有 root の呼び手には基点を渡さない。 |

名前列が `SYS_EXO_*` 定数名の行は、`abi/src/syscall.rs` の定数名と番号を機械的に転記したもので、引数・戻り値は本書に未記載である。説明列は同 file の doc comment 先頭文（英語）の転記で、doc comment が無い定数は「説明未記載」とする。

minor `0x0011`では上表のexact syscall名
`exo_execution_lifecycle_bind`、`exo_execution_lifecycle_offer_submit`、
`exo_execution_lifecycle_endpoint_dequeue`、`exo_execution_lifecycle_endpoint_ack`、
`exo_execution_lifecycle_creator_dequeue`、
`exo_execution_lifecycle_creator_ack`を625..630へ予約するが、x86_64 / aarch64の
全6番号は明示的に`-ENOSYS`を返し、feature bit 15は両archともoffである。
syscall 631も同minorでwireと番号だけを予約し、両archで明示`-ENOSYS`、
libOS wrapper/caller zero、`acceptance_eligible=0`、`release_proof=0`を維持する。
minor `0x0012`では、両archのexact BootInfo read-only seal、protected endpoint owner、
six-CapSlot projection、internal four-range MappingLease、EventTx split、lifecycle
small profile、structured roundtrip、caller-zero guard、syscall 608 V2、production
origin `0 -> 1`が同一snapshotで成立した場合だけ、両archのprotected-endpoint
surface 625..631を有効化し
`EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1`を両archでadvertiseする。

#### 5.0.1 Generic claim receipt V1

`ClaimReceiptV1` は `repr(C)` の exact 24-byte output である。`version=1`、`reserved0=0`、`disposition` は `1=NewlyAcquired` または `2=AlreadyOwnedByCaller` だけを受理する。libOS は3項目をexact validationし、未知version、未知disposition、non-zero reservedを拒否する。

```c
typedef struct {
    u16 version;       // = 1
    u16 disposition;   // 1=NewlyAcquired, 2=AlreadyOwnedByCaller
    u32 reserved0;     // = 0
    capability capability; // exact 16-byte CapToken
} claim_receipt_v1;
```

Kernel は full receipt 範囲の writable MappingLease をclaim mutation前に取得し、receipt全体のcopyout成功後だけ RES owner と CapTable publicationをcommitする。`AlreadyOwnedByCaller` は、exact owner、exact resident token、exact rights、resource classから導出されるexact namespace/domain、およびnon-cycling publication epochをpinしたmutation-zero observationである。different rights、missing/ambiguous slot、scope mismatch は既存slotを書き換えず拒否する。minor `0x0011` の `claim_scope_class_v1` は全typeをSSOT分類し、generic hardware/libOS class (`0x0..=0x3`, `0x6..=0x7`) は `fs/GENERIC`、DMA/EventTx/ENV_ROOT (`0x4`, `0xD`, `0xE`) は `pid/PID` のexact resident observationだけを許し、`0x08 PROTECTED_ENDPOINT`は`NotObservable`である。type `0x08`はgeneric claim、grant、transfer、`SYS_EXO_REVOKE`の`lease_id=0` generic drop、page-mapを全て拒否し、将来のtyped constructor/operationはimmutable registry `object_kind`を照合する。preempt consumer、spawn endpoint、env abort、scheduler reservation、LogSink、Kernel private (`0x5`, `0x9..=0xC`, `0xF`) も `NotObservable` とし、各typed protocolだけで扱う。Kernel-minted classのslot不在時generic mintは常に拒否する。libOS は BootInfo token と返却tokenの全byte一致を確認してからtrusted cacheへ格納する。

Fresh publication は事前に `CAP_S` を要求し、hidden CapSlot reservationとRES claimをcopyout後のinfallible suffixで同時commitする。`NewlyAcquired` だけがその高水準transactionのrollback対象になり、`AlreadyOwnedByCaller` はshared process custodyとしてretainする。Fresh owner はcopyable `NamespaceProvisioningPlan` grantから再構築せず、claim時に生成したmove-only bounded inventoryを`SpawnPlan`へ移す。rollbackはinventoryを`take`して一度だけconsumeし、二回目はterminal no-op、spawn成功だけがownerを明示的にsuccess-terminalへ移す。plan overflow、duplicate、mismatchでfresh claimを格納できない場合は即時exact revokeし、revoke失敗は同じ論理上限を持つmove-only custody quarantineへ保持を試みる。格納は巨大なstack配列ではなく有界heapを使い、容量超過・heap確保失敗でもexact ownerを返す。quarantine insertionより先にspawn admission poisonをpublishし、保持不能時は返されたexact ownerを保持するnonreturn `black_box + spin_loop` 内でterminal fail-stopする。これは`0379900c4`の格納方式変更を反映し、claim所有権の消失や失敗の成功扱いを許さない。`lease_id==0` の自己解放も caller が exact owner かつ exact capability holder であり、かつresident tokenが `CAP_S` を持つことを再検証する。generic / allocator / lifecycle の別による `CAP_S` bypass は存在しない。

#### ネットワーク権限候補の exec

LinuxCompat にイメージ構築を依頼する libOS は、652 の
`OP_BEGIN_V1` と `BEGIN_SERVER_BUILT_V1` で ticket を受け取る。
667 の `SELF_OP_OPEN_IMAGE_BUILD_V1` でその ticket の専用窓を開く。
引数は x1 が ticket、x2 が `FilesInfoV1` の出力先、x3 がそのバイト数。
成功時の kind は `FILES_KIND_IMAGE_BUILD_V1`。x4 と x5 はゼロ。

libOS は slot 0 に `ImageBuildRequestV1` と ticket を書き、667 の
`SELF_OP_RING_IMAGE_BUILD_V1` に接続 ID と ticket を x1、x2 で渡す。
x3 から x5 はゼロ。要求と応答の sequence は ticket で、登録に成功した
ticket は再送できない。LinuxCompat は 666 の Files poll が示す
`FILES_OP_IMAGE_BUILD_V1` だけを処理し、`SERVICE_OP_WAKE_V1` の x3
に同じ ticket を渡して応答する。待機の期限は既存接続と同じ 2 秒。

カーネルは呼び手の完全 PID、アドレス空間と世代、LinuxCompat の束縛世代、
有効な候補権限を照合する。フィルターが有効な呼び手とアドレス空間を
共有する呼び手はこの経路を使えない。私有ワークスペースがある場合は
その世代とファイルシステム名前空間も照合する。窓でできる操作は
構築依頼一件で、通常の名前操作やファイル記述子の取得は拒否する。
LinuxCompat が検証して読み込んだ公開実行ファイルと権限が指す
実行ファイルの一致を、カーネルが切り替え時に確かめる。

#### 5.1.1 Initial-image delivery V1（minor 0x0010）

`BootstrapInitialImageDeliveryV1` は `repr(C)` のexact 80-byte envelopeである。

```c
typedef struct {
    u16 version;          // = 1
    u16 size;             // = 80
    u32 reserved0;        // = 0
    u64 delivery_epoch;   // exact nonzero seal generation
    bootstrap_initial_image_result_v1 result; // exact 64 bytes
} bootstrap_initial_image_delivery_v1;

typedef struct {
    u16 version;          // = 1
    u16 size;             // = 64
    u32 reserved0;        // = 0
    u32 holder_pid;       // exact syscall caller
    u32 expected_reserved_pid;
    spawn_endpoint_lease_v1 endpoint_lease;
    u64 reserved1;        // = 0
    u64 reserved2;        // = 0
} bootstrap_initial_image_admission_v1;
```

- syscall 623はmutation前に`out_len==80`、namespaceのzero-reserved、admissionの`version/size/reserved*`、exact holder、expected PIDのreserved inventory範囲、endpoint lease shapeを検証する。さらにcurrent callerが保持するendpoint RESのowner/generation/tokenをexact authenticateしてpinし、creation完了までrotation/revokeを排他する。Kernelはservice名やreserved PIDの業務policyを解釈しない。
- libOSはraw syscall returnをenvelope読取より先に保持し、`version/size/reserved0`、raw epoch一致、reserved PID、creator、root/abort bindingをすべて検証してから`BootstrapInitialImageResultV1`を採用する。検証失敗時は未検証`result.pid`、`result.abort`、capabilityをauthorityに使ってはならない。
- syscall 622のcaller入力側mutation keyはcurrent creator、caller-held `expected_reserved_pid`、623のraw `delivery_epoch`だけである。Kernel側ではretained bootstrap bindingに加え、abort RESのexact authentication snapshot `{owner, generation, incarnation}` とcurrent RES tableを再照合し、同一incarnation以外を拒否する。引数2/3はこの順序を固定し、`reserved0/reserved1`は0だけを受理する。stale epoch、wrong creator/PID、epoch 0、reclaimed abort RES incarnation、future/current generation cross-wireはmutation-zeroで拒否する。
- `BootstrapInitialImageReconcileReceiptV1` はexact 48 bytesを維持する。`state=TARGET_ABSENT`、`returned_pid==expected_reserved_pid`、`seal_generation==delivery_epoch`、creator/root/address revisionがretained Kernel custodyと一致した場合だけ有効である。copyout失敗はACKを保持し、同じexact keyのreplayは`replayed=1`としてresourceを二度releaseしない。
- creator generationが623の未commit bootstrapを残して終了した場合、Kernelは外部delivery selectorが残っていれば先に消し、prepared後も保持するprivate provenanceでexact ownerを照合する。targetを`QuarantinedClosed`へ固定し、owner releaseとtyped non-acceptanceの確認後にProcをpoisonしてからaddress pinを解放する。creator exit後に同じepochやRES incarnationを再利用できない。
- V3の621はoriginal request keyとraw full PID、reserved/bootstrapの622はreserved PIDとdelivery epochにそれぞれ分離する。V3からreserved/bootstrapへfallbackせず、未割当て607にはdescriptor、dispatch、reconcile入口を一切持たせない。
- 617..624はfeature bit 13 `INITIAL_IMAGE_DELIVERY_V1`で一括advertiseする。aarch64はhandled、x86_64は各番号を明示`ENOSYS`とする。
- このdelivery/reconcile receiptはcleanup observationであり、`acceptance_eligible=0`、`release_proof=0`を固定する。host-only output、serial text、screenshot、Codex self-reportをacceptanceへ昇格しない。

このA4.1 ABI sliceはinitial-imageのKernel mechanismを閉じるもので、製品メッセージ往復の完了を意味しない。現行product flagsは次を維持する。

```text
guest_codex_process_launch=true
product_messaging=false
fresh_backend_response=false
acceptance_eligible=false
release_proof=false
```

#### 5.1.2 Execution lifecycle staged ABI（minor `0x0011` frozen / `0x0012` planned）

minor `0x0011`は`PROTECTED_ENDPOINT_RESOURCE_TYPE_V1=0x08`、immutable
kind 1 `PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1` /
`SpscRegionProjection`、kind 2
`PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1` /
`ExecutionLifecycleBinding`、WaitSet bit 9/class 11、syscall 625..630とfixed
recordだけをfreezeする。type `0x08` payloadは
PIDではなくopaque nonzero Kernel allocator IDである。
`ExecutionLifecycleEndpointBindRequestV1`
はexact 40 bytes（header 8 + nonzero role digest 32）、
`ExecutionLifecycleEndpointBindResultV1`はexact 72 bytes
（header 8 + endpoint PID 4 + kind 2 2 + zero 2 + binding generation 8 +
S-only token 16 + binding digest 32）である。exact 88-byte token-free
descriptorもoffset 12にkind 2を持ち、sizeは変えない。旧96-byte in/out record、overlap range、
post-copyin request reread、copyout前publish、replay remintは受理しない。

LinuxCompatからOrchestratorOSへのexact 256-byte descriptor handoffと192-byte ACKは、
`ProducerIsolatedSpscTransportV1`の`LifecycleServiceAdmissionV1` profileだけを使う。
local UVAは`0x0000_0003_0700_0000`、windowは64 KiB、先頭4 pageを
request-data/request-control/response-data/response-controlへ割り当て、slotは1、
message上限はrequest 256 / ACK 192 bytesである。各target BootInfoはexact
160-byte dual-digest entry、4 kind-1 `SpscRegionProjection` range + 2 EventTx rangeを持ち、全range
`count=1`、resident CapSlotは6件である。PHYS_PAGEはKernel retained ownerだけが
4 contiguous extentとして保持し、各targetの4 regionは1つのinternal
4-range/4-span Kernel-owned MappingLeaseへbindする。local parserはlocal digestだけを
再計算し、common digestはexact target authorityとtyped Kernel verification receiptで
照合する。BootInfo、peer bytes、digest、receipt単体はauthorityでない。
Kernelはprotected object/extent/map/revokeとEventTx signal mechanismだけを持ち、
directory/role/replay policyを解釈しない。
BootInfoはdedicated exact leaf/page rangeでread-only sealし、AArch64 2 MiB block全体の
permission downgradeは禁止する。public PinnedMappingLeaseV1 M0は代替でない。
alternate transport、shared static、RemoteOps、`linux_forward` fallbackはない。

このservice-admission endpointはLinuxCompat/OrchestratorOS target
process-generation constructionの一部であり、live BootInfoへ追加しない。両full PID、
root、initial caps、object/extent/EventTx/lease/BIND capacityをunpublishedでreserveし、
両BootInfoをsealしてendpointをActiveにした後だけrunnable generationをatomic select
する。required serviceが既にrunnableならlive mutationを拒否し、libOS policyがold
generationをretainしたままreplacement affected generation(s)を構築・seal/Active・
atomic route switchし、その後oldをretireする。BINDはselected new LinuxCompat
generationからprepublished admission substrate上でのみ実行し、BootInfoを変更しない。

minor `0x0012`はsyscall 608 V2、唯一のBIND/adapter production origin、
run-permit消費、admitted receipt、両archのdedicated exact BootInfo read-only seal、
protected endpoint owner、exact six-CapSlot projection、internal four-range
MappingLease、EventTx split、lifecycle small profile、structured roundtrip、
caller-zero guard、feature bit 15の両arch advertiseを同一snapshotでcutoverする。
両archの全条件のいずれか、またはproduction origin `0 -> 1`が欠けるsnapshotは、
両archともbit offかつprotected-endpoint surface 625..631 `ENOSYS`のままにする。そこまでのtruthは
`initial_process_lifecycle_transport=false`、
`linux_process_lifecycle_production_origin_count=0`、
`product_messaging=false`、`fresh_backend_response=false`、
`acceptance_eligible=false`、`release_proof=false`である。

補足（AArch64 syscall 513）:
- root capability と最大 64 KiB の source bytes を所有メモリへ取り込んだ後、target MappingLease、全ページの exact allocator/RES receipt、root capability、未 prepared initial-image slot を保持する。creator、PID generation、root、address revision、descriptor、ページごとに唯一の依存 pin を検査する。
- source fault、上限超過、共有/coarse/非所有 mapping、prepared/commit/abort 中の image、欠落・矛盾する依存記録はコピー前に拒否する。最終 RX 権限を変更せず、物理 backing に書き込み、既存 cache-maintenance primitive を呼ぶ。これは実 guest の instruction-cache 同期完了の証明ではない。
- 成功は全 byte コピーと再検査後の exact count。書き込み後の整合性喪失は Kernel invariant fail-stop とし、通常 errno、部分成功、暗黙 retry に置換しない。sealed BootInfo と既存 runnable image は対象外である。

補足（AArch64 initial-image abort の資源回収）:
- `ABORTING` かつ last-root の単一 image は、実 Proc release reservation、address writer、root execution writer の下で、descriptor・allocator identity・全 backing dependency を棚卸しし、exact dependency-aware RES reservation を取得する。欠落・矛盾・count/incarnation 不一致は generic release へ fallback せず拒否する。
- descriptor detach/TLBI、ProcMem と依存 pin の回収、Proc/runtime と MappingLease の終了、exact RES terminal の順に進め、その後だけ物理ページを返す。途中の物理 identity は唯一の detached owner が予約保持する。wrong incarnation/RES epoch や descriptor effect 後の owner loss は fail-stop とする。
- one-shot abort authority 消費後の failure は従来どおり quarantine / OutcomeUnknown であり、安全な retry や token 再作成を認めない。通常 release および selector-closed initial-generation pair の旧 guard は維持する。この接続の host/source 検査だけで fresh guest teardown 成功とはしない。

#### Strict LogSink capability V1

`abi::log::LogSinkCapabilityV1` は 32-byte の versioned envelope で、次を exact に持つ。

```text
version=1
flags=STRICT
sink_id
owner_pid
generation
token={res_id(type=0xC,generation,sink_id),rights=W|D,mac}
```

現行の stdout ring producer / consumer が使う canonical wire contract は **V2 のみ**とする。`StdoutRingHeaderV2` は 24-byte、4-byte aligned で、`magic="XORO"`、`version=2`、`capacity`、`prod: AtomicU32`、`cons: AtomicU32`、`dropped: AtomicU32` を持つ。producer は `prod`、consumer は `cons` だけを書き、双方が `dropped` を atomic に扱う。record は `len: u32 little-endian + payload`、最大 payload は 2048 bytes、record-header 1 個分の reserved gap により `prod == cons` を常に empty と解釈する。producer の record bytes は `prod` の Release publication より前、consumer の read は `prod` の Acquire より後、consumer cursor の更新は `cons` の Release とする。旧 20-byte header / wire V1 の dual-read、互換 shim、暗黙 fallback は持たない。
- registration は transactional である。ring validation、exact Proc/address-space pin、全 user range の MappingLease、page-table read/write custody、ResTable claim、capability の user safe-copy のいずれかが失敗した場合、slot と resource claim を rollback し、部分登録を残さない。physical page base は operation-local custody にだけ保持し、process-global cache に保存しない。
- strict sink は default sink に昇格しない。binding-required spawn trace は capability-bearing V2 control request のみを受理し、legacy numeric V1 control request を拒否する。
- process route は `{generation,sink_id}` を保持する。write ごとに current registry generation と owner/resource state を再検査し、retire / reuse 後の stale route を fail-closed に拒否する。
- owner exit は sink を retire して ResTable claim を release する。他 process に残る stale route word は eager scrub を要せず、generation mismatch が効果を遮断する。
- explicit unregister/revoke syscall は V1 に含めない。owner exit が lifecycle terminal であり、将来の明示 revoke 追加は ABI minor bump とする。
- Kernel が所有するのは ring protection、capability authenticity、owner/generation freshness、resource multiplexing だけである。command classification、stdout semantics、retry、receipt、KLog2 / XChan2 transport は libOS / DisplayOS / OrchestratorOS が所有する。

stdio ring V3（`STDIO_RING_*_V3`、`STDIO_RECORD_*_V3`、`StdioRingHeaderV3`、`StdioRecordHeaderV3`）は、観測 timeline Phase 1 段 0（`docs/plans/observation-timeline-phase1-stdio-v1-20261024.md` §3.3）で `abi::log` に定数と純粋関数（capacity・payload・wire 長・使用量・空き・可読の判定、header と record header の encode / decode、巻き付け copy）だけを追加した V2 の replacement wire である。段 1 の Kernel producer まで caller は 0 で、V2 の削除は段 2 で行う。header は 64-byte、8-byte aligned で、`magic="KSO3"`、`version=3`、`flags=0`、`capacity`（81 以上かつ 8 の倍数）、`prod`、`cons`（consumer が SeqCst で store）、`full_refusals`（Full で拒否した push の累積。loss ではない）、`writer_waiting`（0 か 1）、`counter_kind`（`abi::stop_record::CounterKind` の code。0 は時刻なし）、`counter_frequency_hz`（0 は時刻なし。`counter_kind` と同時に 0 か非 0）と予約 0 を持つ。record は 40-byte の header（`payload_len`、`record_version=3`、`stream` 1 stdout / 2 stderr、flags `TIME_PRESENT` / `WRITE_START`、`pid`、`tgid`、syscall の `fd`、予約 0、1 から始まる `sink_seq`、`TIME_PRESENT` が無ければ 0 の `t_accept`）と payload からなり、capacity を法として byte 単位で巻き付ける。payload は 1 以上、`min(2048, capacity − 80)` 以下で、reserved gap は record header 1 個分（40 byte）とする。既定 stdio sink は header 込み 262,144 byte（capacity 262,080）。viewer `xtask observe` は snapshot の magic だけで V3 と V2 を判別する。V2 と V3 の dual-write、互換 shim、暗黙 fallback は持たない。

#### 5.2 syscall arch parity スナップショット（2026-07-14）
- `570+` 帯は x86_64 / aarch64 の双方で dispatch 配線済み（`xtask` の parity テストで継続検査）。
- legacy storage syscall（`549/552/563/553/554`）は x86_64 / aarch64 とも ENOSYS で統一。
- lease/commit（`575..577/579/580`）は x86_64 実装、aarch64 は ENOSYS。`feature_bits` の `LEASE_V1/COMMIT_V1` で判定する。
- cache_maint（`582`）は aarch64 実装、x86_64 は ENOSYS。`feature_bits` の `CACHE_MAINT_V1` で判定する。
- AArch64 の LinuxCompat は `596` でサービスを束縛し、`595` の `GET_STATE`（op 3）で生存している束縛先を照会する。照会は従来の 40 バイトのレイアウトを使う。転送の設定 op 1・2、旧転送の `597..598`、旧実行像ブローカーの `600..602` は退役済み。x86_64 の対応入口は `ENOSYS` を返す。
- strict LogSink capability（`528..529`）は x86_64 / aarch64 の双方で実装し、`feature_bits: LOG_SINK_CAPABILITY_V1` を共通に公開する。
- PinnedMappingLeaseV1（`605`）は M0 ABI 予約のみで、x86_64 / aarch64 とも `ENOSYS`。`feature_bits: PINNED_MAPPING_LEASE_V1` は両 arch で off のままにする。
- SchedPreemptEventV1（`609..610`）は aarch64 で exact QUERY/ACK を実装し、`feature_bits: SCHED_PREEMPT_EVENT_V1` を advertise する。x86_64 は 609/610 を `ENOSYS`、bit 12 を off とし、legacy 525 は replacement plan に限定した diagnostic compatibility（`acceptance_eligible=false`）として残す。
- 旧 Linux terminal control（`611..616`）は退役済みの予約番号で、aarch64 と x86_64 は `ENOSYS` を返す。Linux の終了は既存の `exit` / `exit_group` を経由し、libOS は 672 で子の終了記録を受け取る。
- Initial-image delivery（`617..624`）はaarch64だけがfeature bit 13をadvertiseし、x86_64は全番号を明示`ENOSYS`とする。reserved/bootstrap pathは623のraw nonwrapping delivery epochと80-byte envelopeを照合し、validation failureは622のepoch・creator・reserved PID・retained abort RES incarnation-exact TargetAbsent receiptへ閉じる。606 post-effect copyout failureは624のretained tombstoneへだけ接続し、ACK/creator-exit以外ではreuse fenceを外さない。607は未割当てで、result内PID/abort token、host-only observationはreconcile authorityにならない。receiptは`acceptance_eligible=false`、`release_proof=false`を固定する。
- Protected endpoint surface（`625..631`）はminor `0x0011`で上表のexact名とwireを予約しても全番号を両archで`ENOSYS`、`EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1` bit 15を両arch offに保つ。このうちexecution-lifecycle controlはexact six calls `625..630`、local-projection correlationはproof-false `631`である。minor `0x0012`で両archの全protected-endpoint条件、syscall 608 V2、production origin `0 -> 1`を同時に閉じた場合だけ、protected-endpoint surfaceを有効化しbit 15を両archでadvertiseする。旧`EXO_ABI_FEATURE_EXECUTION_LIFECYCLE_V1` aliasは存在しない。
- フィルター下の `execveat`（281）で呼び手が像を組み立てられるのは、元の番号と引数に対する281の判定を通過し、現在の全フィルターが `execve`（221）をすべての引数・命令位置で許す場合に限る。652と固定形の入れ替えは、判定を受けたスレッドのアドレス空間、フィルターチェーン、リダイレクト内の発行位置を照合する。組み立て中のファイル操作には個別にフィルターをかける。ネットワーク権限の引き渡しはLinuxCompatの裏書きと対象実行ファイルの照合を要する。
- `GET_STATE` の転送モードとマスクは旧観測レイアウトのフィールドで、転送件数とフォールバック件数は 0。実行の準備完了は保護された lifecycle のハンドオフと束縛先 PID で確認する。

#### Proof-carrying DMA witness v2（ECK-B1）

`abi::iommu` は単一の current schema `kagiroi.dma_witness.v2` として `DmaTxV2` / `DmaWitnessContextV2` / `DmaWitnessV2` を固定する。対象 device kind は GPU / NVMe / NIC / DPU / FPGA であり、同じ verifier が次を fail-closed に検査する。

- IOMMU domain が expectation と一致すること。
- DMA transfer が `bounds_base..bounds_base+bounds_len` に入り、その bounds 自体も allowed bounds 内にあること。
- alias epoch が current epoch と一致し、古い alias window を使わないこと。
- lease id と expiry が非ゼロで、`lease_expires_at_ms > now_ms` であること。
- fence が前進し、`fence_after >= min_fence_after` であること。
- `reserved0 != 0`、domain id 0、device READ/WRITE 方向の両方欠落、unknown flags / required flag 欠落 / zero-length / overflow は blocker として `accepted=0` にすること。

この witness は ABI surface の固定点であり、GPU/GSP、StorageOS NVMe/virtio、NetworkOS NIC、および将来の DPU/FPGA service が同じ shape で evidence を出す。Kernel は exact IOMMU transaction と lease/capability mechanism だけを提供し、endpoint placement、device policy、retry/fallback は libOS/service 側に置く。DMA witness 単体は activation authority ではなく、V2 endpoint/domain/binding capability が完成するまで hardware enforcement acceptance に使用しない。

`DmaWitnessV2.evidence_digest` は `Digest256` であり、domain-separated SHA-256 で tx/context/blocker を bind する。`validate_dma_tx_witness` は version、digest、witness field mismatch を fail-closed に分離して拒否する。旧 `DmaTxV1` / `DmaWitnessContextV1` / `DmaWitnessV1`、`u64 evidence_digest`、FNV digest は非公開互換層も含め存在しない。

#### EventTx（doorbell token bucket）v0.1

- resID: `type=0xD (EVENT_TX)`、payload は `event_id`（`event_id = cap->res_id & 0x0FFF_FFFF`）。
- 不変条件: tokens==0 の間は **通知だけ**抑制し、signal 自体は成功扱いで pending を保持する。refill 後は **1回だけ** coalesce 通知する。
- v0 制約: `exo_event_create` は self-target のみ（`target_pid=0` または self）を許可する。
- cross-PID 利用（v0 推奨パターン）: **receiver が self-target EventTx を作成し、sender へ cap grant** する。sender が `exo_event_signal(cap)` すると、カーネルは `target_pid` へ wake-hint を与える（doorbell は *shared-mem IPC の通知* として使える）。
  - 影響範囲: `exo_grant` は x86_64 / aarch64 とも influence 検査により「to_pid が target_pid へ Signal 可能」な場合のみ EventTx cap を受け取れる（fail-closed）。DMA も同様に policy で拒否する。
  - 利用時検査: `exo_event_signal` / `exo_event_query(event_id!=0)` は x86_64 / aarch64 とも `cap_table` 保有を要求し、保有していない copied token は `-EPERM` で拒否する（visible revocation 整合）。
  - v1 拡張（候補）: `target_pid != self` の許可はポリシ/検査面が増えるため、具体的な運用上の詰まりが出るまで保留（設計は receiver-driven を既定にする）。

```c
typedef struct {
    u32 version;      // = 1
    u32 flags;        // 予約（0）
    u32 event_id;     // 0=global, !=0=per-event
    u32 owner_pid;
    u32 target_pid;
    u32 rate;         // tokens / tick
    u32 burst;        // max tokens
    u32 tokens;
    u32 pending;      // 0 or 1
    u32 active_events;// global: active count, per-event: 1
    u32 reserved0;
    u64 signals_total;
    u64 signals_suppressed;
    u64 signals_coalesced;
} eventtx_stats_v1;
```

#### ExecutionCreationV1 local mechanism records（B2.3A4.0）

`abi::execution_creation`はlocal mechanism用のcopyable V1 recordを固定する。syscall番号、
feature bit、production constructorを追加するものではなく、copyしたrecordはcreation、run、
scheduling、recovery authorityを一切持たない。

`ExecutionCreationBindingV1`は次のexact identityをbindする。

- `transaction_generation`: non-zero、nonwrapping creation transaction generation。
- `target_pid`: canonical full-generation dynamic PID。reserved service slotやgeneration zeroを拒否する。
- `initiator_pid` / `endpoint_pid`: canonical full-generation participant PID。targetとのaliasを拒否する。
- `target_root`: non-zeroかつ4096-byte alignedなaddress-space root。
- `target_address_revision`: non-zeroのProc-owned universal address revision。optional MappingLeaseを要求しない。
- `endpoint_binding_generation`: non-zero。
- `registration_nonce: Correlation128` / `registration_digest: Digest256`: いずれもnon-zero。
- `flags` / `reserved0`: V1ではzero固定。

公開phaseは次の通りである。

```text
Invalid=0
CreatingClosed=1
PreparedClosed=2
CommittingClosed=3
CommittedDormant=4
Invalidated=5
QuarantinedClosed=6
```

`ExecutionCreationInvalidationV1`はpre-final revokeのexact bindingとreasonを保持し、phaseを
`Invalidated`へ固定する。`ExecutionCreationQuarantineV1`はidentity drift、reordered transition、
owner custody loss、partial transition、unknown outcomeを`QuarantinedClosed`へ固定する。
`ExecutionCreationCommittedDormantV1`はfinal mechanism observationであり、phaseを
`CommittedDormant`、`runnable_admitted=0`へ固定する。三recordとも
`acceptance_eligible=0`、`release_proof=0`が必須である。

このphase setはproduction `ProcEntry.creation_phase`の
`ENV_CREATION_PHASE_{CREATING,COMMITTED,ABORTING,COMMITTING,POISONED}`と同一contractではない。
production側はfull PIDとopaque phaseを一語にbindするlock-free admission mirrorで、reader counterを
phase観測より先に取得し、single exact PID/phase observationとclose/drain/clearを提供する。phase wordは
lifecycle revisionではない。successful COMMITTED publicationはProc-first/mirror-last、invalidationは
mirror-first/Proc-secondである。A4.0では両contract間のbridgeを定義しない。
A4.1でinitial imageをclosed registrationから開始し、A4.2でclone/thread creationをexact lifecycle
receiptへ接続するまで、これらのrecordをproduct run-admission proofへ昇格しない。

Local verification:

```text
abi=5/5 passed
fsm=9/9 passed
production_admission=10/10 passed; separate counter-first contract
close_race=2/2 passed
negative_corpus=2/2 passed
boundary_policy=118/118 passed
product_progress=3/6
guest_codex_process_launch=true
product_messaging=false
fresh_backend_response=false
acceptance_eligible=false
release_proof=false
```

#### 5.1 プロセス/スレッド最小制御（Operational v0）

**目的**: カーネルに高級抽象（fork/exec/kill/シグナル）を入れず、**最小の制御点だけ**を提供する。  
**位置づけ**: v0.1 の **運用現実** を文書化。完全互換の“process API”ではない。

**境界原則**
- 目標は、カーネルを **保護/多重化** に絞ること。プロセス/スレッド/シグナル/IPC の政策は libOS が実装する。
- `spawn/exit/kill` の政策はカーネルに置かない。タスクの作成と終了、シグナルの配送の仕組みはカーネルにある（[全体設計の A1.6.2](../architecture/as-is/architecture.md#a162-いまカーネルにあるもの)）。

**最小制御セット**
- `exo_create_env_v3` / `exo_create_bootstrap_initial_image` → endpoint generation、opaque registration digestまたはexact reserved target、exact target identity、abort authorityを束縛するinitial-image transaction。旧raw番号は未割当てで、互換fallbackはない。
- `exo_set_entry` → 子 PID の entry/stack を登録。
- `exo_yield_to` / `exo_sched_handoff` → 子へ制御移譲。`exo_sched_handoff` は bounded handoff mechanism で、`exo_run_for` 名は互換 alias。
- `exo_set_resume` → 親復帰先を登録（現行は DisplayOS のみ有効）。
- `exo_wait` → **軽量 boundary**（resched クリアのための低コスト呼び出し）。
- `exo_memcpy` / `exo_alloc_and_map` → 初期イメージのローダ用補助 API。BootInfo は create request 内で seal する。

**シグナル/IPC の推奨モデル（libOS 実装）**
- シグナル: shared‑mem ring に「signal record」を enqueue + EventTx で通知（poll/ack は libOS）。
- IPC: shared‑mem ring + EventTx を既定とし、**EventTx → WAITSET_IPC_STOR** で Wake hint を統合する。
- いずれも **Namespace/Capability で隔離**し、カーネルはリングの保護のみ担う。

**最小 E2E シナリオ（例）**
1. libOS が endpoint-bound V3 registration または reserved bootstrap delivery を IOOS の原子的 API から提出し、closed initial-image owner を取得する。
2. `exo_alloc_and_map` + `exo_memcpy` で ELF/PE を配置。
3. `exo_sched_handoff` で子を短時間実行 → continuation は scheduler-managed resume で戻る。
4. 終了/通知は libOS が ring/doorbell で把握。

**実装済み最小 IPC デモ**
- DisplayOS shell: `proc demo`
- shared page（Rights=`R|W|D` かつ `M` なし）を子に grant → `exo_page_map` で共有。
- child は shared page に応答を書き込み、EventTx doorbell を `exo_event_signal` で通知。

**initial-image transaction ベースの fork/exec（現行ローカル手順）**
1. libOS が検証済み payload、resolved image digest、exact namespace plan、cleanup factory を IOOS に一括移送し、V3 transaction で子 PID/root/abort authority を取得する。
2. 親が `exo_alloc_and_map`/`exo_page_map` で子の stack/segment を張る（必要なら `exo_pt_commit`）。
3. 親が `exo_memcpy` で KEX セグメントを子空間へ配置。
4. 親が capability を grant（必要なリング/doorbell/共有ページのみ）。
5. 親が `exo_set_entry(root, entry, stack_top)` を設定。
6. 親が `exo_sched_handoff(pid, budget)` / `exo_yield_to(pid)` で実行開始。
7. 終了/通知は **shared‑mem + EventTx**（proc-control か ring）で取得し、親は `wait/cooperate` または typed progress API で境界を踏む。

**現状の TODO（fork/exec 手順）**
- COW/共有の最小方針（親の write 時挙動、page‑fault 処理）
- child 側 BootInfo/namespace の最小初期化規約
- capability grant の最小セットと順序（EventTx / ring / DMA / log）
- `exo_set_resume` の適用範囲（DisplayOS 限定のため一般 libOS に流用しない）

**v0 の proc-control（任意）**
- parent が固定 UVA `PROC_CONTROL_UVA` に control page を用意し、cap を child に grant/`exo_page_map` する。
- child は `sys_exit` 直前に `exit_status/flags/seq` を書き込み、control page 内の EventTx を signal する。
- parent は `flags & EXITED` を監視して wait し、doorbell でポーリング回数を削減できる。
- v0 制約: 単一 control page 前提（同時多重は v1 以降で整理）。

**proc event record（v0: signal/exit 最小フォーマット）**
```
typedef struct {
  u16 version;    // =1
  u16 kind;       // 1=Exit, 2=Signal, 3=Abort
  u32 pid;        // 対象 PID
  u32 seq;        // 単調増加
  i32 code;       // exit status / signal number
  u32 flags;      // ACK_REQUIRED / FROM_KERNEL など
  u64 aux;        // sender pid など
} proc_event_record_v1;
```

**Signal / IPC 拡張案（Phase 17 整合, v1 運用）**
- 目的: `proc_event_record_v1`（signal/exit）と `proc_ipc::ProcIpcSharedV1`（shared page + doorbell）を WaitSet V1 と整合させ、fork/exec 相当フローの通知面を固定する。
- 送信規約:
  - signal は `kind=Signal` / `code=signal` / `aux=sender_pid` を必須とする。
  - IPC は shared page の `doorbell_*` を publish し、応答後に EventTx signal を行う。
  - `ProcIpcSharedV1.request` は non-zero の request token を保持し、その下位 32bit と `reserved0` の trace_tag は一致していなければならない。
  - publish する doorbell capability は `doorbell_res_id/doorbell_rights/doorbell_mac` の全フィールドが non-zero でなければならず、部分的に 0 の capability は fail-closed で reject する。
- 受信規約:
  - 親は `proc_event::try_recv` + `WAITSET_IPC_STOR|TIMER0` で再評価し、doorbell は wake hint として扱う（ring/state を正とする）。
  - `signal miss` は異常扱いで、検証では fail とする。serial log の文字列は診断にだけ使い、合否には使わない。
- 完了判定:
  - `[PROC][SIGNAL] emit pid=... sender=...` と `[PROC][SIGNAL] ok pid=... sender=...` が同一 run 内で観測できること。
  - `[PROC][IPC] doorbell signals=` と `[PROC][IPC] demo ok` が観測できること。

#### Foreign call receipt V2

- V1 `ForeignCallReceiptV1` は互換用に残すが、`u64` digest は strict proof に使わない。
- V2 `ForeignCallReceiptV2` は `kagiroi.foreign_call_receipt.v2` とし、`TraceId128`、`Digest256`、typed borrow/capture mode を含める。
- digest は `kagiroi.foreign_call_receipt.v2` domain-separated SHA-256 で、call id、ABI kind、trace id、guest pointer addr/len/align/flags、borrow/capture mode、policy flags、status code から verifier 側で再計算する。
- `validate_foreign_call_receipt_v2` は schema version、trace presence、guest pointer bounds/alignment、borrow/capture policy、receipt field一致、Digest256 mismatch を fail-closed で拒否する。
- Linux compat は V1 helper を残しつつ `issue_linux_syscall_receipt_v2` を公開する。

#### Lease（deadline upcall + typestate）v0.1

- **目的**: visible revocation を「lease_id でアドレス可能」な形にし、libOS 側が `Lease<T, Active/Revoking/Revoked>` で返却手続きを強制できるようにする。
- v0 upcall: `exo_revoke(..., lease_id!=0, ...)` で **Revoking** に遷移し、consumer は `exo_lease_poll()` で通知を取得 → cleanup → `exo_lease_ack()` で **Revoked** を確定する。
- deadline: v0 は **tick 基準**（実時間ではない）。deadline 超過時はカーネルが teardown(可能なら)→cap_table 除去→Revoked を行う。teardown に失敗した場合は Revoking を維持し再試行する。
- v0 制約: `exo_grant` で `out_lease_id!=NULL` を指定した委譲のみ lease を発行（opt-in）。

```c
typedef struct {
    u16 version;      // = 1
    u8  state;        // 1=Revoking
    u8  flags;        // 予約（0）
    u32 lease_id;     // (gen<<16)|idx
    u32 res_id;       // 対象 res_id
    u32 provider_pid; // revoke を開始した PID
    u64 deadline_tick;// tick 基準のデッドライン
} lease_notice_v1;

typedef struct {
    u16 version;      // = 1
    u8  state;        // 0=Active,1=Revoking,2=Revoked
    u8  flags;        // 予約（0）
    u32 lease_id;
    u32 res_id;
    u32 provider_pid;
    u32 consumer_pid;
    u64 deadline_tick;
    u64 revoked_tick;
} lease_info_v1;

// HUD 向けの軽量サマリ（個別 lease_id の列挙はしない）
typedef struct {
    u16 version;      // = 1
    u16 reserved0;    // 予約（0）
    u32 active;       // Active 件数
    u32 revoking;     // Revoking 件数
    u32 revoked;      // Revoked 件数
    u32 reserved1;    // 予約（0）
    u64 now_tick;     // 観測 tick
} lease_stats_v1;
```

#### pt_commit(MapTx) v0.1

- **目的**: ユーザ空間が構築した “PTE 更新トランザクション” をカーネルが **定型検査**して適用し、libOS の自前 page-table 管理を安全に許容する。
- v0 仕様（最小形）:
  - **1 op = 1 ページ（4KiB）**。range 更新は v1+。
  - `ops[].vaddr` は **昇順・非重複**（strict）。
  - vaddr は canonical-low（kernel 空間は拒否）かつ 4KiB 整列。
  - `MAP` は capability（`res_id/rights/mac`）を埋め込み、**MAC 検証 + owner + rights 上界**を満たす場合のみ適用。
  - sealed 領域（`is_sealed_for_current`）と交差する更新は拒否。
  - `UNMAP` は leaf 不在なら no-op（idempotent）。huge frame で降下できない場合は拒否。

```c
typedef struct {
    u32 version;   // = 1
    u32 flags;     // 予約（0）
    u32 op_count;  // ops 件数
    u32 reserved0;
} maptx_header_v1;

typedef struct {
    u16 kind;      // 1=MAP, 2=UNMAP
    u16 flags;     // 予約（0）
    u32 perm;      // Perm bits (R|W|X|UC)
    u64 vaddr;     // 4KiB aligned canonical-low
    u32 cap_res_id;
    u32 cap_rights;
    u64 cap_mac;
} maptx_op_v1;

typedef struct {
    u32 version;       // = 1
    u32 flags;         // 予約（0）
    u32 failed_index;  // 0xFFFF_FFFF = success
    u32 reason;        // maptx_reason_v1
} maptx_result_v1;

enum maptx_reason_v1 {
    MAPTX_OK = 0,
    MAPTX_INVALID = 1,
    MAPTX_MISALIGNED = 2,
    MAPTX_OUT_OF_RANGE = 3,
    MAPTX_NOT_SORTED = 4,
    MAPTX_OVERLAP = 5,
    MAPTX_SEALED = 6,
    MAPTX_INVALID_CAP = 7,
    MAPTX_FRAME_NOT_OWNED = 8,
    MAPTX_PERM_ESCALATION = 9,
    MAPTX_BUSY = 10,
    MAPTX_HUGE_PAGE = 11,
    MAPTX_UNSUPPORTED = 12,
};
```

#### commit(tx, cert) v0.2

- **目的**: `commit(tx, cert)` を kernel の単一裁可点として導入し、tx の適用を **憲章（constitution）にバインド**した監査可能な形にする。
- V1 互換仕様:
  - `cert.header.constitution_hash[32]` は `SPEC_HASH`（gen/spec_hash.hex）と **完全一致**が必要。
  - `cert.header.tx_hash[32]` は `SHA-256(tx_bytes)` と一致が必要（改ざん検出）。
  - `kind==MapTx && witness_len==0` は V1 互換として許可する。
- V2 仕様:
  - `cert.header.tx_hash[32]` は domain-separated `SHA-256("kagiroi.commit.tx.v2" || 0 || len || tx_bytes)` と一致が必要。
  - `cert.header.witness_hash[32]` は domain-separated `SHA-256("kagiroi.commit.witness.v2" || 0 || len || witness_bytes)` と一致が必要。
  - 未知 `flags` は fail-closed で拒否する。
- current apply は `kind==MapTx` のみサポート（IOMMU/Event/CapGraph/StorageCommit は後続）。

```c
typedef struct {
    u32 version;                 // = 1
    u32 kind;                    // 1=MapTx, 2=IommuTx, 3=EventTx, 4=CapGraphTx
    u8  constitution_hash[32];   // = SPEC_HASH (SHA-256)
    u8  tx_hash[32];             // = SHA-256(tx_bytes)
} commit_cert_header_v1;

typedef struct {
    commit_cert_header_v1 header;
    u32 witness_len;             // = 0 (v0)
    u32 reserved0;               // = 0
    // witness_bytes[witness_len] follows (v1+)
} commit_cert_v1;

typedef struct {
    u32 version;                 // = 2
    u32 kind;
    u32 flags;                   // 予約（0以外は拒否）
    u32 witness_kind;
    u8  constitution_hash[32];   // = SPEC_HASH (SHA-256)
    u8  tx_hash[32];             // domain-separated SHA-256(tx_bytes)
    u8  witness_hash[32];        // domain-separated SHA-256(witness_bytes)
} commit_cert_header_v2;

typedef struct {
    commit_cert_header_v2 header;
    u32 witness_len;
    u32 reserved0;
    // witness_bytes[witness_len] follows
} commit_cert_v2;

typedef struct {
    u32 version;                 // = 1
    u32 flags;                   // 予約（0）
    u32 reason;                  // commit_reason_v1
    u32 kind;                    // commit_kind_v1
    u32 tx_failed_index;         // 0xFFFF_FFFF = success (MapTx passthrough)
    u32 tx_reason;               // MapTx reason (MapTx passthrough)
} commit_result_v1;

enum commit_reason_v1 {
    COMMIT_OK = 0,
    COMMIT_INVALID = 1,
    COMMIT_WRONG_VERSION = 2,
    COMMIT_SPEC_MISMATCH = 3,
    COMMIT_TX_HASH_MISMATCH = 4,
    COMMIT_WITNESS_TOO_LARGE = 5,
    COMMIT_WITNESS_UNSUPPORTED = 6,
    COMMIT_UNSUPPORTED_KIND = 7,
    COMMIT_TX_REJECTED = 8,
    COMMIT_WITNESS_KIND_MISMATCH = 9,
    COMMIT_WITNESS_MALFORMED = 10,
    COMMIT_WITNESS_HASH_MISMATCH = 11,
};
```

### 5.1 Initial-image 環境生成と Namespace テーブル

現行の環境生成は dynamic V3 registration と reserved/bootstrap delivery に限定する。IOOS は検証済み入力、exact `NamespaceProvisioningPlan`、tracked cleanup factory を同じ呼出しで消費し、raw request を外部へ公開しない。Kernel は namespace 構成を機構入力として検証・固定するだけで、ACL/policy は libOS に残す。

* `cfg_len` は `sizeof(namespace_config_v1)` (=16 byte) を要求する。
* `version != 1`、`reserved0 != 0`、入力と plan の不整合は target publication 前に拒否される。
* `NamespaceConfig` は永続 namespace membershipだけを表し、reserved target選択、service identity、creation policyを運ばない。`pid_ns`も予約PID要求ではない。
* reserved targetはlibOS-only `NamespaceProvisioningPlan::bootstrap_reserved_target_pid`で選び、syscall 623のdistinct `BootstrapInitialImageAdmissionV1`へ投影する。Kernelはexact endpoint holder authorityとreserved inventory境界だけを検証する。

```c
typedef struct {
    uint16_t version;   // = 1 (namespace::VERSION_V1)
    uint16_t reserved0; // = 0; policy/extension channelではない
    uint32_t fs_ns;     // ファイルシステム namespace ID
    uint32_t net_ns;    // ネットワーク namespace ID
    uint32_t pid_ns;    // PID namespace ID
} namespace_config_v1;
```

Namespace ID は `u32` の素片識別子で、`0` がルートを表す。未バインド（fail-closed 既定）は `0xFFFF_FFFF`（unbound）を用いる。カーネルは PID ごとに `{fs, net, pid}` のセットだけを **Namespace テーブル** に記録する。

#### 5.1.1 Namespace cross-operation protection ACL（KXPS allowlist）

Namespace membership の選択と provisioning policy は libOS が所有する。Kernel は initial-image transaction で渡された exact `{fs, net, pid}` を検証・記録するだけで、service identity や「任意 namespace への binding を許可するか」という creation policy を持たない。

KXPS `[[namespace_acl]]` は root namespace から別 namespace への explicit cross operation を保護するためだけに使う。操作種別は `cross` の一つであり、デフォルトは deny とする。

```toml
[[namespace_acl]]
principal = "displayos"
namespace = "fs"     # fs|net|pid
op = "cross"
```

補足:
- `op=cross` は FS root (`namespace_id=0`) から別 FS namespace への操作（例: `storage_namespace_grant`/`storage_ipc_submit` の cross-namespace）を許可する。
- この ACL を initial-image の admission、reserved target 選択、service identity 判定に再利用してはならない。それらは libOS の typed provisioning contract で閉じる。

#### 5.1.2 Namespace provisioning transaction と authority

- `NamespaceProvisioningPlan` は libOS が決めた namespace config・初期 Capability・ACL を一つの immutable plan として保持する。OrchestratorOS は image facts を `InitialImageRegistrationInputV1` として準備するだけで、raw kernel request を組み立てない。
- IOOS の builder（`create_initial_image_with_plan_tracked`）は plan digest を `EnvCreateRequestV3` の `registration_digest` に含める。request submission、tracked owner 生成、Capability grant、namespace/ACL publication は一つの typed transaction として進め、scheduler publication の成功後にだけ initial-image owner custody を handoff する。
- plan と request を分離して保持しない。別 plan への差し替え、callback による後付け登録、PID 数値だけによる authority 再構成は invariant violation とする。旧 raw create-env V1 の ABI・arch dispatch・libOS wrapper は削除済みであり、互換 callback や detachable commitment を acceptance path に戻さない。
- Kernel が検証するのは request、generation を含む exact PID identity、root authority、digest、resource transition である。Capability grant は plan に含まれる authority だけを対象とし、Kernel が policy で allowlist を拡張しない。
- target address space への書込みは IOOS の `ExactProcMappingTargetV1` を介し、PID と root authority を effect 直前に再検証する。
- `SYS_EXO_NAMESPACE_QUERY` / `SYS_CAP_QUERY` は観測 mechanism であり、query 結果だけでアクセスを許可しない。resource Capability と publication receipt の双方を検証する。
- plan digest・PID generation・root authority・request identity の不一致は fail-closed とする。Kernel commit 後に scheduler publication が失敗した場合は tracked cleanup custody が exact abort / target-absent receipt まで所有し、outcome 不明の target を空き slot と同一視しない。exact quarantine 以外の retirement state は invariant loss として停止する。

### 5.2 StorageOS IPC と DMA 領域

StorageOS IPC は kernel-managed queue ではなく **shared-mem queue** を既定とする。queue pages は boot 時に BootInfo `cap_array` へ **3 連続 PFN** として渡され、DisplayOS/StorageOS は `exo_page_map_rootless` で rootless window（`0x1800_0000_0000` 起点）へ `Perm::R|W|UC` でマップする。カーネルは **マップ検査と保護**のみを担当し、queue の高級意味（enqueue/consume/complete/ack）は libOS 側に置く。

libOS API `storage_ipc_submit(req,len)` はこの ring にリクエストを enqueue し、`seq_no` を返す（旧 `SYS_STORAGE_IPC_SUBMIT` など legacy storage syscall は x86_64/aarch64 とも `-ENOSYS`）。

```c
enum storage_opcode {
    STORAGE_OP_READ  = 0,
    STORAGE_OP_WRITE = 1,
    STORAGE_OP_FLUSH = 2,
    STORAGE_OP_ID    = 3,
};

struct storage_iov {
    u64 phys_addr;   // DMA 対象（PFN<<12 + offset）
    u32 len;         // bytes
    u32 flags;       // 予約（0）
};

struct storage_ipc_request {
    u32 opcode;          // storage_opcode
    u32 namespace_id;    // FS namespace (0=root)
    u64 lba;             // 512-byte 単位の論理ブロック
    u32 block_count;     // 512-byte blocks
    u16 iov_count;       // storage_iov 件数
    u16 reserved;
    u64 user_token;      // 呼出側が完了通知で参照する ID
    struct storage_iov iov[iov_count];
};
```

- `storage_ipc_submit(req,len)` の `len` は IOV 含む全体サイズ。現行 ABI では `iov_count <= STORAGE_QUEUE_MAX_IOV` (=4) を要求する。
- 戻り値の `seq_no` は completion（`StorageCompletion.seq_no`）でも同じ値が返り、呼出側が照合する。
- completion は **同じ shared-mem ring entry** で返す（`READY → PROCESSING → COMPLETED`）。StorageOS は `COMPLETED` を書いて停止し、呼出側（producer）が poll 時に `EMPTY` へ戻して ACK する（`ack_head = header.reserved0` を進める）。
- doorbell（EventTx）通知は後続（Flow governor / Orchestrator 統合）で接続する。v0 は poll + typed progress/service kick 駆動で進行し、必要な blocking wait 内だけ bounded handoff を使う。
- `storage_namespace_grant(ns, mask)` は FS namespace `ns` に対し、StorageOS が認識するデバイス ID (bitmask) へのアクセス権を付与する。libOS は自身の namespace で成功して初めて `storage_ipc_submit` を利用可能。

共有メモリリングを利用するための手順は以下の通り。

1. BootInfo `cap_array` から提供された DMA Capability（2 連続）を `exo_page_map_rootless` で `0x1800_0000_0000` 以降の 2 ページにマップする。
2. `storage_namespace_grant` でアクセス権を確立後、`storage_ipc_submit` に `StorageIpcRequestHeader`＋IOV を書き込む。
3. 呼出側は `storage_completion_poll`（libOS）で completion を回収し、必要に応じて service kick または storage progress helper で StorageOS を進行させる。低水準 handoff は blocking wait 内部へ閉じる。

#### 5.2.1 Queue マッピング要件（2025-10-08 更新）

- IPC queue の PFN は必ず 4 KiB leaf でマップし、PTE フラグに `PRESENT | WRITABLE | USER` を含むこと（実装依存の追加ビットは許容）。
- 参照実装（2025-12-13 時点）は、CR3 間の可視性を単純化するため queue を `UC`（uncacheable）でマップする（DisplayOS/StorageOS ともに同一属性）。将来 `WB` に戻す場合は、両者での fence/flush 戦略を明記すること。
- aarch64 では UC + atomics で `exclusive/atomic access fault` が観測されるため、暫定的に queue を `WB` でマップする。現状は CPU coherent を前提に fence で順序を担保し、UC 復帰時は cache maintenance を明文化する。
- カーネルは queue マッピングの **伝播**（全 CR3 への自動反映）を行わない。各 libOS が自 CR3 に `exo_page_map_rootless` で明示的にマップする。
- `serial.log` の queue alias/PTE文字列は diagnostic-only (`acceptance_eligible=false`) とする。closureは `storage.device_queue_incarnation.v1` のsame-run structured receiptで、mapping identity、旧/new incarnation custody、exact stop/readback、cache publication、activation completenessまたはtyped invalidationを検証する。
- IOMMU 有効時に安全に DMA するため、`StorageQueueEntry` には `StorageQueueCap`（DMA Cap）が格納される。`StorageIov.flags` の `STORAGE_IOV_FLAG_HAS_CAP` が立っている場合、StorageOS は 해당 cap を `storage_dma_attach(..., STORAGE_DMA_REGION_DATA)` で登録してから I/O を実行する。

`SYS_EXO_SET_ENTRY`は exact Root capability から PID を導出し、closed initial-image target のエントリ／スタック設定を適用する。Namespace は V3/reserved bootstrap transaction で固定され、prepared/commit lifecycle より後から差し替えられない。

AArch64 の syscall 509 は未 prepared image の creator/full PID/root と MappingLease、所有 4 KiB backing の allocator/RES identity、唯一の dependency row を保持する。entry は非ゼロ・4-byte aligned かつ EL0 executable、stack は 16-byte aligned で直下 16 bytes が EL0 writable でなければならない。stack top 自体は未使用の末端を指してよい。W/X の選択は mapping owner の契約に従う。

初期 image の命令コピーは、`CTR_EL0.IDC=0` なら書込み用 Kernel alias を実際の `DminLine` 幅で PoU まで clean する。各範囲を検査した後で `DSB ISH` によりストアの完了を待つ。Inner Shareable domain で `IDC=1, DIC=1` が命令の別名を含めて整合性を保証する場合は、そのまま `ISB` へ進む。それ以外では `IC IALLUIS` と `DSB ISH` を実行してから `ISB` へ進む。range は整数 overflow で切り詰めず、最後の cache line を処理して終了する。呼出し側の実行排他と、実行側 PE の context synchronization は別途必要であり、この cache helper 単体を任意の同時 hot patch や fresh guest execution の証明にはしない。

Proc の entry/stack 更新前に保存コンテキストの generation と revision writer を予約する。競合・古い owner・revision exhaustion は副作用前に拒否し、成功時は owner/phase を保持して旧 register/FP snapshot を無効化する。最初の更新以降の不整合は fail-stop とし、通常の再試行可能エラーへ置換しない。Kernel はこの呼出しで Linux stack/auxv を解釈しない。命令 cache の実機上の可視性と fresh guest entry は別の検証条件である。

`SYS_EXO_NAMESPACE_QUERY` は第1引数で PID を受け取る（0=現在の PID）。第2引数の `namespace_config` バッファへ `{fs, net, pid}` namespace を書き込み、`len` が不足している場合は `-EINVAL`。指定 PID が存在しない場合は `-ESRCH`。

`SYS_CAP_QUERY` は第1引数で PID を受け取り、第2引数の `capability_info_v1` 配列へ Capability 情報をコピーする。戻り値は PID が保持する Capability の総件数（`len` より大きければ残件あり）。`len == 0` または `out == NULL` は `-EINVAL`、指定 PID が存在しない場合は `-ESRCH`。

```
typedef enum {
    CAP_DOMAIN_GENERIC = 0,
    CAP_DOMAIN_FS      = 1,
    CAP_DOMAIN_NET     = 2,
    CAP_DOMAIN_PID     = 3,
} capability_domain_v1;

typedef struct __attribute__((packed)) {
    uint32_t res_id;
    uint32_t rights;
    uint32_t namespace_id;
    uint16_t domain;    // capability_domain_v1
    uint16_t reserved;  // = 0
} capability_info_v1;
```

`SYS_EXO_GRANT` は第3引数 (`RDX`) に CapabilityDomain を受け取り、受領側 Namespace テーブルから適切な namespace ID を紐付ける。例えば `domain = CAP_DOMAIN_FS` の場合は受領 PID の `fs_ns` を Capability にタグ付けした上で cap_table に格納する。`CAP_DOMAIN_GENERIC` を指定すると受領 PID のデフォルト namespace （現状は fs namespace）を用いて登録される。

`SYS_EXO_TELEMETRY` は scheduler/プリエンプト統計と最後に観測した `EVENT_TYPE_PGF`
の概要を返す。page-fault テレメトリは demand paging 実装時にユーザランドで
CR2 / error_code / PID を突合するためのヒントとして利用する。

```c
typedef struct {
    uint32_t version;          // 現状 2
    uint32_t reserved0;        // =0（8byte アラインメント維持）
    uint64_t quantum_preempts; // 量子切れによるプリエンプト回数（累積）
    uint64_t scheduler_ticks;  // スケジューラの tick 総数
    uint64_t user_page_faults; // ユーザ空間のページフォルト件数
    uint64_t last_user_page_fault_addr; // 直近のユーザ #PF (CR2)
    uint32_t last_user_page_fault_code; // 直近のユーザ #PF error_code (PageFaultErrorCode bits)
    uint32_t last_user_page_fault_pid;  // 直近のユーザ #PF を起こした PID (0=不明)
} telemetry_v1;
```

`SYS_EXO_SCHED_CONFIG_SET` / `SYS_EXO_SCHED_CONFIG_GET` は PID ごとのスケジューリング設定を読み書きする。設定はユーザランドのポリシー情報であり、カーネルは整合性チェックのみを行う。

```c
typedef struct {
    uint32_t version;              // = 1
    uint16_t policy;               // ProcSchedPolicyV1 (1=RR,2=Weighted,>=0x8000=User)
    uint16_t flags;                // SCHED_FLAG_*（bit0:ENFORCE_AFFINITY, bit1:ALLOW_PREEMPT_HINT）
    uint32_t base_timeslice_ticks; // 量子長（LAPIC tick 単位）
    int16_t  nice;                 // ユーザランド優先度（Weighted などで使用）
    int16_t  priority;             // 将来のRT/Deadline 用（現状は 0）
    uint32_t reserved0;            // =0
    uint32_t reserved1;            // =0
} proc_sched_config_v1;
```

`SYS_EXO_SCHED_AFFINITY_SET` / `SYS_EXO_SCHED_AFFINITY_GET` は PID の CPU affinity マスクを制御する。マスクは Online CPU ビットマップと AND を取られ、空集合になる場合は `-EINVAL`。

```c
typedef struct {
    uint32_t version;  // =1
    uint64_t mask;     // bit0=core0 ... bit31=core31 (MAX_CORE=32)
    uint64_t reserved; // 将来拡張用 (=0)
} proc_sched_affinity_v1;
```

`SYS_EXO_IRQ_AFFINITY_SET` / `SYS_EXO_IRQ_AFFINITY_GET` は IRQ line の CPU affinity マスクを制御する。mask は Online CPU ビットマップと AND を取られ、空集合になる場合は `-EINVAL`。未設定時は mask=0 を返す。

```c
typedef struct {
    uint32_t version;  // =1
    uint64_t mask;     // bit0=core0 ... bit31=core31 (MAX_CORE=32)
    uint64_t reserved; // 将来拡張用 (=0)
} irq_affinity_v1;
```

### Scheduling Reservation (V1)

```c
typedef struct {
    uint32_t version;     // =1
    uint32_t flags;       // SCHED_RES_FLAG_*
    uint64_t period_ns;
    uint64_t budget_ns;
    uint64_t deadline_ns;
    uint64_t core_mask;   // bitmask
} sched_reservation_v1;

typedef struct {
    uint32_t version;     // =1
    uint32_t flags;       // 予約
    uint64_t period_ns;
    uint64_t budget_ns;
    uint64_t deadline_ns;
    uint64_t core_mask;
    uint64_t run_ns;
    uint64_t throttle_count;
    uint64_t period_count;
    uint64_t deadline_miss_count;
} sched_reservation_stats_v1;
```

### WaitSet (V1)
- `exo_waitset_wait(mask, timeout_ns, out_events, out_len)` は **実ブロック**で待機する。
  - `mask` は WaitSet ビット集合（IRQ/IPC/TIMER/LEASE/RECLAIM/FUTEX/EVENTFD/CANCEL）。
  - `out_events=NULL` の場合は待機のみ。
- `exo_waitset_ctl(op, handle)` は将来拡張用（v1 は no-op）。
  - 詳細は `docs/specs/waitset_v1.md` を参照。
- WaitSet 定数の正規定義は `abi/src/waitset.rs`（`WaitSetFlags` / `WAITSET_*`）。
  - `WAITSET_IRQ_KBD`, `WAITSET_IPC_STOR`, `WAITSET_TIMER0`, `WAITSET_IRQ_MOUSE`
  - `WAITSET_LEASE`, `WAITSET_IRQ_OTHER`, `WAITSET_RECLAIM`
  - `WAITSET_FUTEX`, `WAITSET_EVENTFD`, `WAITSET_CANCEL`

### Runtime Status / Trace（実装同期）
- v0.1 ABI には `StatusV1` の共通 wire 構造体はまだ含まない。
- runtime の実装は `kagiroi_rt::sys::Status { errno: i32, flags: u32, trace_id: u64 }` を使用する。
- `Status::is_ok()` は `errno==0` かつ `STATUS_FLAG_ERROR==0` のときのみ成功とみなし、`errno==0` でも error flag が立っていれば fail-closed で error 扱いにする。
- `kagiroi_rt` の major helper は `trace_id=0` を既定化せず、SpawnRing の default push でも non-zero trace を払い出す。
- telemetry ring v2 には `libos_common::telemetry_ring::OpsStatusV1` を載せる（HUD/観測用途）。

いずれの API も `pid == 0` を指定すると「呼び出し元 PID」に対して作用する。存在しない PID を指定した場合は `-ESRCH` を返す。

`SYS_EXO_REGISTER_DMA_V2` はminor `0x0022`の40byte `DmaRegistrationRequestV2`
（version/size/zero flags、binding capability、page-cap array pointer/count、zero
reserved）だけを受理する。第3引数もzero必須で、旧positional page-array形への
dual readやfallbackはない。旧number534は退役し、641へ暗黙転送しない。feature bit31はrequestのdecoder/custody契約を示し、
hardware activationやDMA成功を意味しない。bindingと全RAMのMAC/holder/owner/type/
rightsを同一CAP guardで確認し、bindingの意味・domainはretained Runtime objectから
取得する。callerのPIDやscalar domainからauthorityを作らない。RAMのcontiguityと
exact output MappingLease、hidden publicationを保持する。binding pinはMAP成功後も
active/quarantine/teardownの唯一のmapping ownerに残り、normal DMA依存中のDETACHは
拒否する。private committed receiptに含まれるexact Binding/epochと現在のholder/address寿命が
一致したときだけHardwareEnforcedで進む。それ以外は`Disabled`のままである。
unknown effectはpin/page/mappingをquarantineへ保持し再送しない。
登録のeffect classはerrno境界でも保持する。`RejectedNoRequestedEffect`だけが
`-EPERM/-EINVAL/-EBUSY/-ENOSYS`へ変換され、`OutcomeUnknown`は内部の診断理由に
かかわらず`-EIO`を返す。libOSは外部呼び出し前にleaseをAttemptedへ置き、既知の
拒否だけでUnregisteredへ戻す。結果不明・予期しないstatus・unwindではroleを
quarantineして返却・再利用・暗黙revokeしない。hardware activationやlive proofは
この状態分類から作られない。

minor `0x0023`の`BindingDelegationRequestV2`とnumber642はtarget-specific binding
delegationのwireである。AArch64の専用Kernel入口は`request_ptr, 0, 0`を取り、
controller root/bindingとtarget ENV_ROOTを一つのCapTable guardで認証する。
公開先はtargetのPID-domain holderだけで、binding RESの所有者はcontrollerに残る。
公開epochとBinding/ENV_ROOTの依存pinを保持し、exactな失効だけでholderを撤去する。
新しい公開epochや対象PIDのDMA依存があれば失効を拒否し、controller資源を解放しない。
x86_64はENOSYSを返す。feature bit32は両archでadvertiseしていない。
通常DMAのforeign binding認証・cap予約は、実際のtarget address pin、保持された
委譲記録と公開epochの一致を要求する専用custodyで接続済みである。RAMはcaller所有を
要求し、単なるforeign capの形やMACでは所有者例外を認めない。MAPからcap公開まで
address pinを保持し、その後はBinding/ENV_ROOTの依存pinをDMA寿命に移す。
実ハードウェア有効化 / BootInfo grant / 実ゲストでの検証は未完了であり、
このKernel機構やhost fixtureを入力委譲・通常DMAの実動作と扱わない。

先行wireのtarget ENV_ROOTはsymbolic `Rights::M`とcanonicalな世代付きPIDを要求する。
実行権限`X`だけ、世代0のdynamic slot、世代付きreserved service aliasを拒否する。
version / size / operation / reserved fields / cap MAC shapeの検査はwire境界に限られ、
実際のCapTable / RES / address identity認証やdelegation権限を発行しない。

BootInfo `0x0014`はbinding専用V2提案recordである。24-byte headerにgrantor PID、
exact target PID、target PID namespaceを持ち、40-byte entryを最大16件持つ。
entryはbinding token、endpoint id、nonzero hardware domain、nonzero binding
generation、purpose (input/display) とzero reserved fieldであり、
controller rootを投影しない。通常T/D grantへのIOMMU token混入を拒否し、libOSの
plan digestはcontroller root / binding / purposeと完全なendpoint/domain/generation
tupleを含む。同一endpointの重複対応を拒否し、receiverはexact target PID/namespace
検証後に明示endpoint/purposeだけで提案データを選択する。旧24-byte提案へのdual
decoderはない。提案だけではKernel holder、DMA権限、activationを得ない。
grant/abort cleanupの所有者portは接続済みだが、実service寿命とactivationが未完了のため、
専用grantを含む初期イメージ作成は効果前に拒否する。feature bit32はoffのままである。

未releaseのminor `0x0023`で追加するBootInfo `0x0015`は、読み取り専用の
InputTransport V2提案データである。24-byte headerはversion/header-size/entry-size/
zero flags/count/grantor PID/exact target PID/PID namespaceを持ち、80-byte entryを
最大16件持つ。entryはBinding token16、endpoint/resource u32各1、Endpoint incarnation
u64、virtual start u64、byte length u32、common offset/length、notify offset/length/
multiplier、ISR offset/length、device offset/lengthの各u32である。physical BAR、
generic cap index、controller Root、投影generationは含めない。window全体は16ページ以下、
各PCI windowは境界内・非重複・規定alignment/最小長を満たし、entry間もBinding/
Endpoint/resource/virtual rangeの重複を拒否する。`0x0014`の同一target/namespaceと
purpose-input Bindingへ全件をexactに対応させる。BootInfo digestが記録全体を封印する。
記録がなくinput Bindingだけ存在する場合、commonのtransport readerはfallbackせず拒否する。
creatorは実Root取得前にこの記録を作るため、receiverは実Kernel Descriptorのcomplete
projection/Endpoint/VA/size/permissionsを別途照合する。データだけではCPU mapping、IRQ、
DMA holder、lease、activation権限を取得しない。現時点でIRQ/queue/live closureは未完了。

`SYS_EXO_GRANT` は第3引数 (`RDX`) に CapabilityDomain を受け取り、受領側 Namespace テーブルから適切な namespace ID を紐付ける。例えば `domain = CAP_DOMAIN_FS` の場合は受領 PID の `fs_ns` を Capability にタグ付けした上で cap_table に格納する。`CAP_DOMAIN_GENERIC` を指定すると受領 PID のデフォルト namespace （現状は fs namespace）を用いて登録される。

BootInfo `0x001a`はGPU専用のsingleton GraphicsTransport V1提案である。
24-byte headerと80-byte entryの104-byte exact payloadとし、header version1、
count1、zero flags、grantor/exact target PID/namespace、sizeを検査する。
entryのBinding/Endpoint/resource/incarnation/VA/rangeと4つのPCI windowはdataであり、
GPU device configは16byte以上、INPUT V2は従来の136byte以上を別decoderで固定する。
DISPLAY Bindingは同target/namespace/grantorとexact Binding/Endpointで一件に対応させる。
recordまたはDISPLAY Bindingの片側欠落、複数GPU、旧INPUT wire、padding/重複/foreignを拒否する。
KernelにGPU protocol/state-machineを追加せず、syscall/feature bitの追加も行わない。
実QUERY_SELF_WINDOWのstatusとdescriptorは翻訳前にobserverへ渡し、actual complete
descriptorのEndpoint/incarnation/VA/length/RWと別途照合する。提案だけでIRQ/DMA/BME/holderを取得しない。

OrchestratorのCPUview ownerは完全なinitial_image_plan_digest_v1と実created Rootへ固定し、
INPUT0/1とGPU2を最大3件、Project/Query/Unprojectの6/9 effect内で扱う。
GPUを含む全descriptorの同一address-space incarnationを検査し、逆順CPUview退役の後にBindingを撤去する。
factoryはplan全BindingのPreparedをchild前に検査し、第三GPU slotの不明/未Preparedを拒否する。
DisplayのPCI IRQ提案はINPUT1052最大2件/GPU1050最大1件とし、非DisplayへGPUを投影しない。
exact firmware/source/target/cap rightsと共有lineのcap dedupを保ち、targetは全IRQ cohortを検査してINPUT2を選ぶ。
new target transport/CPUview/IRQはhost検証とproduction compileを行った段階であり、
GPU normal backing/driver、frame primary、PCI moduleをつなぐfresh VMと実画面は未検証である。

### 5.2 スケジューラ・ヒント ABI

親スケジューラがコアごとに次の PID を指定し、プリエンプトの結果を受け取るための ABI。現在は両アーキテクチャとも、次の PID を指定する操作には対応していない。

| #   | 名前                         | 引数                                | 成功時 | エラー           | 説明                                        |
| --- | -------------------------- | ----------------------------------- | ---- | --------------- | ------------------------------------------- |
| 523 | `SYS_SCHED_SET_NEXT` | `(usize core_id, u32 pid)` | — | `-ENOSYS` | AArch64 と x86_64 のどちらでも次の PID は設定されない |
| 524 | `SYS_SCHED_PULL_NEXT`      | `(usize core_id)`                   | — | `-ENOSYS` | destructive scalar pull の tombstone。acceptance には使用しない |
| 525 | `SYS_SCHED_FETCH_PREEMPTED`| `(usize core_id)`                   | `pid` | `-EINVAL`, `-ENOSYS` | aarch64 は non-mutating tombstone。x86_64 のみ replacement 完了まで diagnostic compatibility として read-and-clear を維持 |
| 609 | `SYS_SCHED_PREEMPT_EVENT_QUERY` | `(usize core_id, SchedPreemptEventV1 *out, usize out_len)` | `0` | `-EINVAL`, `-EFAULT`, `-EPERM`, `-EAGAIN`, `-EBUSY`, `-ESRCH`, `-ENOSYS` | exact 32-byte snapshot を返し、`PUBLISHED` なら registered scheduler-consumer generation へ query claim を束縛 |
| 610 | `SYS_SCHED_PREEMPT_EVENT_ACK` | `(const SchedPreemptEventV1 *event, usize event_len)` | `0` | `-EINVAL`, `-EFAULT`, `-EPERM`, `-EAGAIN`, `-EBUSY`, `-ESRCH`, `-ENOSYS` | caller-owned claim と full PID/core/token が一致する `PUBLISHED` event だけを exact consume |

補足事項:
- `core_id` は 0 ベースの論理コア番号であり、別 core への alias/clamp はしない。
- `SYS_SCHED_PULL_NEXT` は両 arch で `ENOSYS` の tombstone とする。aarch64 の `SYS_SCHED_FETCH_PREEMPTED` も `ENOSYS` であり、scalar PID を destructive read する acceptance path は存在しない。
- x86_64 の `SYS_SCHED_FETCH_PREEMPTED` は replacement contract が all-core retirement と接続されるまでの compatibility-only fallback である。`feature_bits: SCHED_PREEMPT_EVENT_V1` は off、`acceptance_eligible=false` とし、versioned proof へ昇格しない。
- `SchedPreemptEventV1` は `{version:u32, record_size:u16, state:u16, flags:u32, core_id:u32, pid:u32, reserved:u32, token:u64}` の exact 32-byte record である。`flags/reserved=0`、token は per-core nonwrapping、state は `EMPTY/PUBLISHING/PUBLISHED/TAKEN` のいずれかとする。
- per-core scheduler-consumer resource は Kernel-minted lifecycle projection であり、generic `SYS_EXO_CLAIM` では両 arch とも取得できない。aarch64 の QUERY/ACK は、current caller generation に対して同じ lifecycle transaction が RES table owner と resident CapTable authority (`R|W`) の両方を exact に投影済みの場合だけ、resource generation guard と capability-table read guard を保持して進む。projection 欠落・owner不一致・authority不整合は観測前に `EPERM` / `EBUSY` で fail-closed とし、libOS が authority を自己生成する fallback は持たない。owner retirementは `OWNER_LOCKED` live slotではなく immutable reservation journal と sealed capability inventory を検証して query claim を exact clearする。x86_64 は lifecycle projection と all-core teardown が閉じるまで 609/610 自体を `ENOSYS` とする。
- QUERY は範囲外 core、checked resource payload、異なる record size、partial/incoherent publication、consumer authority欠落を観測前にfail-closedで拒否する。`PUBLISHED` snapshot はexact registered owner PID generationへ可逆claimしてからuser copyし、copy成功時だけcommitする。`EFAULT`はそのclaimだけをrollbackし、scheduler take済みeventを復活させない。foreign live ownerは`EBUSY`で上書きできない。
- libOS は `PUBLISHED` event を token-idempotent に適用してから同じ record を ACK する。missing QUERY、foreign caller、wrong core/PID/token、duplicate ACK、reservation/taken 競合は event を消費しない。
- minor `0x000F` の feature bit 12 は aarch64 のみ advertise する。x86_64 は 609/610 を `ENOSYS` とし、generation teardown と all-core quiescence が同じ owner lifetimeへ接続された後にだけ有効化する。

> **非採用 (v0.1)**
> 
> * `spawn/exit/kill` は *抽象的政策* と判断し **カーネルから除外**。Library OS が `exo_claim(PHYS_PAGE)` ➜ 自分でプロセス空間をコピー＋`exo_yield_to(new_pid)` する。

### 5.3 PFN Reclaim / Swap-out Support (Draft)

`exo_reclaim_*` は需要ページングおよびユーザ空間 swap 実装を後押しするためのドラフト ABI である。カーネルは政策を保持せず、低メモリ時に「どれだけの PFN を返してほしいか」を提示し、ユーザランドが swap-out などの処理を終えた後に PFN を返却できるようにする。

ハンドシェイク概要:

1. 親 libOS はバックグラウンドで `exo_reclaim_poll()` を呼び出す。要求が存在しない場合は `-EAGAIN` を返し、要求がある場合は以下の構造体を `out` に書き込む。
2. `session_id` が発行されたら、libOS は `target_pages` 枚を上限として候補 PFN を選定し、必要に応じて swap デバイスへ書き出したのち `exo_reclaim_release()` に渡す。
3. 収束後に `exo_reclaim_status()` を呼び、完了・部分達成・延期のいずれかを報告する。`target_pages` を満たせなかった場合でも `released_pages` に実際に返却した枚数を残すことで、カーネル側が追加要求を調整できる。

```c
typedef struct __attribute__((packed)) {
    uint16_t version;       // = 1 (EXO_RECLAIM_REQ_VERSION_V1)
    uint16_t pressure;      // RECLAIM_PRESSURE_SOFT/HARD
    uint32_t session_id;    // 0 以外: 有効なセッション
    uint32_t target_pages;  // 要求ページ数
    uint32_t deadline_usec; // 推奨デッドライン (0=未指定)
    uint32_t reserved;      // = 0
} exo_reclaim_request_v1;

typedef struct __attribute__((packed)) {
    uint32_t res_id;        // type=PHYS_PAGE の resID
    uint32_t flags;         // RECLAIM_RELEASE_* フラグ
    uint64_t swap_token;    // ユーザ定義（swap スロット識別など）
} exo_reclaim_release_v1;
```

フラグ（案）

| 定数 | 説明 |
| --- | --- |
| `RECLAIM_PRESSURE_SOFT = 0` | バックグラウンド回収を推奨するソフト要求 |
| `RECLAIM_PRESSURE_HARD = 1` | 即時のページ回収を求めるハード要求 |
| `RECLAIM_RELEASE_DIRTY_FLUSHED = 1 << 0` | dirty ページを swap に退避済みであることを示す |
| `RECLAIM_RELEASE_PINNED = 1 << 1` | 直前までピン留めされていたページ（デバッグ用途） |
| `RECLAIM_STATUS_DEFER = 1 << 0` | 直ちに満たせないためセッション継続を希望 |
| `RECLAIM_STATUS_PARTIAL = 1 << 1` | 一部のみ返却できた（`released_pages` 参照） |

`exo_reclaim_release(session_id, entries, count)` は `entries` に列挙した PFN を `exo_revoke` 相当で回収し、戻り値で受理したページ数を返す。`swap_token` はカーネルでは透過的に扱われ、後続の `exo_reclaim_status` で統計や swap テーブル管理に利用できる。

`exo_reclaim_status(session_id, status_flags, released_pages)` はセッションの完了状態を報告する（`status_flags == 0` なら要求を満たした）。`status_flags` に `RECLAIM_STATUS_DEFER` を立てると、カーネルは同一セッションを継続するか、`pressure` を引き上げた新セッションを発行して再通知する。`session_id` が不正またはタイムアウト済みであれば `-EINVAL` を返す。

> **実装メモ**: 現段階ではドラフトであり、カーネル側が未実装の場合は `-ENOSYS` で graceful にフォールバックする想定。イベントリング経由の通知 `EVENT_TYPE_RECLAIM`（type 4、`abi/src/event.rs`）は定義済みで、Kernel は x86_64 / aarch64 の `push_reclaim_event` から event ring へ push する。

---

## 6. カーネル "Abort Protocol"

以下は設計上の手順である。現在の 507 番の呼び出しではプロセスは終了しない。戻り値が `0` でも資源の返却は保証されない。子環境に対する `SYS_EXO_ABORT_ENV`（606 番）とは別の操作である。

1. ユーザ違反 (`#GP`,`#PF`, CAP不正) で **Trap 13/14** → カーネルは

   1. 当該 PID に `EVENT_TYPE_ABORT` 送信
   2. **100 µs** 内に `exo_abort()` が呼ばれなければ `kill(pid)`
2. 剥奪 (`exo_revoke`) も同じ流れ。Library OS は abort をフックして「資源返却」「ロールバック」等を行う。

---

## 7. イベントリング

```
struct exo_event {
    u32  type;    // 0=IRQ,1=Abort,2=PageFault(PGF) …
    u32  data32;
    u64  data64;
};
```

IRQ の通知は次節の `buffer` ページに並ぶ `exo_event` 配列から読む。

### 7.0 IRQ ring v2 (`exo_bind_irq2`)

`exo_bind_irq2` は IRQ リングをカーネル側で確保し、ユーザへ **3ページ (state/buffer/doorbell)** を返す。

- `out_uva3[0] = state`（RO）
- `out_uva3[1] = buffer`（RO）
- `out_uva3[2] = doorbell`（RW）

レイアウト:

```
struct irq_ring_state {
    atomic_u32 write; // kernel が更新
    u32 len;          // ring_len
};
struct irq_ring_doorbell {
    atomic_u32 read;  // user が更新
};
// buffer: exo_event[len]
```

ルール:
- カーネルは `write` を進め、ユーザは `read` を doorbell へ書き込む。
- state/buffer は RO で、ユーザが `write` やイベント内容を破壊できない。
- Overflow 時は従来同様 `EVENT_TYPE_ABORT_OVERFLOW` を書き込む。
- x86_64 / aarch64 ともに `exo_bind_irq2` を実装済み。両者で同一の 3ページ ABI を使用する。
  - x86_64 では DisplayOS のビルド時に `KAGIROI_IRQ_RING2` を無効にすると、廃止済みの登録を試みて失敗する。既定値を使う。aarch64 はこの設定を参照しない。

### 7.1 例外通知（ページフォルト）

v0.1 では、ユーザ例外（#PF）は「リング0からユーザ関数を直接呼ばず」、イベントとして通知する。

- `type = 2` を **`EVENT_TYPE_PGF`**（ページフォルト）と定義
- `data32 = error_code`（x86_64 PageFaultErrorCode の生ビット）
- `data64 = cr2`（フォルトした仮想アドレス）
- **PID は含まれない**ため、`SYS_EXO_TELEMETRY.last_user_page_fault_pid` で補完する（best‑effort、上書きに注意）。

v1 では、`exo_set_pgfault_v1` により **pgfault upcall** を有効化できる。
- handler は `(addr, code)` 引数で呼ばれ、復帰は `exo_pgfault_return()` で行う。
- handler/stack 未登録・inflight 再入・stack 不正の場合は **event 通知へフォールバック**する。

```
typedef struct {
    u32 version;   // = 1
    u32 flags;
    u64 handler;   // user VA
    u64 stack_top; // user VA (16-byte align推奨)
    u64 reserved[2];
} exo_pgfault_config_v1;
```

設計意図（EXO流）:
- v0: カーネルは upcall しない。例外を「事実」としてキューに積むだけ
- v1: upcall は任意。Library OS が選択的に有効化できる
- 直呼びは ABI/セキュリティ上の結合が強くなり、Library OS の自由度を下げるため最小限に限定

備考:
- `exo_set_pgfault(void *handler)` は互換用の予約 API（v0.1 では記録のみ）
- v0 では PF 発生時にデバッグ用ダンプ（CR2/RIP/FLAGS 等）をシリアルへ出力したのち、`EVENT_TYPE_PGF` を push し、プロセスに short-deadline の `Abort Protocol` を開始する。v1 upcall 配信時は event を省略する場合がある。

---

## 8. エラー番号 (subset)

| errno         | 説明              |
| ------------- | --------------- |
| `-EPERM (1)`  | cap 検証失敗 / 権限不足 |
| `-ENOENT(2)`  | resID 未登録       |
| `-EBUSY (16)` | 他 PID が所有       |
| `-EACCES(13)` | Map 権限無し        |
| `-EINVAL(22)` | 引数不正            |
| `-ESRCH (3)`  | PID 不存在         |

---

## 9. 互換性指針

* `resID` の **bit 幅は今後も 32 bit** 不変
* 新資源カテゴリは **type 0x5-0xE に追加**
* Syscall は原則 **番号追記のみ**（既存番号の意味変更禁止）。pre-maturity
  caller-zero cutoverとして明記した唯一の例外はminor `0x0012`のsyscall 608 V2であり、
  exact minor mismatchを拒否し、旧/new wireのdual parserや互換shimを置かない。

### 9.1 Domain/SpawnRequest（上位境界）
- Kernel は **最小プリミティブ**の提供に留め、起動・隔離・権限付与は Orchestrator が担当する。
- その唯一の正規形が **SpawnRequest**。ELF/PE/OCI 等は Importer で SpawnRequest へ正規化する。
- 仕様は `docs/specs/spawn_kex.md` を正とし、ABI 形は `abi::spawn` を source-of-truth とする。
- SpawnRequestV2 は RootFS/Mount の `options` 拡張に対応（`RootFsSpecV2` / `MountSpecV2`）。
- これは「spawn/exit/kill は抽象的政策ゆえ kernel に入れない」という v0.1 方針と整合する。

### 9.2 SpawnRequest transport V2（producer-lane shared-memory ring）
- ABI の source-of-truth は `abi::spawn`（`SpawnRingHeaderV2` / `SpawnRingEntryV2` / `SpawnResponseV2`）。
- Ring は **req/resp の 2 本**。magic/version/entry_count/entry_stride が一致しない場合は fail-closed。
- `SpawnRingHeaderV2`:
  - `magic=SPAWN_RING_MAGIC`, `version=SPAWN_RING_VERSION_V2`
  - `head/tail/seq` は producer/consumer が共有し、`seq` は単調増加 ID。
  - `doorbell_ready==1` のとき `doorbell_packed/doorbell_mac` が有効（EventTx）。
- `SpawnRingEntryV2`:
  - `status=EMPTY/READY`（producer が READY、consumer が EMPTY に戻す）
  - `kind=REQUEST/RESPONSE`
  - `seq` は request/response の対応キー
  - `payload_len` は entry 内 payload バイト数（`entry_stride` を超えない）
- Response payload は `SpawnResponseV2`（`status/reason/pid/cap_count/req_seq`）。
- Response payload は **ちょうど `SpawnResponseV2` 1件分**でなければならない。短い/壊れた payload や `req_seq` 不整合は fail-closed で reject する。
- Status/Reason は `SPAWN_RESP_STATUS_*` / `SPAWN_REASON_*` を使用し、未知は reject（fail-closed）。
- `SPAWN_REASON_RESOURCE_EXHAUSTED` は、子が要する有限の表（IOOS の runqueue の枠など）が満杯のため、OrchestratorOS が Kernel にプロセスを作らせる前に断ったことを示す。中止すべき対象はなく、別のプロセスが終わった後なら同じ要求が通りうる。

### 9.3 SpawnRequest transport V3（planned atomic replacement）

V3は`ProducerIsolatedSpscTransportV1`の4-region/2-EventTx profileを使い、
direct producerをDisplayOSとIOOSの2つ、各slot 1に固定する。request dataは8 MiB、
control/response/controlは各4 KiB、endpoint windowは16 MiB。producer-local UVAは
`0x0000_0003_0400_0000`、OrchestratorOSはDisplayを同base、IOOSを
`0x0000_0003_0500_0000`へmapする。region offsetは
`0 / 0x0080_0000 / 0x0080_1000 / 0x0080_2000`である。

4 regionは各1個のimmutable kind-1 `SpscRegionProjection` type-`0x08`
objectで、targetごと4 region +
2 EventTx = 6 resident CapSlotsを使う。underlying 2051 PHYS_PAGEは4 contiguous
extentとしてKernel ownerだけがretainし、targetにpage capを渡さない。各targetは
1つの4-range/4-span internal Kernel-owned MappingLeaseを持つ。2 Spawn endpointは
4102/4352 page budget、Orchestrator CapSlot 12件、lease 2件を消費する。system
endpoint capacity 64とlocal process capacity 16を混同せず、17th endpointまたは
6 free CapSlot未満はmutation-zero `ENOSPC`である。

各local BootInfo entryは160 bytesで、shared `endpoint_digest`と
`local_projection_digest`を持つ。local parserはlocal digestのみ再計算し、common
digestはtyped Kernel endpoint-verification receiptとexact target authorityで照合する。
dedicated exact BootInfo leaf/page rangeのread-only seal後だけ`Active`へ進み、AArch64
2 MiB block全体のpermission downgrade、BootInfo/peer bytes/digest/receipt単体の
authority化は禁止する。

V2 arenaとV3 windowのoverlapはsame process-generation coexistenceを禁止する。
libOSはold V2 DisplayOS/IOOS/OrchestratorOS generationをquiesceしdiagnostic-only /
`acceptance_eligible=false`でretainしたまま、replacement tripleの全full PID/root/
caps/object/endpoint/BootInfoをunpublishedでreserveする。両V3 endpointをprojectし、
3 participantのBootInfoをsealし、endpoint Active後にrunnable/service routeをatomic
switchしてからold V2 mapping、`BOOTREC_SPAWN_RING_CAPS`、parser/runtimeをretire
する。失敗はunpublished V3を破棄してold non-acceptance V2またはno V3を残す。live
BootInfo append、same-generation dual mapping/parser、cross-generation dual acceptance、
revoke-first cutoverはない。3つ目のdirect producerは
`producer_isolated_spsc_orchestrator_uva_window_unallocated`でfail-closedにし、
新しいcollision-free windowのnormative allocationなしに追加しない。

---

## 10. 参考実装（Rust pseudo）

```rust
/// claim an empty physical page then map it at 0x4000_0000
let (cap, disposition) = exo_claim_with_disposition(res_id_pfn, CAP_R|CAP_W|CAP_S)?;
exo_page_map(&cap, 0x4000_0000 as *mut u8, PERM_RW)?;
// A transaction abort must revoke only `NewlyAcquired`; an observed
// `AlreadyOwnedByCaller` token is shared resident authority and is retained.
let revoke_on_later_abort = disposition == ClaimDispositionV1::NewlyAcquired;
unsafe { core::ptr::write_bytes(0x4000_0000 as *mut u8, 0xAA, 4096); }
```

```rust
// IRQ1（キーボード）を登録する。
let (irq_cap, disposition) = exo_claim_with_disposition(RES_IRQ1, CAP_X|CAP_S)?;
// This device policy retains either disposition for the IOOS process lifetime.
let _process_lifetime_posture = disposition;
let mut pages = [0u64; 3];
sys_exo_bind_irq2(&irq_cap as *const _ as *const u8, ring_len, pages.as_mut_ptr())?;
let [state, buffer, doorbell] = pages;
```

読み手は第 7.0 節の手順で `state` の書き込み位置まで `buffer` を読み、処理した位置を `doorbell` に書き込む。

固定ユーザ仮想アドレス (UVA):

- 固定UVAは各プロセスのユーザページテーブルに map される。Phase 2 では OrchestratorOS が BootInfoLite を生成し、対象プロセスの固定UVAにコピーして供給する。
- 定数: `BOOTINFO_UVA = 0x2000_0100_0000` (canonical‑low)。
- ユーザ側は RDI が 0 の場合や再入時（親への復帰など）に、この固定UVAを優先的に参照すること。

---

## 11. 拡張計画（生成系/lease） — 2025-12-07 JST 追記
- **資源プール/クォータ**: PFN 単体ではなく pool+units を扱う KXPS/KIR-X 生成系を導入し、`gen/kernel_resource_quotas.rs` で boot 時に適用するフォールバック二重化を行う。
- **IOMMU + DMA influence**: raw map/unmap syscall は追加せず、exact page capability と explicit endpoint/domain/binding authority を使う bounded transaction に統一する。Kernel は保護・隔離・resource multiplexing を実施し、service/device policy は libOS 側に置く。
- **Doorbell rate-limit**: `event_create` にトークンバケット付き doorbell を導入し、DoS を防ぎつつ shared-memory IPC を既定にする。
- **Revocation/Lease**: ABI は確定。x86_64 は `exo_grant(..., out_lease_id)` + `exo_revoke(..., lease_id, deadline_ticks)` + `exo_lease_{poll,ack,query}` を運用し、aarch64 は parity 作業中。
- **pt_commit(MapTx)**: v0 実装済み（`SYS_EXO_PT_COMMIT(578)`）。ユーザ構築のページテーブル更新トランザクションをカーネルで定型検査して反映し、libOS が自前管理しつつ安全性を確保。
- **commit(tx, cert)**: x86_64 は `SYS_EXO_COMMIT(579)` で V1 互換と V2 証明バインディングを実装済み（apply は MapTx のみ）。V2 は `SPEC_HASH`、domain-separated `tx_hash`、domain-separated `witness_hash` にバインドし、一致する tx だけを適用して監査ログに残す。aarch64 は dispatch 配線済みだが現状 ENOSYS 応答。
- **生成→検証 CI**: `xtask regen` (spec→solve→gen) → `xtask build-all` → `xtask test` → `xtask run --summary` を CI パイプライン化し、MCP からの自動探索時はブランチ隔離・レート制限を必須とする。

---

### 7.2 ポインタ（PS/2）RAW イベント（UX Polish 用）

目的: カーネルは抽象化を導入せず、PS/2 マウスの受信バイト列をそのままイベントリングへ流す。デコード・座標系・加速・ボタン／ホイール処理はすべて libOS/DisplayOS 側で実装する。

仕様（v0.1）
- IRQ12 の capability で `exo_bind_irq2` を呼び、返された `buffer` からイベントを読む。
- エンコード: `type = 0`（IRQ イベント）、`data32 = 12`（IRQ12 = マウス）、`data64` に受信パケットを格納。
  - PS/2 3バイト: `data64[7:0]=b0, [15:8]=b1, [23:16]=b2, [31:24]=len(=3)`
  - PS/2 4バイト（ホイール）: 同様に `b3` を格納し、`[31:24]=len(=4)`（上位は0）
- オーバーフロー: リング満杯時は `EVENT_TYPE_ABORT_OVERFLOW` を強制書込（既存ルールに従う）

注意事項
- カーネルは RAW バイトのみ供給し、座標/ボタン/ホイールの意味付けは行わない。
- 将来 USB/virtio 等が増えても、同一の「RAW or 準RAW」方針で多重化し、libOS 側の統合デコーダで吸収する。

libOS 側のデコード例（概略）
```rust
match ev {
    ExoEvent { type_: 0, data32: 12, data64 } => {
        let len = ((data64 >> 24) & 0xFF) as u8; // 3 or 4
        let b0 = (data64 & 0xFF) as u8;
        let b1 = ((data64 >> 8) & 0xFF) as u8;
        let b2 = ((data64 >> 16) & 0xFF) as u8;
        let b3 = ((data64 >> 32) & 0xFF) as u8; // optional
        // PS/2 規約に従って dx/dy/buttons/wheel を復元し、UI へ配布
    }
    _ => {}
}
```

### **Exo-ABI v0.1 完** 

# Part C. ResID 仕様（統合）

## ResID 仕様（旧 `resid_spec_v0.1.md` を統合）

> **目的**
>
> * *あらゆるハード資源* を "32 bit 整数" に正規化
> * カーネルは **resID ↔ 所有者PID** の対応のみ追跡
> * アプリ／Library OS は resID を直接操作し、抽象を勝手に構築する
> * 型安全な Rust API で *誤ビット操作を防止*

---

### 1. resID ビット構造

```
31         28 27                                 0
┌──────────┬──────────────────────────────────────┐
│ type(4)  │            payload(28)              │
└──────────┴──────────────────────────────────────┘
```

| bitfield | 役割                  | 説明                                                 |
| -------- | ------------------- | -------------------------------------------------- |
| type     | 資源カテゴリ (0–15)       | カーネル・ユーザ双方がこの 4 bit だけ読み取れば **扱い方法が一意**            |
| payload  | 28 bit, 内容は type 依存 | exokernel は payload を*バイト列としては理解しない*。衝突チェックは整数比較のみ |

---

### 2. カテゴリ割当表（v0.1 固定）

| type    | シンボル         | 資源カテゴリ            | payload フォーマット / generic claim observation |
| ------- | ------------ | ----------------- | ---------------------------------------------- |
| 0x0     | `PHYS_PAGE`  | **物理ページ** (4 KiB) | `PFN` (bits 0-27) / `fs, GENERIC`              |
| 0x1     | `IRQ_LINE`   | **割り込みライン**       | IRQ# (0-255) / `fs, GENERIC`                   |
| 0x2     | `IO_PORT`    | **I/O ポート**       | bits 0-15 = port#, bits 16-27 = len-1 / `fs, GENERIC` |
| 0x3     | `MMIO_RANGE` | **MMIO 範囲**       | bits 14-27 = base PFN, bits 0-13 = page_cnt-1 / `fs, GENERIC` |
| 0x4     | `DMA_REGION` | **DMA registration** | allocator generation identity / exact resident `pid, PID` only |
| 0x5     | `PREEMPT_EVENT_CONSUMER` | **scheduler consumer** | core_id+1 / `NotObservable` |
| 0x6-0x7 | `GENERIC_EXTENSION` | **libOS generic extension** | nonzero owner-defined payload / `fs, GENERIC` |
| 0x8     | `PROTECTED_ENDPOINT` | **immutable protected endpoint object** | opaque nonzero Kernel allocator ID / `NotObservable` |
| 0x9     | `SPAWN_ENDPOINT` | **spawn endpoint lease** | exact endpoint PID / `NotObservable` |
| 0xA     | `ENV_ABORT` | **initial-image abort authority** | exact target PID / `NotObservable` |
| 0xB     | `SCHED_RESERVATION` | **scheduler reservation** | reservation slot (idx+gen) / `NotObservable` |
| 0xC     | `LOG_SINK`   | **strict LogSink**  | bits 0-7 = sink id, bits 8-27 = generation (20-bit, 0禁止) / `NotObservable` |
| 0xD     | `EVENT_TX`   | **EventTx（doorbell）** | bits 0-11 = idx (0..4095), bits 12-27 = gen (16-bit, 0禁止) / exact resident `pid, PID` only |
| 0xE     | `ENV_ROOT`   | **PID ルートcap**    | exact PID / exact resident `pid, PID` only |
| 0xF     | `KERNEL_RESERVED` | **カーネル専用**   | Kernel private / `NotObservable` |

このv0.1表もminor `0x0011`の現行truthである。caller-zero evacuationを完了した
atomic freezeで `0x6-0x7 GENERIC_EXTENSION` と
`0x8 PROTECTED_ENDPOINT` へ置換した。payloadはopaque Kernel allocator IDで、
immutable kind 1
`PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1` /
`SpscRegionProjection`、kind 2
`PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1` /
`ExecutionLifecycleBinding`である。旧
`PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_V1` / `SpscRegion`はinvalidである。いずれか
一方だけを変更したsnapshot、旧generic `0x08`とのdual interpretation、generic
claim/grant/transfer/`SYS_EXO_REVOKE lease_id=0`/page-map、cross-kind
operationはinvalidである。

> **設計原則**
>
> * 28 bit で十分な理由
>
>   * PFN: 4 KiB × 2^28 = 1 TiB（組込想定）。<br>大規模メモリは **PA-48 対応 v0.2** で拡張予定
> * 全カテゴリが **同じ整数空間** に載るため、resID のソートで「全資源を列挙→衝突検査」が O(n log n) で可能

---

### 3. 予約レンジ

* **Payload = `0x0___0000`** は *必ずカーネル所有*。

  * 例: `PHYS_PAGE:0` は BIOS/UEFI ROM, `IRQ:0` (Divide) など
* **Payload = `0xEFFF_FFFF`** は "invalid/NULL resID"。

  * 0 を NULL にしない理由: *PFN=0* を正規資源にしたい
  * `type=0xE (ENV_ROOT)` を割り当て済みだが、`0xEFFF_FFFF` 自体は引き続き **予約（無効）** とする
* `type=KERNEL_RESERVED` 全域はユーザ Claim 不可。

カーネルは `exo_claim()` で *予約レンジかどうか* を早期リジェクトし `-EPERM`。

---

### 4. Rust 型定義

資源 ID は [abi/src/cap.rs](../../abi/src/cap.rs) の `abi::capability::ResId` に定義する。
Kernel の [cap/resid.rs](../../kernel/src/cap/resid.rs) と
libOS の [common/src/resid.rs](../../libraryOS/common/src/resid.rs) は同じ型を再公開する。

```rust
pub use abi::capability::ResId;
```

`#[repr(transparent)]` の内部表現は `u32`。上位4ビットに種別、下位28ビットに値を格納する。
新たな観測値からは `ResId::try_make(ty, payload)` で生成し、範囲外を拒否する。
既存の `make` は値をマスクするため、新しい権限の生成には使わない。

---

### 5. 静的宣言マクロ

```rust
macro_rules! phys_page {
    ($pfn:expr) => {
        ResId::make(0x0, $pfn)
    };
}
macro_rules! irq_line {
    ($irq:expr) => {
        ResId::make(0x1, ($irq as u32) & 0xFF)
    };
}
macro_rules! io_port {
    ($port:expr, $len:expr) => {
        ResId::make(0x2, (($len - 1) << 16) | ($port & 0xFFFF))
    };
}
```

---

### 6. カーネル起動時自動登録

1. **UEFI Memory Map** 読取り → `EfiConventionalMemory` 領域を PFN 単位で `resTable.insert(resid, NONE)`
2. **ACPI MADT** 解析 → CPU topology を scheduler mechanism state として登録する。CPU topology は capability resID にしない。
3. **PCI バス走査**

   * BAR が MMIO なら `MMIO_RANGE` resID を生成
   * I/O ポートなら `IO_PORT` resID (len) を生成
4. **IRQ** は 0-23 (PIC) + I/O APIC エントリを `IRQ_LINE` で登録
5. ここまでが **boot 1 秒以内** に完了しない場合 panic

---

### 7. 動的生成ポリシ

* **ホットプラグ** (USB, ACPI device add) → `resTable.insert(newRes, owner=NONE)`
* **CPU hot-add / hot-remove** → scheduler の topology lifecycle で扱う。CPU topology を汎用 capability に変換しない。

# Part D. Capability Model v0.2（gen/key_id/expiry）

## D1. 位置づけ
- 本節は現行実装（`kernel/src/cap/mod.rs`）と整合する Capability 仕様を記載する。
- 詳細な設計意図/運用ガイドは `docs/architecture/target/capability_model_v2.md` を参照。
- 旧 `capability_hash_v0.1` 相当（`mac = HMAC(boot_secret, res_id || rights)`）は **履歴仕様** であり、現行仕様ではない。

## D2. 構造体（wire）
```c
typedef struct {
    u32 res_id;
    u32 rights;
    u64 mac;
} capability_v2;
```

## D3. ResTable meta とのバインド
- `res_id` ごとに kernel の ResTable が `meta={gen,key_id,expiry}` を保持する。
- 検証時に次を満たさない capability は fail-closed で拒否する。
  - meta が存在する
  - `gen` が有効（失効世代でない）
  - `expiry` 未超過（`expiry==0` は無期限）

## D4. MAC 計算（現行）
```
k(key_id) = HMAC-SHA256(boot_secret, "kagiroi-cap-key" || key_id)
mac = Trunc64(HMAC-SHA256(k(key_id), "kagiroi-cap-v2" || res_id || rights || gen || key_id || expiry))
```

## D5. 委譲・所有権移転
- 権限制約は `rights` で決まる（`CAP_T`=transfer, `CAP_D`=delegate など）。
- `exo_claim_with_disposition` の AlreadyOwned 経路は resident token の rights / scope / publication epoch と完全一致する観測だけを許可し、権限変更や再発行を行わない。
- v0.1 に capability の暗黙な権限縮小・rehash 経路はない。権限設計は typed allocator / grant policy が発行時に固定し、別 rights の claim で resident authority を置換してはならない。
- **注記**: `SYS_EXO_REHASH`（`exo_rehash`）は v0.1 ABI には存在しない。

## D6. 運用ルール
- docs と実装のドリフトを防ぐため、定数・型レイアウトは `abi` crate を正とする。
- 互換性変更（`EXO_ABI_MINOR` 更新）時は、`docs/specs/abi.md` と `abi/src/version.rs` を同時更新し CI で検査する。

---

# Part E. Drafts — MemObj/Cap‑Range/Damage Ring/Fence

## MemObj/Cap‑Range/Damage Ring/Fence（Draft）
Status: draft (phase 2 scaffolding)

### Goals
- Zero‑copy external surfaces from child → DisplayOS using memobj handles and explicit capability ranges.
- Present model with double/triple buffering and fence notifications.
- Bounded, destructive Damage Ring for changed rects (minimize copy/composite).

### Objects

#### MemObj
- A reference to a set of physical pages owned by a process. Identified via a capability (cap‑range).
- Ops:
  - MEMOBJ_CREATE(size, flags) → memobj_id
  - MEMOBJ_IMPORT(cap_array, count) → memobj_id
  - MEMOBJ_MAP(memobj_id, uva, perm)
  - MEMOBJ_UNMAP(memobj_id, uva)
  - MEMOBJ_RELEASE(memobj_id)

#### Cap‑Range
- A compact description of a contiguous set of pages with uniform rights.
```rust
struct CapRange {
    base_pfn: u64,
    pages:    u32,
    rights:   u32, // R/W/X bits
}
```

#### Control Page v2 (per surface)
```rust
struct CtrlPageV2 {
    magic:    u32,  // 'SHMS'
    version:  u16,  // 2
    flags:    u16,  // depth/buffer count, color fmt
    w: i32,
    h: i32,
    stride: i32,    // pixels per row
    depth:  u16,    // 1=single,2=double,3=triple
    fmt:    u16,    // ARGB8888 etc.
    front_idx: u8,
    back_idx:  u8,
    fence_id:  u32, // monotonically increasing present fence
    dmg_ring_uva: u64,
    dmg_ring_len: u32,
    ready:   u32,
}
```

#### Damage Ring (rect stream)
```rust
const DMG_MAGIC: u32 = 0x444D_4752; // 'DMGR'
struct DamageRingHdr {
    magic: u32,
    ver:   u16, // 1
    flags: u16,
    size:  u32, // bytes of buf
    prod:  u32,
    cons:  u32,
}
// Each record: le32 len | [x:i32 y:i32 w:i32 h:i32]
```

#### Fences/Present
- Child writes pixels into back buffer, emits damage rect records, increments `fence_id`, flips back→front (front_idx ← back_idx, select next back).
- DisplayOS polls `fence_id` and drains new damage rects; composites only dirty regions.

### Syscalls (reserved numbers TBD)

- SYS_MEMOBJ_CREATE, SYS_MEMOBJ_IMPORT, SYS_MEMOBJ_MAP, SYS_MEMOBJ_UNMAP, SYS_MEMOBJ_RELEASE
- Return -ENOSYS on unsupported platforms (initial scaffolding).

### Compatibility
- Legacy shared‑surface demo remains until v2 path stabilizes. Feature gate: `surf_v2`.

---

# Part F. GPU Service Protocol (GSP) v0 — DisplayOS ↔ GPU service
Status: normative (v0 operational, v1 migration in progress)

### Scope
- DisplayOS ↔ GPU service の ABI/プロトコルを対象とする。
- SURF v2（App ↔ DisplayOS）とは別経路として共存する。

### ABI Commitments (summary)
- **Buffer descriptor**: `size/alignment/cpu_cache/coherency/usage_flags/device_id` を固定フィールドとして持つ。
- **Coherency semantics**: `COHERENT / EXPLICIT_CPU_FLUSH / EXPLICIT_CPU_INV / EXPLICIT_BIDIR` を明文化。
- **cache_maint syscall**: range指定の flush/invalidate を提供（下記）。
- **Timeline fence**: `u64` の単調増加 + **release/acquire** の順序規約を必須化。
- **map once**: attach時に pin+IOMMU map、destroy時に unmap。
- **dual wire**: 移行期間は `abi::gsp` (v0) と `abi::gsp_v1` (v1) を共存させる。

### Syscalls (v0.1+)
- `exo_cache_maint(buf_cap, offset, len, op)` **= 582** → `0` / `-EINVAL` / `-EPERM` / `-EIO` / `-ENOTSUP`
  - `op`: `FLUSH | INVALIDATE | FLUSH_INVALIDATE`
  - `offset/len` は 8B 整列を要求（カーネル側で cacheline 境界へ丸め）
  - INVALIDATE は `CAP_R` 必須、FLUSH/FLUSH_INVALIDATE は `CAP_W` 必須
  - MMIO 等の非通常メモリは `-EINVAL` または `-ENOTSUP`

### Memory Ordering
- ring/payload/fence の可視化は **release/acquire** を規範化する。
- doorbell は通知のみで、可視化は保証しない。

### Reference
- 詳細仕様は `docs/specs/gpu_service_protocol.md` を参照。

## Power Management / ACPI Exposure（Operational v0）
Status: operational (minimal)

### Goals
- ACPI テーブルを **値の列挙のみ** 公開し、電源ポリシは libOS に委譲する。
- suspend/resume を **Orchestrator 主導の協調手順**として成立させる。

### Current Status (2026-01-12)
- BootInfo TLV に `BOOTREC_ACPI_RSDP` / `BOOTREC_ACPI_TABLES` を提供（x86_64）。
- 未提供は未公開扱い（aarch64 等）。
- サスペンド/レジュームは **libOS 主導の協調手順**を設計中（現状は soft suspend レベル）。
- IOMMU を含む closeout は same-run `IommuActivationReceiptV2` と KLog2 の構造化 verifier だけを正とする。旧 serial `kernel-closeout` / `security-ops` alias は fail-closed で拒否する。power/scheduler の診断用 serial gate は `acceptance_eligible=false` であり、IOMMU activation proof に昇格しない。

### Interface (non‑normative)
- BootInfo TLV: `BOOTREC_ACPI_RSDP`（`BootAcpiRsdpV1`）。  
- ACPI table list: `BOOTREC_ACPI_TABLES`（`BootAcpiTableEntryV1[]`）。  
- Power event: power button / sleep / wake は **EventTx + ring** へ集約する案（IRQ 直結は避ける）。
- Suspend/Resume:  
  1) Orchestrator が gate で新規入出力を遮断  
  2) libOS がデバイスを quiesce  
  3) kernel が低電力状態へ遷移  
  4) 復帰後に resume 先へ跳ぶ（`exo_set_resume`/`exo_sched_handoff` と整合）

### Non‑Goals
- カーネル内での電源ポリシ実装（スケジューリングやアプリの優先度制御）。
- 完全な ACPI AML 実行環境のカーネル内実装。

---

# Signal ABI v1（Kagiroi-native）
最終更新: 2026-01-31 (JST)

- `abi::signal::SignalV1` / `SignalSetV1` / `SignalActionV1` / `SigInfoV1` を追加。
- 初期は ProcEvent と組み合わせて userland で配送し、kernel は最小の event 発行に留める。

### Completion observation (ABI minor 0x0019)

公開済み子プロセスのpolicy cleanupは`WAIT_OBSERVE_V1`を使い、クライアントの終了statusを消費しない。
Orchestratorが所有するabort/quarantine対象は従来どおり消費して回収する。
Kernelは同じ終了状態ストアの値を非消費で返すだけであり、cleanup方針や再試行FSMはlibOSに残る。
未対応Kernelでは第3引数が無視され得るため、callerはBootInfoのbit 23を検査し、未対応ならsyscall前に拒否する。
消費待機へのfallback、ENOENTから成功statusの生成、PID世代の省略はしない。
hello-hotloadでは実出力/終了/restore/Diagnostics receiptとfresh ArtifactStream closureを別途必要とする。

### Typed IOMMU resource control (ABI minor 0x001A)

Feature bit24 advertises syscall637 on AArch64. `x0` is the fixed64-byte
`abi::iommu_control::Request` UVA and `x1` the fixed80-byte `Reply` UVA.
Both have explicit version2/size, zero unused fields, and no authority from
scalar PID, domain number or endpoint metadata. Unsupported architectures
do not advertise the bit and do not implement the syscall.

Resource type0x0F is Kernel-minted IOMMU root/endpoint/domain/binding authority.
Generic claim, grant, transfer, drop and mapping reject this class; exact
RES/CapTable ownership and the typed lifecycle authorize its operations.
Root acquisition is restricted to the installed initial bootstrap execution
generation. Metadata query does not grant an endpoint. OPEN_ENDPOINT and
CREATE_DOMAIN publish capabilities; ATTACH publishes a binding only after
the exact hardware completion, DETACH consumes its live binding state, and
RELEASE requires a quiescent object and exact resource retirement.

The Kernel manages protection/resources, while device selection and domain
grouping belong to OrchestratorOS. This initial connection has no service
delegation, user DMA activation or formal release proof. Unknown hardware
outcomes retain authority in quarantine and must not be blindly retried.

### Binding-bound owned-page IOMMU mapping (ABI minor 0x001B)

Optional feature bit25 (`EXO_ABI_FEATURE_IOMMU_PAGE_MAPPING_V2`) is AArch64-only.
The existing syscall637 Request/Reply64/80-byte layout and version2 remain fixed.
MAP_PAGE(8) takes root, attached binding and one resident caller-owned type0 RAM
capability with R/W/M/D. PFN/IOVA derive from that capability; no numeric domain/PFN
or PID-to-domain conversion is accepted. The resulting kind5 mapping control
capability is type0x0F, not a DMA-region grant. It cannot be used by ordinary DMA
consumers or generic grant/drop/map. Existing HardwareEnforced admission is unchanged.
UNMAP_PAGE(9) consumes the mapping identity exactly. Page reuse/parent detach is
blocked until healthy hardware UNMAP completion. RELEASE retires a quiescent mapping.
Unknown MAP leaves an unpublished mapping resource and retains the page/binding;
unknown UNMAP retains the existing mapping. No replay/reset/fallback. Orchestrator
selects the endpoint, allocates/observes scratch RAM with636/CLAIM, maps/unmaps,
retires control resources and revokes RAM through existing501 after exact success.
Fault/negative isolation/activation, service delegation and actual device DMA remain
required before enforcement or product acceptance. All diagnostic runs stay false.

### Target-bound foreign endpoint MMIO (ABI minor 0x001C)

AArch64-only feature bit26 (`EXO_ABI_FEATURE_ENDPOINT_MMIO_V1`) advertises
syscall638. PROJECT(1) uses `(1, ProjectRequest88 UVA, 0)`; UNPROJECT(2) uses
`(2, UnprojectRequest64 UVA, 0)`. Both return status only. Exact current caller
root/endpoint and the borrowed target ENV_ROOT capability authorize mutation;
scalar PID, BAR number, VA and generation are selectors, never authority.
QUERY_SELF(3) uses `(3, 0, Descriptor64 UVA)` and returns only the caller's own
current projection. It grants no token and has no root query shortcut.

PROJECT may add a disjoint Endpoint window to the same exact target lifetime
only when every existing sibling has a complete live registry census, the
same full PID/root/revision/address incarnation, and retained BAR/parent RES
custody. Each leaf ordinal must occur once in its actual projection owner.
Missing, duplicate, foreign-owner, stale, partial or overlapping siblings reject
before mutation. Per-Endpoint ownership, inheritance/CLONE exclusions and
exact-identity UNPROJECT remain unchanged; retiring one sibling does not retire
the other sibling's leaves or pins.

The unreleased minor `0x0023` adds QUERY_TARGET(4) with
`(4, QueryTargetRequest64 UVA, Descriptor64 UVA)`. Its request is
`version:u16, size:u16, flags:u32, iommu_root:CapToken, endpoint:CapToken,
target_root:CapToken, virtual_start:u64`. Flags are zero; virtual_start is an
aligned canonical Device-window selector, not authority. One exact retained
capability batch authenticates the current caller's IOMMU Root/Endpoint and
the borrowed actual target ENV_ROOT. Target writer/MappingLease and Proc
identity pins bind the full target PID, root, revision and address incarnation
through Runtime observation and prepared copyout. The caller output and target
share one actual two-root writer pair, one global MappingLease batch, and both
actual Proc/context pins. Input copy and output prefault precede this pair;
output RAM/provenance/permissions are validated inside it before CAP capture.
Copyout borrows the same owner without a new reader or MappingLease acquisition.
Only a complete live foreign leaf set with the retained actual BAR/parent RES
pin can yield a Descriptor.
Unknown, partial, terminal or mismatched projections cannot yield one. This
read-only operation mints no token, performs no mapping/TLBI and confers no
activation, IRQ or DMA authority. x86_64 remains explicit ENOSYS for syscall638.

The same unreleased minor adds QUERY_SELF_WINDOW(5) as
`(5, exact virtual_start selector, Descriptor64 UVA)`. Zero, unaligned, tagged
or noncanonical window selectors reject before observation. The Kernel derives
the current full PID/root/revision/address incarnation and selects only that
target's complete live projection at the exact start. No Root capability,
scalar target PID, new mapping or holder authority is accepted or returned.
Prepared output/current-caller custody remains through copyout. The immutable
input transport entry must match the actual complete Descriptor before CPU
register use; descriptor/data alone still grants no IRQ/DMA/activation proof.
QUERY_SELF(3) generation selection retains its current CPU/GPU diagnostic
callers. The new window selector has no implicit generation-zero fallback.

The Kernel retains the actual BAR range and parent RES pin in one foreign
projection, separately from target-owned RAM Frame PFN equality/RES census.
Mappings require complete pages within the actual BAR, at most16 pages, Device/NX,
R or RW, and untagged canonical L0=0/L1=12-13 addresses. General RAM usercopy rejects
Device attributes; generic unmap/protect/MapTx/replacement and inheritance reject
the foreign projection before effects. UNPROJECT or exact target teardown must
complete descriptor removal and TLBI before parent RELEASE/BAR restoration.
Missing process status, Arc/Drop and a self descriptor are not terminal proofs.

Device selection, admission, receiver dispatch and cleanup remain in libOS.
CPU register observation is diagnostic only; IRQ, device DMA, isolation,
activation and formal input/GPU/block acceptance require separate evidence.


### Rights-reduced EventTx projection (unreleased minor 0x0024)

Syscall 643 is AArch64-only. X86_64 rejects it with ENOSYS. Its 56-byte
EventTxProjectionRequestV1 accepts only a resident owner-authenticated generic
EventTx source and R-only or W-only target rights. Preview returns a 32-byte
proposal reply with epoch zero; it publishes no holder. Publish authenticates
an actual target ENV_ROOT and reserves an absent-to-present PID-domain slot,
retaining its exact execution-address identity pin through the mutation,
then copies the 32-byte reply before the infallible publication suffix. Output
failure leaves the hidden slot unpublished. Withdraw requires that exact
nonzero publication epoch, token, namespace and domain; a stale epoch cannot
remove a byte-identical newer projection. Feature bit33 remains unadvertised;
bit32, normal input creation and hardware activation gates remain closed.
This mechanism grants no input/power policy, sender trust, hardware activation,
live acceptance or release proof. Parent/child control records and caller
custody are separate required work.

### Authenticated EventTx observation and input lifecycle proposal (minor 0x0025)

AArch64 syscall644 reads one owned EventTxObserveRequestV1 (24 bytes) and
returns EventTxObserveReplyV1 (112 bytes). It accepts a generic full owner
token or its R-only projection, authenticates exact local holder/namespace,
MAC, pinned RES incarnation and actual EventTx operation, and returns the
held CapSlot epoch plus object counters. W-only/protected split R/S tokens
and stale or absent holders are rejected. Field encoding zeros output padding.
The reply is correlation data; libOS supplies retirement/completion policy.
X86_64 returns ENOSYS. Bit34, bit33/32 and input activation remain closed.

Boot record0x0016 InputLifecycleGrantV1 is an immutable 88-byte proposal:
exact grantor/target PID and target namespace, distinct child-W request and
child-R completion EventTx tokens, and the canonical two-input Binding-set
digest. Data does not publish either holder. The namespace-plan digest binds
the whole record, and the receiver matches actual self/Binding projection.
The child requires an authenticated zero-counter baseline before input
preparation, signals only after local queue stop/UNMAP, and permits exit only
after the same source incarnation/epoch returns exactly one parent ACK.
The parent policy model publishes exact target projections and signals ACK
only after successful retirement; actual parent source creation, cleanup
owner integration and hardware/live proof remain incomplete.
