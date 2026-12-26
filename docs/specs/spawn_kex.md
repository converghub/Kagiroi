---
doc_id: SPEC-SPAWN-KEX-V1
type: spec
status: active
owner:
  - orchestrator
  - abi
  - displayos
version: v1.2-producer-isolated-spsc-contract
source_of_truth: docs
applies_to:
  - abi/src/**
  - libraryOS/common/src/**
  - libraryOS/kagiroi_rt/src/**
  - libraryOS/ioos/src/proc/spawn_ring_client.rs
  - libraryOS/displayos/src/orchestrator/spawn.rs
  - libraryOS/linux_compat/src/api.rs
  - libraryOS/orchestratoros/src/**
related_tests:
  - abi/src/log.rs
  - abi/src/spawn.rs
  - libraryOS/displayos/src/orchestrator/spawn.rs
  - libraryOS/orchestratoros/src/spawn_server/**
  - xtask/src/cmd/doc_governance.rs
supersedes:
  - docs/spawn_kex.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# Domain / SpawnRequest / KEX
最終更新: 2026-07-24 (JST)

## 0. この文書の目的と位置づけ
- 起動・隔離・権限付与の **production targetとなる単一の正規形** を定義する（SpawnRequest/KEX/Domain）
- 正規性: 本書は **起動境界の正式仕様** として扱う（`abi::spawn` と同期して運用）

## 1. TL;DR
- 起動入口は **SpawnRequest** に統一し、全入力は Importer で正規化する
- KEX は「実行形式」ではなく **実行 IR**。解析/再配置/解決を起動経路から排除する
- Domain は「隔離単位 + 能力集合 + 例外通知 + 資源契約」の最小構成で固定する

## 2. 先に凍結する境界
- **KernelOps**: 目標では、カーネルは資源の安全な切り出しを受け持ち、抽象（ファイル/ソケット/プロセス）を持たない。いまの差は [全体設計の A1.6.2](../architecture/as-is/architecture.md#a162-いまカーネルにあるもの) に示す。
- **SpawnRequest**: 起動・隔離・権限付与のproduction targetとなる単一の正規形。全入力は Importer で正規化する。
- 以降、コンテナ/ELF/PE/Windows 互換は**別設計ではなく Importer**として扱う。
- local `exo_create_env` fork/exec を別のproduction入口として認めない。残存する
  unconditional-error facade は `fork_local_cow` caller を A4.2 custodyへ切り替えるまでの
  acceptance-ineligible dead endであり、atomic cutoverで削除する。

## 3. Domain（保護ドメイン）と KernelOps
Domain は「隔離単位 + 能力集合 + 例外通知 + 資源契約」。

```
Domain := (AddrSpace, CapTable, EventRings, Budget, EntryPolicy)
```

### 3.1 KernelOps 最小セット（概念）
- Capability: 生成/派生/移譲/回収（revoke or 世代）
- AddrSpace: map/unmap、共有、保護属性
- Page: alloc/free、pin（DMA）
- Thread: create、park/unpark
- EventRing: IRQ/例外を `exo_event` ring へ配送（**upcall しない**）
- IPC: shared-mem + ring + doorbell
- IOQueue: ネット/ブロック/コンソールは「キュー」で渡す

### 3.2 現行 ABI（v0.1、実装済み）
```rust
fn exo_bind_irq(irq: Cap<Irq>, ring_ptr: *mut ExoEvent, ring_len: usize) -> Result;
fn exo_bind_irq2(irq: Cap<Irq>, ring_len: u32, out_uva3: *mut u64) -> Result;
```

### 3.3 vNext の syscall 形（設計凍結用）
```rust
// 例: 型名は概念。実体は capability resID を通じて提供。
fn sys_as_create() -> Cap<AddrSpace>;
fn sys_captable_create(size: u32) -> Cap<CapTable>;
fn sys_domain_create(as: Cap<AddrSpace>, ct: Cap<CapTable>, events: EventRings, budget: Cap<Budget>)
    -> Cap<Domain>;

fn sys_captable_put(ct: Cap<CapTable>, slot: u32, cap: Capability, rights_mask: u64) -> Result;
fn sys_cap_derive(cap: Capability, rights_subset: u64) -> Capability;
fn sys_cap_revoke(cap: Capability) -> Result;

fn sys_page_alloc(count: u32, flags: u32) -> Cap<Page>;
fn sys_as_map(as: Cap<AddrSpace>, vaddr: u64, page: Cap<Page>, perm: u32, opts: u32) -> Result;
fn sys_as_unmap(as: Cap<AddrSpace>, vaddr: u64, len: u64) -> Result;

fn sys_thread_create(domain: Cap<Domain>, entry: u64, stack_top: u64, tls_ptr: u64, flags: u32)
    -> Cap<Thread>;
fn sys_thread_park(key: u64, deadline: u64) -> Result;
fn sys_thread_unpark(key: u64, n: u32) -> Result;
```

### 3.4 現行実装との対応
- canonical payload は `SpawnRequestV3` である。Kernel-local initial-image foundation は
  dynamic create (`SYS_EXO_CREATE_ENV_V3`, 617) と、libOS policy targetをexact
  `BootstrapInitialImageAdmissionV1`へ投影するreserved/bootstrap create
  (`SYS_EXO_CREATE_BOOTSTRAP_INITIAL_IMAGE`, 623) を別contractとして持つ。旧unkeyed
  syscall 607は未割当てである。
  623 の local publication 完了は、別プロセスの lifecycle transport や product messaging
  の完了を意味しない。
- 次の production cutover は generic `execution_lifecycle.v1` と LinuxCompat adapter、
  producer-isolated spawn transport V3、A4.2 clone/thread custody を一貫して接続する。
  `fork_local_cow` の caller が残る unconditional-error create facades は
  `acceptance_eligible=false` であり、A4.2 の atomic cutover まで成功経路や互換 fallback
  として扱わない。
- `SYS_EXO_SET_ENTRY` / `SYS_EXO_GRANT` / `exo_page_map` は上記 KernelOps の
  最小 mechanism として扱う。request/plan policy と cleanup state machine は
  IOOS / OrchestratorOS が所有する。
- IRQ/例外配送は `exo_bind_irq` / `exo_bind_irq2` のイベントリング経路に統一する。
- EventRings は `exo_event` 形式の ring 群（IRQ は `exo_bind_irq/2` で取得）を指す概念であり、レイアウトは `docs/specs/abi.md` を正とする。

## 4. SpawnRequest ABI（Orchestrator 境界）
Importer は**必ず SpawnRequest に正規化**し、Orchestrator が政策（cap/budget/runtime）を決める。
次のV1 layoutはpredecessor field vocabularyの履歴であり、current canonical payloadや
acceptance pathではない。残存bootstrap consumerはreplacement contractへ移行してcaller-zeroに
なったcutoverで削除する。

```rust
#[repr(C)]
pub struct SpawnRequestV1 {
    pub abi_version: u32,
    pub flags: u32,
    pub total_len: u32,          // SpawnRequest 全体（可変長領域含む）の総バイト数
    pub reserved0: u32,
    pub runtime: RuntimeId,          // Native / Linux / Windows / WASI / Custom
    pub image: ImageRef,             // KEX を最優先
    pub argv: AbiSlice<AbiStr>,
    pub env: AbiSlice<AbiStr>,
    pub cwd: AbiStr,
    pub domain: DomainPolicyV1,
    pub caps: CapsPolicyV1,
    pub budget: BudgetSpecV1,
    pub rootfs: RootFsSpecV1,
    pub mounts: AbiSlice<MountSpecV1>,
    pub integrity: IntegritySpecV1,
    pub sandbox: SandboxSpecV1,
    pub namespace_hint: NamespaceId, // 省略可のヒント（policy 側で上書き可）
}
```

### 4.1 SpawnRequestV3（現行 canonical payload）
RootFS/Mount に加えて runtime profile、Wayland、DBus、portal、IME、package reference を
typed policy input として運ぶ。V1/V2 は履歴上の predecessor schema であり、現行の
product acceptance path ではない。

```rust
#[repr(C)]
pub struct SpawnRequestV3 {
    pub abi_version: u32,
    pub flags: u32,
    pub total_len: u32,
    pub reserved0: u32,
    pub runtime: RuntimeId,
    pub image: ImageRef,
    pub argv: AbiSlice<AbiStr>,
    pub env: AbiSlice<AbiStr>,
    pub cwd: AbiStr,
    pub domain: DomainPolicyV1,
    pub caps: CapsPolicyV1,
    pub budget: BudgetSpecV1,
    pub rootfs: RootFsSpecV2,
    pub mounts: AbiSlice<MountSpecV2>,
    pub integrity: IntegritySpecV1,
    pub sandbox: SandboxSpecV1,
    pub namespace_hint: NamespaceId,
    pub reserved1: u32,
    pub runtime_profile: AppRuntimeProfile,
    pub wayland: WaylandSessionSpec,
    pub dbus: DbusPolicySpec,
    pub portal: PortalPolicySpec,
    pub ime: ImePolicySpec,
    pub package_ref: AppPackageRef,
}

#[repr(C)]
pub struct RootFsSpecV2 {
    pub kind: RootFsKind,
    pub flags: u32,        // MOUNT_FLAG_* のみ許可
    pub source: AbiStr,    // kind=PATH のとき有効
    pub options: AbiStr,   // 追加オプション（カンマ区切り）
}

#[repr(C)]
pub struct MountSpecV2 {
    pub kind: MountKind,
    pub flags: u32,        // MOUNT_FLAG_* のみ許可
    pub source: AbiStr,
    pub target: AbiStr,
    pub fstype: AbiStr,
    pub options: AbiStr,   // 追加オプション（カンマ区切り）
}
```
- `flags` は `MOUNT_FLAG_RO/NOEXEC/NOSUID/NODEV/RELATIME` のみ許可。未知フラグは **fail-closed**。
- `RootFsKind=PATH` / `MountKind=BIND|TMPFS|PROC` をサポート。未知 kind は reject。
- `options` は importer が未対応オプションを**透過**するための文字列（空文字列可）。

### 4.2 設計の要点
- **image.kind=KEX を最優先**。ELF/PE は Importer が KEX へ変換するのが原則。
- production target は `SpawnRequestV3` を exact producer endpoint から受ける一経路である。
  現在残る direct-create facade は A4.2 caller が非ゼロのため未削除だが、
  unconditional-error かつ acceptance-ineligible であり、起動成功の別入口ではない。
- `caps` は KEX の CapabilityManifest と対応し、Orchestrator が最小権限で bind する。

ABI の実装は `abi::spawn` を source-of-truth とし、本書はその設計意図・制約を補足する。

### 4.3 ABI 契約（共通）
- エンディアン: **little-endian**
- アライメント: `repr(C)` の自然アライメント。可変長データは 8 バイト境界に配置する。
- 文字列: UTF-8。`AbiStr` は **base からの offset+len**、終端 NUL は不要。
- 参照寿命: validated `SpawnRequestV3` buffer の **有効期間中のみ**。受け側は必要に応じてコピーする。
- 所有権: すべて caller 所有。callee は借用のみ。
- 安全性: `len==0` の場合は `off` を無視。`off+len` は必ず `total_len` 以内。
- 互換性: 未知の `flags` は **reject**（fail-closed）。未知の `RuntimeId` は拒否。
- UTF-8 検証: **不正 UTF-8 は拒否**（best-effort ではなく fail-closed）。
- 上限: `argv/env/mounts` 件数・総バイト数・1 文字列長は **policy で上限を定義し必ず検証**する。

### 4.4 シリアライズ規約（v1, IPC/共有メモリ前提）
```rust
#[repr(C)]
pub struct AbiStr {
    pub off: u32, // base からの相対オフセット
    pub len: u32,
}

#[repr(C)]
pub struct AbiSlice<T> {
    pub off: u32, // base からの相対オフセット
    pub len: u32, // 要素数
}
```
- base は validated request buffer の先頭アドレスとし、`off` は **0 以上 `total_len` 未満**。
- `AbiSlice<T>` の実データは `off` から `len * size_of::<T>()` の範囲に収まること。
- `total_len` が 0 の場合は不正。Orchestrator は `total_len` と境界条件を必ず検証する。

### 4.5 Domain/Policy 最小形（ABI 方向性）
```rust
#[repr(C)]
pub struct EventRingSpecV1 {
    pub kind: u32,      // 1=RING_V1_PTRLEN, 2=RING_V2_UVA3
    pub flags: u32,
    pub ring_ptr: u64,  // kind=1 のとき有効
    pub ring_len: u32,  // kind=1 のとき有効
    pub reserved0: u32,
    pub uva3: [u64; 3], // kind=2 のとき有効 (state/buffer/doorbell)
}

#[repr(C)]
pub struct EntryPolicyV1 {
    pub kind: u32,  // Native=0, LibOS=1, Server=2
    pub flags: u32, // 予約
}

#[repr(C)]
pub struct DomainPolicyV1 {
    pub entry: EntryPolicyV1,
    pub event_rings: AbiSlice<EventRingSpecV1>,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct BudgetSpecV1 {
    pub cpu_weight: u32,
    pub cpu_max_usec: u32,
    pub mem_bytes: u64,
    pub io_bytes_per_sec: u64,
    pub flags: u32,
    pub reserved: u32,
}
```
- `event_rings` は空でもよい。必要な IRQ ring は起動後に `exo_bind_irq/2` で追加バインドできる。
- **v1 の制約**: `event_rings.len` は **0 または 1**。複数 ring は v2 以降で role/mask を導入して解禁する。
- `EventRingSpecV1.flags` は **role bitmask 予約領域**。v1 では `0` のみ許可（将来拡張のため予約）。
- Abort/PF の配送経路は `docs/specs/abi.md` の `exo_event` 定義に従う。

### 4.6 EntryPolicy と runtime の責務分離
- `runtime`: 互換人格（Linux/Windows/WASI 等）を表す。
- `entry.kind`: Domain の入口形態（単発/常駐/親管理などの運用方針）。

### 4.7 BudgetSpec の意味論（v1）
- `cpu_weight`: **同一 Orchestrator policy realm 内**の相対重み。`0` は既定。
- `cpu_max_usec`: **1 秒あたりの上限**（wall-clock 基準）。`0` は上限なし。
- `mem_bytes`: Domain が確保できる **常駐メモリの上限**（実装は Orchestrator による clamp 可）。
- `io_bytes_per_sec`: I/O の平均上限（libOS 側トークンバケット整形 + kernel 上限柵）。
- `flags`: 例 `INTERACTIVE` などのヒント。未知 flag は v1 では拒否。

### 4.8 SandboxSpec / namespace_hint（実装メモ）
- `sandbox.service_kind` は内部 libOS の分類ヒント（User/Storage/Network/Diagnostics 等）。policy 側が最終決定する。
- `namespace_hint` は任意の namespace 指定ヒント。policy/Orchestrator が必ず上書き可能とする。
  - v0: `root/unbound` は **無視**（既定プランを採用）。
  - v0: `USER` のみ hint を許可し、fs/pid を上書きする（net は既定維持）。
  - v0: 既知 namespace への再入は許可し、未登録でも `100+` の dynamic user namespace 帯域は初回利用を許可する。成功 spawn 後に registry へ記録する。
  - v0: `100` 未満の reserved low ID と範囲外 ID は **fail-closed**（policy deny）。

### 4.9 SpawnRequest transport（V2 implementation milestone / V3 replacement）
- 現在の V2 producer-lane ring は DisplayOS / IOOS が同じ request/response page を
  writable map するため、producer 間の Exokernel isolation を証明できない。
  実装 lineage としてのみ残り、`acceptance_eligible=false`、`release_proof=false` である。
  production の唯一経路とは扱わない。
- req/resp の 2 ring（shared-mem + doorbell）。ABI の正は `abi::spawn`。
- `SpawnRingHeaderV2` は `magic/version/entry_count/entry_stride/head/tail/seq` を持つ。
- `SpawnRingEntryV2` は `status/kind/seq/payload_len` を持ち、payload は entry stride 内に配置。
- Response payload は `SpawnResponseV2`。`status/reason` は fail-closed で扱う。
- response payload は `SpawnResponseV2` ちょうど 1件分を要求し、`req_seq` は元 request をそのまま echo する。サイズ不正や対応不整合は fail-closed。
- DisplayOS は ring full/timeout でも render loop を止めず、local queue で吸収する。
- BootInfo TLV `BOOTREC_SPAWN_RING_CAPS` で req/resp ring の page caps を供給する。
- doorbell: req ring は OrchestratorOS が publish（client はそれを signal）、resp ring は DisplayOS が publish（server はそれを signal）。
- **Phase 2**: spawn ring/telemetry/log/net xchan v1 の共有capは OrchestratorOS が所有・初期化し、DisplayOS は grant 済み cap を map して使用する（`exo_claim` しない）。
- DisplayOS には OrchestratorOS が BootInfoLite を生成し、対象プロセスの `BOOTINFO_UVA` に `exo_memcpy` でコピーする。非サービスは最小 BootInfo（cap 配列空）を供給する。
- split topology の `display.interactive` / `wayland.session` は display bootstrap の alias node として扱い、`display.core` の canonical bootstrap を再利用する。alias node は別サービス spawn を起こさず、先に列挙されても canonical node を block してはならない。

producer-isolated transport V3は
`docs/plans/producer-isolated-spsc-transport-v1.md`の共通mechanism profileを使う。
producerごとに分離したrequest data/tail、request ACK/head/invalidation、
response data/tail、response ACK/head/invalidationの4 regionと2つのEventTx directionを
exact endpoint publicationへ束縛する。type `0x08`は
`PROTECTED_ENDPOINT_RESOURCE_TYPE_V1`であり、immutable registryの
`PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_PROJECTION_V1=1` /
`SpscRegionProjection`と
`PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1=2` /
`ExecutionLifecycleBinding`だけを持つ。旧
`PROTECTED_ENDPOINT_OBJECT_KIND_SPSC_REGION_V1` / `SpscRegion`はaliasではなく
source/schema/parser/fixture/generated-input guardで拒否する。
payloadはPIDやpage番号ではなくopaque nonzero Kernel allocator IDである。generic
`exo_claim` / `exo_grant` / transfer / `SYS_EXO_REVOKE lease_id=0`
（generic drop）/ page-mapはtype `0x08`を拒否し、
kind 1とkind 2を取り違えたtyped operationもmutation-zeroで拒否する。

4 state regionは各1個のkind-1 `SpscRegionProjection`で、underlying PHYS_PAGEのexact
contiguous extentはKernelだけがretainする。target BootInfo/CapTableへpage tokenを
投影せず、各targetには4 region `BootCapRange(count=1)`と2 EventTx
`BootCapRange(count=1)`、計6 CapSlotだけを投影する。各state regionのwriterは
一principalだけで、Kernelはexact target CapSlot projection、protected
object/extent、1 targetあたり1個の4-range/4-span internal Kernel-owned
MappingLease、revoke、generation、EventTx signalだけを強制し、routing policyや
spawn payloadを解釈しない。public PinnedMappingLeaseV1 M0 syscall 605 / feature
bit 11は未実装のため代替にせず、internal typed mapping pathがなければcutoverを
blockedにする。現行same-rights `exo_grant`、shared owner label、KEX manifestは
endpoint authorityにならない。

各regionのretained extentはexact size 64 / align 8の
`ProtectedEndpointContiguousExtentV1`である。offsetは
`version:u16@0=1`、`size:u16@2=64`、`region_role:u16@4`
（`1=RequestData, 2=RequestControl, 3=ResponseData, 4=ResponseControl`）、
`flags:u16@6=0`、`base_pfn:u32@8`、`page_count:u32@12=1..=2048`、
`extent_generation:u64@16`（nonzero/nonwrapping）、
`extent_digest:[u8;32]@24`、`reserved0:[u8;8]@56=0`である。
extent digestはexact ASCII
`kagiroi.protected_endpoint.contiguous_extent.v1\0`、digest/reservedをzeroにした
64-byte descriptor、`page_count`個のordered 24-byte authority tupleをこの順で
SHA-256する。tupleは
`raw_res_id:u32_le || exact_owner_full_pid:u32_le ||
res_generation:u16_le || key_id:u8 || tuple_reserved0:u8=0 || expiry:u32_le ||
incarnation:u64_le`である。`base_pfn`単体をnonzero要求せず、checked
`base_pfn + page_count - 1`と、payloadが`base_pfn+i`のlive PHYS_PAGE ResIDを照合する。
owner/generation/incarnationはlive nonzero、key_id/expiryはexact opaque値でありzeroを
一律拒否しない。overflow、fragmentation、duplicate、order gapはfail-closedである。

BootInfo entryはexact 160 bytesで、両target共通の`endpoint_digest`とtarget-localな
`local_projection_digest`を分離する。common digestは両entry、4つのprotected
extent descriptor、両側MappingLease typed receipt digest、request/response
EventTx typed receipt digest、PID / UVA / generation tupleをbindするため、local
BootInfoだけから再計算できない。各側のexact six-token setはcommon digestではなく
target-local digestだけがbindする。Kernel retained endpoint registryだけがcommon
digestをmint/verifyし、local parserはlocal digestを再計算した上で、exact target
CapSlot/RES generationとtyped Kernel endpoint-verification receiptによってcommon
digestを照合する。peer bytes、BootInfo、copyable digest、receipt単体はauthorityに
ならない。system registryは最大64 endpointだが、1 processへ投影するBootInfo entryは
最大16であり、64-entry payloadを1 processへ投影してはならない。

canonical record名は
`BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1=0x0012`だけであり、短縮名
`BOOTREC_PRODUCER_ISOLATED_SPSC_V1`はalias、parser input、generated nameを含め禁止する。
common digestのcanonical streamは終端NULを含むexact ASCII
`kagiroi.producer_isolated_spsc.endpoint.v1\0`、両digest fieldをzeroにしたexact
160-byte producer entry、同consumer entry、続いて
`tag:u16_le || reserved:u16_le=0 || len:u32_le || payload`のframeである。tag順は4つの
64-byte extent（`0x0001..=0x0004`）、producer/consumer MappingLease typed receipt
digest（各32 bytes、`0x0005..=0x0006`）、request/response EventTx exact
identity/projection typed receipt digest（各32 bytes、`0x0007..=0x0008`）、
producer/consumer full PID、両local UVA、endpoint generationのexact 32-byte tuple
（`0x0009`）で固定する。未固定wireはambient bytesでなくcanonical 32-byte typed
receipt digestをbindする。

local digestのcanonical streamは終端NULを含むexact ASCII
`kagiroi.producer_isolated_spsc.local_projection.v1\0`、common digestをinstalledの
ままlocal digest bytes `120..152`だけzeroにしたexact 160-byte local entry、
request-data / request-control / response-data / response-control /
request-EventTx / response-EventTx順のexact 16-byte CapToken 6個である。

BootInfoはtarget runnable / endpoint `Active`前にcollision-freeなdedicated exact
leaf/page rangeだけをread-only sealする。現行AArch64の2 MiB
`AP_USER_RW` block全体をpermission downgradeして隣接mutable boot dataを巻き込む
実装は禁止する。Kernel publicationは
`Empty -> Reserved -> Projected -> BootInfoSealed -> Active -> Invalidating ->
Retired|Poisoned`のatomic FSMで行い、途中失敗は部分CapSlot/map/BootInfoを公開しない。

BootInfoはprocess-generation construction時に一度だけ書くimmutable initial imageで
あり、runnable targetへendpoint recordをappend/rewriteしない。全participantのfull
PID/root/initial caps、BootInfo storage、object/extent/EventTx/MappingLeaseを
unpublishedでreserveし、両side projectionと全BootInfo sealを完了した後、endpoint
Activeとrunnable/service-generation routeをvisibility-lastでatomic commitする。
required lifecycle peerが既にrunnableならlive mutationをfail-closedにし、libOS
policyがold generationをretainしながらreplacement affected generation(s)を
unpublishedで構築・seal/Active・atomic selectした後だけoldをretireする。

V1 budgetはsystem endpoint 64、region object 256、protected object 257
（`SpscRegionProjection`が256、`ExecutionLifecycleBinding`が1）、
1 endpoint最大2051 pages、active total 4352 pages、
1 region 1 contiguous extent、1 endpoint 4 extents、1 address space最大16 endpoint、
Kernel core metadata 512 KiB、mutation scratch 2 KiBである。CapTable 128は維持し、
16 endpoint x 6 slots = 96にmandatory non-endpoint headroom 32を加える。17個目の
endpoint、または6 free slot未満は状態を変えず`ENOSPC`とする。

canonical feature bitは
`EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1 = 1 << 15`だけである。旧
`EXO_ABI_FEATURE_EXECUTION_LIFECYCLE_V1`はcaller-zero確認後に削除し、aliasや
compatibility constantとして残さない。現行ABI truthは`0x0011`である。この
freezeはbit 15を両archでoffに保ち、
`exo_execution_lifecycle_bind` (625)、
`exo_execution_lifecycle_offer_submit` (626)、
`exo_execution_lifecycle_endpoint_dequeue` (627)、
`exo_execution_lifecycle_endpoint_ack` (628)、
`exo_execution_lifecycle_creator_dequeue` (629)、
`exo_execution_lifecycle_creator_ack` (630)を両archで明示`ENOSYS`にする。
minor `0x0012`は両archのdedicated exact BootInfo read-only seal、retained endpoint
owner、exact target projection、internal four-range MappingLease、EventTx split、
lifecycle small profile、structured roundtrip、caller-zero guard、syscall 608 V2、
production origin `0 -> 1`を同一snapshotで閉じた場合だけbit 15を両archでonにする。

V3 profileの固定値:

```text
direct producers                    DisplayOS, IOOS
slot count per endpoint             1
request data                        0x0080_0000 (8 MiB)
request control                     0x0000_1000
response data                       0x0000_1000
response control                    0x0000_1000
endpoint window                     0x0100_0000 (16 MiB)
producer-local UVA                  0x0000_0003_0400_0000
Orchestrator Display endpoint UVA   0x0000_0003_0400_0000
Orchestrator IOOS endpoint UVA      0x0000_0003_0500_0000
region offsets                      0, 0x0080_0000, 0x0080_1000, 0x0080_2000
```

DiagnosticsOSとdynamic AgentWorkspaceOS creationはIOOS policy経由であり、direct
producer grantを持たない。3つ目のdirect producerは新しいcollision-free
Orchestrator windowをnormative allocationするまで
`producer_isolated_spsc_orchestrator_uva_window_unallocated`でrejectする。

V3は未cutoverである。libOSはold V2 DisplayOS/IOOS/OrchestratorOS generationを
quiesceしてdiagnostic-only / `acceptance_eligible=false`でretainし、別のunpublished
replacement tripleへ両V3 endpointとcomplete immutable BootInfoをprepublish/sealする。
new endpoint Active後にservice-generation routeをatomic switchし、その後だけV2
grant、`BOOTREC_SPAWN_RING_CAPS`、parser/runtimeをrevoke/retireする。失敗時はold
non-acceptance V2またはno V3であり、live BootInfo append、same-generation dual
mapping/parser、cross-generation dual acceptance、revoke-first cutover、
compatibility shim、legacy acceptance fallbackは設けない。詳細profileとnegative
corpusは`docs/plans/spawn-producer-isolated-transport-v3.md`を正とする。

623 bootstrap createはinitial-imageのKernel-local creation/publication foundation、
`execution_lifecycle.v1`は別プロセスへのoffer / run-permit / admitted-receipt transport、
A4.2はclone/thread parent custodyである。共通transport T0-T3の後にlifecycle profileを、
T4でSpawn V3をそれぞれatomic cutoverする。現時点では残存direct-create facadeと
production lifecycle originが閉じていないため、OS-local messagingとfresh backend responseは
未達である。

### 4.10 Cross-namespace / capability spawn（v0 hardening）
- [x] namespace plan の衝突解決（v0: USER hint は fs/pid のみ反映、net は plan 既定を維持）
- [x] capability allowlist の最小セット化（request / manifest 由来の spawn plan を service grant 解決前に whitelist で再検証し fail-closed）
- [x] EventTx/IRQ ring の influence 証明（v0: event_rings は未証明入力として deny）
- [x] BootInfoLite の生成責務と署名（Orchestrator で SHA-256 署名を保持し、cached bytes だけでなく reserved-page write window 自体を map 前照合）
- [x] spawn 時の audit log（whitelist fingerprint / namespace precedence を記録）
- [ ] signal 到達性の閉包計算を Orchestrator 側で直接検証する経路（現在は kernel の grant 検査に依存）

request / manifest 由来の required / optional grant は、service resolver が副作用を
起こす前に既存 whitelist で検証する。§4.9 の Orchestrator-owned service grant は、
その検証後に既存の service-specific resolver が追加する。要求者の `res_id` や
`service_kind` の申告だけを実行先への権限付与の根拠としてはならない。service selection、reserved
bootstrap / dynamic endpoint の admission、Kernel の exact resident capability 認証、
claim ごとの rollback custody を引き続き要求し、共通 whitelist は拡張しない。
request doorbell は Orchestrator が初期化時に保持した token を使用する。公開 ring
header はその mirror であり、欠落・不一致から token を採用・再生成してはならない。
refresh 失敗は既存の transport poison により次の request polling 前に停止し、
同じ transport を自動再初期化しない。V2 の非受入境界と V3 cutover 条件は変わらない。

### 4.11 Tracked spawn stdout-sink binding

proof-bearing な tracked spawn は、子 process の stdout/stderr route を親の
numeric sink id から暗黙継承せず、同じ spawn trace に束縛した strict LogSink
capability を使う。wire ABI の正は `abi::spawn` であり、strict payload は exact
48-byte の次の layout とする。

```c
struct SpawnStdoutSinkBindRequestV2 {
    u32 abi_version;                 // SPAWN_CONTROL_REQUEST_ABI_V1
    u32 op;                          // SPAWN_CTRL_OP_BIND_STDOUT_SINK
    LogSinkCapabilityV1 capability; // 32 bytes
    u64 spawn_trace_id;
}; // exact size: 48 bytes
```

- outer control ABI は `CTL1` / `SPAWN_CONTROL_REQUEST_ABI_V1` のままである。
  V2 は exact payload length と kernel-authenticated `LogSinkCapabilityV1` を必須とする。
  unknown length、invalid capability、zero trace、
  entry の trace と不一致する payload は fail-closed で拒否する。
- binding-required trace namespace は bit 63
  (`SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED = 1 << 63`) を立て、下位 63 bit
  (`SPAWN_TRACE_ID_VALUE_MASK`) を non-zero にする。この trace は stdout-sink
  control と直後の user spawn の双方で exact に一致しなければならない。
- stdout sink bind は 48-byte `SpawnStdoutSinkBindRequestV2` だけを受理する。
  旧 24-byte numeric payload に parser / type alias / compatibility branch は持たず、
  exact-length V2 validator が `InvalidControl` として fail-closed に拒否する。
- DisplayOS は handle を reserve してから一度だけ active にし、同じ trace の
  V2 control と user spawn を一つの ordered pair として enqueue する。OrchestratorOS
  は control sequence が spawn sequence より前で bounded gap 内にある場合だけ pending
  binding を一度 consume し、duplicate、stale、missing、または異なる capability を持つ
  conflicting binding を拒否する。
- tracked response は handle / trace / request sequence に束縛した bounded mailbox で
  一度だけ consume する。duplicate、lost、mailbox overflow、late/conflicting response は
  success へ fallback せず fail-closed に扱う。late `status=OK` PID は cleanup-only 情報で
  あり、transport 自身は kill / wait を行わず、GuestCommand executor が child lineage を
  検証して lifecycle cleanup を所有する。
- OrchestratorOS は process-global route lock の下で `strict bind -> create -> explicit
  serial restore` を実行する。bind または create が失敗しても serial restore を試みる。
  create 後の restore が失敗した場合は生成した child を cleanup し、route を poison
  して後続 create を拒否する。したがって success response は restore 完了後にだけ返る。
- `LogSinkCapabilityV1.token` と MAC は secret-bearing authentication material であり、
  KLog2、serial、host artifact、proof receipt へ記録・複製しない。観測可能にしてよいのは
  sink id、owner PID、generation、binding-required trace、strict flag までとする。
- strict binding と tracked response は local command lineage の mechanism であり、それ
  単体は product acceptance、governed approval、release proof ではない。診断 fallback は
  `acceptance_eligible=false`、`direct_merge=false`、`release_proof=false` を維持する。

## 5. KEX（Kagiroi Executable eXpression）仕様
KEX は「独自実行形式」ではなく **実行 IR**。起動パスから解析/再配置/解決を排除する。

### 5.1 設計原理
- mmap で即実行（固定レイアウト or 低コスト reloc）
- capability manifest 内包（必要権限の宣言）
- content-addressed（同一入力→同一KEX）
- 署名/ハッシュで検証可能

### 5.2 最小ヘッダ・セグメント
```rust
#[repr(C)]
pub struct KexHeaderV1 {
    pub magic: u32,           // 'KEX1'
    pub version: u16,
    pub arch: u16,
    pub flags: u32,
    pub header_len: u32,
    pub entry_vaddr: u64,
    pub initial_stack_size: u32,
    pub reserved0: u32,
    pub tls_desc: KexTlsDesc,
    pub seg_table_off: u32,
    pub seg_count: u16,
    pub reserved1: u16,
    pub import_table_off: u32,
    pub import_count: u16,
    pub reserved2: u16,
    pub cap_manifest_off: u32,
    pub cap_count: u16,
    pub reserved3: u16,
    pub str_table_off: u32,
    pub str_table_len: u32,
    pub hash_desc_off: u32,
    pub sig_off: u32,
    pub sig_len: u32,
}

#[repr(C)]
pub struct KexSegmentDesc {
    pub vaddr: u64,
    pub memsz: u64,
    pub filesz: u64,
    pub fileoff: u64,
    pub perm: u8,      // R/W/X
    pub kind: u8,      // CODE/RODATA/DATA/BSS/TLS
    pub align_log2: u8,
    pub flags: u8,     // shared/COW/hugepage
    pub reserved: u32,
}

#[repr(C)]
pub struct KexCapManifestEntry {
    pub name_off: u32,
    pub type_tag: u32,
    pub rights: u64,
    pub bind: KexCapBindKind,
    pub policy: KexCapPolicy,
    pub flags: u16,
    pub reserved: u32,
}
```

### 5.2.1 Capability Manifest（v0 運用）
- `bind`: `0=REQUIRED`, `1=OPTIONAL`。その他は **fail-closed**。
- `policy`: `0=STRICT` のみ許可（v0）。その他は **fail-closed**。
- `flags/reserved`: v0 では 0 のみ許可（**fail-closed**）。
- `name_off`: `str_table` 内の NUL 終端 UTF-8 を参照。範囲外や不正 UTF-8 は拒否。
- `type_tag`: 0 もしくは `res_id.type` と一致すること（不一致は拒否）。
- `rights`: `allowlist` の上限を超える要求は拒否。`0` は不正。

`type_tag=0`はv1 KEX manifestではwildcardである一方、ResID type `0x0`は
PHYS_PAGEである。この曖昧性のため、producer-isolated SPSCのprotected-region /
EventTx publicationはKEX manifest entryをauthorityとして使わない。BootInfo
`BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1=0x0012`のactual ResID type/object kind、
exact rights、target CapSlot、endpoint generationとdual digestだけをcorrelationし、
利用時のauthorityはresident target CapSlot/RES generation、retained endpoint owner、
Kernel-owned MappingLeaseを毎回照合して成立させる。KEX wire fieldを追加しないため
`KEX_VERSION_V1`は変更しない。

**name 解決（v0）**
- Orchestrator は **allowlist**（`spawn_policy`）から `name` を `res_id/domain/max_rights` に解決する。
- v0 の既定 allowlist は `serial` / `com1` のみ（`IO_PORT 0x3f8`）。
- name が allowlist に存在しない場合、**REQUIRED は拒否 / OPTIONAL は無視**。
- manifest に基づく capability claim / grant 計画は、**KEX integrity 検証成功後にのみ**実行する。未検証 metadata は capability graph に影響させない。

### 5.2.2 Initial stack layout（Linux ELF 起動）

- KEX の `initial_stack_size`（bytes）は Orchestrator の `kex_stack_pages` で page 数へ切り上げ、flavor 既定値（`default_stack_pages_for_flavor`: Network 1024、その他の service と user は 256 page）を下限とする。`0` は既定値を使う。
- Linux ELF の起動 stack は IOOS の `LinuxStackLayout`（`libraryOS/ioos/src/elf/stack_layout.rs`）が checked・immutable な top/start/end として表し、caller が選んだ page 数を正確に map する。Orchestrator の V1/V2 ELF caller（`request_v1.rs` / `request_v2_inner.rs`）は `default_stack_pages_for_flavor` の値を渡す。
- 配置: aarch64 は既存 Linux stack UVA（top `0x0000_0003_7FFF_EFF0`、end `0x0000_0003_8000_0000`）、他 arch は caller の top を 16 byte align して使う。end は top を含む page の先頭 + 2 page であり、initial SP の上の page も page budget に含む。page 数 0、start が先頭 page 未満、overflow/underflow は mapping 前に拒否する。
- argc/argv/env/auxv の initial image は `contains_image` で `[start, top)` 内に限定する。
- `map_linux_stack` は start から end まで全 page を R/W で map し、最初の失敗で停止して creating-owner abort へ返す（retry なし）。entry 設定・enrollment・runqueue publication は全 mapping と initial image copy の成功後に限る。
- 小さい prefix だけを map して残りを demand-zero に任せる grow-down reservation は持たない。Kernel 変更、guard 緩和、隠れた demand fallback、permission 追加は行わない。Linux rlimit/grow-down 互換全体は本契約の範囲外とする。

### 5.3 KEX ABI 契約
- エンディアン: **little-endian**
- 文字列: `str_table` 内 UTF-8（NUL 終端）。
- `fileoff`/`filesz` はファイル境界内、`memsz` は 0 以上。`filesz <= memsz`。
- `seg_table`/`cap_manifest`/`import_table` は 8 バイト境界に配置する。
- `header_len <= min(off群)`。各テーブル領域は **非重複**、かつ `*_off` は昇順を要求する。
- `flags` と `reserved*` は v1 では 0 のみ許可。未知値は fail-closed。
- v1 loader は import table 未対応のため、`import_table_off==0 && import_count==0` を要求する。
- `str_table` は `[str_table_off, str_table_off + str_table_len)`。範囲外参照は不正。
- `seg_table` は vaddr 昇順・非重複。`align_log2 < 64` かつ page size 以上を要求する。current loader は start/end page を floor/ceil で確保し、payload は exact `vaddr` へ copy するため、reject 条件は canonical range/sort/order 整合であり、`vaddr` の page alignment や `fileoff` の `1 << align_log2` congruence は要求しない。
- `vaddr` は canonical-low 範囲のみ許可（kernel 領域は拒否）。
- `fileoff + filesz <= file_size` を必ず検証（オーバーフローを含む）。
- `perm` は R/W/X のみ許可し、未知 bit や未知 `kind` は fail-closed。segment の `flags/reserved` と hash descriptor の `flags` は v1 では 0 のみ許可する。

### 5.4 ハッシュ/署名記述（v1）
```rust
#[repr(C)]
pub struct KexHashDescV1 {
    pub alg: u16,      // SHA256=1, SHA512=2 ...
    pub flags: u16,    // 予約
    pub digest_off: u32,
    pub digest_len: u32,
}
```
- `hash_desc_off == 0` の場合は integrity 未指定。
- `sig_off`/`sig_len` は署名バイト列（署名対象は **`[..sig_off]` の KEX 本体全体**）。
- `cap_manifest` / `str_table` を含む table 領域全体は hash/署名記述の前に配置する。loadable segment の file range は table/hash/signature 領域と重なってはならない。
- `hash_desc_off` は payload/table 領域の直後に置く。`digest_off == hash_desc_off + sizeof(KexHashDescV1)`、署名ありの場合は `sig_off == digest_end` を要求し、途中欠落や trailing garbage を許容しない。hash-only / no-signature KEX でも trailing garbage は拒否する。
- CAS の正規形は「署名バイトを除いた KEX 本体」を対象とする（同一実体の hash を安定化）。
- v1 実装では **SHA-256 (alg=1)** を用い、`IntegrityPolicy=REQUIRE_HASH` 時に loader が検証する。

### 5.5 実行セマンティクス（概要）
```rust
fn load_kex(req: &SpawnRequestV3) -> Result<()> {
    let hdr = parse_kex(req.image)?;
    verify_integrity(&hdr, &req.integrity)?;

    let domain = create_domain(req.domain, req.budget)?;
    let caps = bind_caps(&req.caps, &hdr)?;

    for seg in hdr.segments() {
        let pages = map_segment(seg)?;
        as_map(domain.aspace, seg.vaddr, pages, seg.perm, seg.flags)?;
    }

    setup_stack_tls(&domain, &hdr, req.argv, req.env)?;
    jump(domain, hdr.entry_vaddr)
}
```

### 5.6 再配置ポリシ
- Phase 1: **固定 Vaddr / 再配置なし**（最短・高速）
- Phase 2: ASLR 必要時のみ base-reloc を許可
- それでも起動経路を汚すなら **変換時に複数ベースを事前生成**する

## 6. 変換パイプライン（Importer）
**Importer は入力→SpawnRequest の正規化のみ担当**。
- `oci_importer`: OCI bundle/config → RootFsSpecV2/MountSpecV2/Env → SpawnRequestV3（実装済み）
- `elf_importer`: ELF → KEX → SpawnRequest（実装済み: User + ELF は Orchestrator で first-run 変換し、CAS 再利用）
- `pe_importer`:  PE/COFF → (KEX) → SpawnRequest（未実装。v0 は User + PE を fail-closed で reject）
- `native_importer`: KEX → SpawnRequest（実装済み・ほぼ identity）

### 6.1 KEX 生成は二段階
- build-time: コンテナ生成時に KEX を作り、キャッシュ層として保存
- first-run: 初回実行時に変換し CAS へ保存、2回目以降は KEX 直起動
  - v0 実装: User + ELF のみ対象。CAS backend は `KAGIROI_KEX_CAS_BACKEND=rootfs|tmpfs`（既定 `rootfs`）。
  - CAS key は入力 ELF の SHA-256。生成 KEX は hash_desc を内包し、`load_kex(REQUIRE_HASH)` で検証する。
  - host 側の `xtask build-all` は current head の `.kex` と `cas/<sha256>.kex` の一致を `verify_kex_output_cas(...)` で確認し、不一致時は build cache を fail-closed で無効化する。

### 6.2 キャッシュキー（毒の排除）
```rust
K = H(image_bytes || importer_version || target_arch || page_size || base_policy || runtime_id)
```

### 6.3 loader execution matrix（2026-03-13 固定）
| 入力 | importer | 正規化後 | 現行ステータス | fail-closed 条件 |
| --- | --- | --- | --- | --- |
| KEX | `native_importer` | SpawnRequest + KEX | 実装済み | hash/integrity 不一致 |
| ELF | `elf_importer` | KEX -> SpawnRequest | 実装済み（User + ELF first-run/CAS） | importer 失敗 / CAS 不整合 / integrity 不一致 |
| PE/COFF | `pe_importer` | 将来 KEX -> SpawnRequest | 未実装 | v0 は `User + PE` を reject |

| 実行形態 | 現行責務 | 現行ステータス | 将来段階 |
| --- | --- | --- | --- |
| fixed-vaddr KEX | loader | 実装済み | 維持 |
| PIE / RELRO | importer + loader | docs freeze 済み、実装は後段 | ELF mainline へ段階導入 |
| TLS | loader + personality runtime | docs freeze 済み、実装は後段 | Linux/Windows runtime 別に導入 |
| dynamic link / import resolve | personality userland | docs freeze 済み、実装は後段 | ELF DSO / PE import table |

- importer は「入力を SpawnRequest の正規形へ寄せる」責務だけを持ち、kernel に format-specific policy を持ち込まない。
- `User + PE` は `pe_importer` 完了まで fail-closed を維持する。残存 direct-load code は
  diagnostic predecessor (`acceptance_eligible=false`) であり、互換 success pathにしない。
- `ImageKind::OCI` の hash-required postureは **entry image だけでなく importer が解決した canonical bundle** に bind する。
  - canonical digest は `image_bytes + argv + env + cwd + rootfs_path + rootfs_flags + mounts` を含む。
  - `root.path` と bind mount `source` の絶対パスは reject し、OCI path 解決は caller namespace で行う。
  - v3 package lane は `package_ref.ref_name` を authoritative ref とし、caller が pin した ref と importer が解決した bundle が一致しない場合は fail-closed にする。

## 7. Windows 互換を人格 libOS として成立させる戦略
### 7.1 レーン1（短期成果）
- LinuxLibOS を先に安定化
- その上で Wine 互換系の導入で「動く数」を確保

### 7.2 レーン2（本命）
- WindowsLibOS を独立実装（Kernel は Windows を知らない）
- 主要責務: PE ローダ / TEB/PEB/TLS/SEH / HANDLE テーブル
- HANDLE → (cap, rights, type_tag) への射影を厳密化

### 7.3 PE→KEX
- PE importer と PE→KEX 変換が未実装の間は fail-closed に拒否する
- 有効化前に PE→KEX、integrity、CapabilityManifest binding を同じ typed pipelineへ実装する

## 8. DisplayOS（可視化の自由度）
- DisplayOS は **特権コンポジタ Domain** として起動し、GPU/表示/入力 capability を保持。
- アプリは SurfaceCap（または DisplayServerCap）だけを受け取り、GPU 資源には触れない。
- SpawnRequest の差分は主に `caps_policy` と `runtime` のみ。

詳細は `docs/architecture/as-is/ui_display.md` を参照。

## 9. 実装チェックリスト（2026-02-07 時点）
- [x] SpawnRequest ABI を abi crate に定義（`repr(C)` + validation）
- [x] Orchestrator が canonical `SpawnRequestV3` payload を受理し、caps/budget/runtime を確定
- [x] Importer（OCI）で `SpawnRequestV3` 正規化
- [x] ABI minor `0x0011`で
  `PROTECTED_ENDPOINT_RESOURCE_TYPE_V1=0x08` のexact
  `SpscRegionProjection` / `ExecutionLifecycleBinding` kind、stale-name guard、
  exact 160-byte dual-digest BootInfo wire、rights/budget/layoutをfeature offで凍結
- [ ] 6 target CapSlot、Kernel-retained contiguous extent、4-region runtime、
  replacement-generation BootInfo read-only sealを実装
- [ ] DisplayOS/IOOS/OrchestratorOS replacement generationsへ全V3 endpointを
  pre-runnable publish/sealし、visibility-last atomic service-generation cutover後に
  V2 combined ringとdirect-create facadeを削除
- [x] Importer（ELF → KEX → SpawnRequest）専用経路（User + ELF first-run/CAS）
- [ ] Importer（PE → KEX → SpawnRequest）専用経路
- [x] KEX ローダ（固定 Vaddr, reloc なし）
- [x] KEX 生成（ELF → KEX）と CAS キャッシュ（User + ELF）
- [ ] KEX 生成（PE → KEX）
- [x] KEX integrity 検証（hash）と capability manifest bind
- [ ] KEX integrity 検証（signature）
- [ ] 残存 ELF/PE direct-load predecessor を caller-zero後に削除し、Importer→KEXへ一本化
  - 現在の direct-load code は diagnostic-only (`acceptance_eligible=false`)。User + PE は fail-closed。
