---
doc_id: PLAN-AUTOGENESIS-V3-PINNED-MAPPING-LEASE-V1
type: plan
status: active
title: PinnedMappingLeaseV1 Implementation Plan
owner:
  - architecture
  - kernel
  - abi
  - displayos
  - proof
version: v1
source_of_truth: docs/plans/autogenesis/v3/pinned_mapping_lease_v1.md
applies_to:
  - abi/src/version.rs
  - abi/src/syscall.rs
  - abi/src/klog2.rs
  - kernel/src/memory/**
  - kernel/src/proc/arch/**
  - libraryOS/common/src/**
  - libraryOS/displayos/src/trace/klog2/**
related_tests:
  - abi/src/version.rs
  - kernel/src/memory/arch/x86_64/maptx.rs
  - kernel/src/memory/arch/aarch64.rs
  - libraryOS/displayos/tests/artifact_stream_control_page_producer_tests.rs
supersedes: []
validated_at:
  commit: pending-pinned-mapping-lease-v1
  ci_job: pending-brokered-mapping-lease-gates
replaced_by: null
generated_from: architecture-review-ArtifactStreamControlPageV1
release_proof: false
acceptance_eligible: false
direct_merge: false
---

# PinnedMappingLeaseV1 Implementation Plan

## Current Implementation State (2026-07-12)

- H0 protection core is implemented feature-off: per-page backing ownership,
  transactional mutation/teardown, retiring spans, and exact invalidation witness retention.
- The original H1 retirement design sealed a bounded consumer set before invalidation and enforced
  `InvalidationPending -> Published -> AwaitingConsumerAcks -> FullyAcked -> Reclaimable`.
  It required acknowledgment from every registered consumer before releasing pinned PFNs.
  It rejected partial, unknown, stale, out-of-order, missing, wrong-digest and conflicting duplicate ACKs.
  No consumer registered, so the retirement code was removed. A leased root still cannot be detached.
- `MappingLeaseBound` / `MappingLeaseInvalidated` have stable lossless KLog2 IDs and fixed wire
  encoding. DisplayOS emits only a one-shot projection of its validated Kernel syscall receipt;
  the producer and actor remain DisplayOS, so this is not Kernel authority or strict acceptance.
- The independent resident evidence lane and host-ACK return syscalls are not connected yet.
  Therefore feature bit 11 stays off on every arch and host control-page evidence remains
  `acceptance_eligible=false`, `direct_merge=false`, and `release_proof=false`.

## Objective

`ArtifactStreamControlPageV1` が公開する physical span を、libOS の一度限りの
PTE 観測や固定値 `mapping_epoch` ではなく、Kernel が所有する protection / mapping
freshness mechanism へ束縛する。

最初の milestone は、DisplayOS の同一 address-space にある frozen chunk、record
ring、ACK ring、control page の静的範囲を安全に公開するためのものとする。この時点で
`artifact_stream_static_span_ready=true` を主張してよいが、x86_64 parity、全 mutation
経路、stress / lifecycle closeout が終わるまでは
`generic_mapping_lease_complete=false`、`release_proof=false` を維持する。

## Exokernel Boundary

Kernel が持つのは次の最小 mechanism だけである。

- 現在の address-space と page-table root の lifetime identity。
- 指定された mapped range の present / permission / physical span 観測。
- bind と mapping mutation exclusion の atomicity。
- lease 中の重複 mapping mutation の拒否。
- owner address-space teardown 時の cleanup と structured invalidation。

ArtifactStream、DisplayOS、KLog2、presentable-surface、retry、hotload、acceptance、release の policy は
Kernel に入れない。receipt は resource fact であり、それ単体では ArtifactStream の
completeness、semantic success、release proof、authorization を与えない。

## Contract Invariants

1. lease は syscall caller の現在の address-space だけを対象とし、cross-process bind は
   V1 では提供しない。
2. request の range は page-aligned、nonzero、checked-add 可能、昇順、非重複でなければ
   ならない。
3. Kernel は同一 address-space mutation lock の中で全 page を検証し、ordered physical
   spans を構築し、lease table へ登録してから lock を解放する。
4. live lease と交差する map / unmap / remap / permission change / COW / reclaim は、同じ
   lock の中で mutation 前に拒否する。非交差 mutation は許可する。
5. 同じ `client_request_id` と完全一致する request は同じ receipt を返す。request id が
   同じで内容が異なる場合、および異なる request id の range overlap は fail-closed に
   拒否する。
6. `lease_id`、`address_space_incarnation`、`mapping_epoch` はすべて nonzero とし、checked
   monotonic allocation を使う。wrap 時は再利用せず `ERANGE` で停止する。
7. V1 に explicit revoke / unseal は置かない。terminal は owner address-space teardown
   のみとし、cleanup 前に teardown invalidation event を生成する。
8. safe-copy、span capacity、page walk、lease-table insert のいずれかが失敗した場合、
   新規 lease を残さない。完全一致する再送の出力失敗は、既に公開済みの lease を取り消さない。

## ABI Contract

実装時に次を同じ milestone で更新する。

| Item | V1 value |
| --- | --- |
| ABI minor | `EXO_ABI_MINOR = 0x000E` |
| Feature | `EXO_ABI_FEATURE_PINNED_MAPPING_LEASE_V1 = 1 << 11` |
| Syscall | `SYS_EXO_MAPPING_LEASE_BIND = 605` |
| ABI module | `abi/src/mapping_lease.rs` |
| Syscall shape | `(req_ptr, req_len, receipt_ptr, receipt_len, spans_ptr, span_capacity)` |

feature bit は、その arch の全 V1 mutation-path tests が通るまで公開しない。ABI/types と
dispatch を先に追加しても、未対応 arch は bit off + `ENOSYS` とする。unknown bit を無視
できるため major bump は不要である。

```rust
#[repr(C)]
pub struct MappingLeaseBindRequestV1 {
    pub version: u16,
    pub header_len: u16,
    pub flags: u32, // V1 は 0 のみ
    pub range_count: u32,
    pub reserved0: u32,
    pub client_request_id: u64,
    pub expected_address_space_incarnation: u64, // 0 は初回 bind
}

#[repr(C)]
pub struct MappingLeaseRangeV1 {
    pub start_va: u64,
    pub byte_len: u64,
    pub required_perms: u32, // READ=1, WRITE=2, EXEC=4
    pub reserved0: u32,
}

#[repr(C)]
pub struct MappingLeaseReceiptV1 {
    pub version: u16,
    pub size: u16,
    pub flags: u32,
    pub lease_id: u64,
    pub client_request_id: u64,
    pub address_space_incarnation: u64,
    pub mapping_epoch: u64,
    pub range_count: u32,
    pub page_count: u32,
    pub span_count: u32,
    pub required_span_count: u32,
    pub reserved0: u64,
}

#[repr(C)]
pub struct MappingLeasePhysicalSpanV1 {
    pub range_index: u32,
    pub first_page_index: u32,
    pub physical_base: u64,
    pub page_count: u32,
    pub actual_perms: u32,
}
```

V1 は `MAX_RANGES=16`、`MAX_PAGES=4096`、`MAX_SPANS=4096` で resource use を
bounded にする。span は `range_index`、`first_page_index` 順で、物理連続かつ permission
が同じ page だけを結合する。output capacity 不足時は lease を作らず、zero
`lease_id` / `mapping_epoch` と `required_span_count` を返して `ENOMEM` とする。

error mapping は既存 errno に限定する。

- `EINVAL`: version / size / flags / ordering / alignment / limit 違反。
- `EFAULT`: safe-copy 失敗または present page 欠落。
- `EACCES`: required permission 不足。
- `EAGAIN`: expected incarnation 不一致。
- `EBUSY`: overlap、mutation in progress、address-space dying。
- `ENOMEM`: bounded table または output span capacity 不足。
- `ERANGE`: VA、page count、ID、epoch overflow。
- `ENOSYS`: feature 未実装 arch。

`MappingLeaseInvalidatedV1` は KLog2 structured event として
`lease_id`、incarnation、epoch、range count、reason を持つ。V1 reason は
`owner_teardown`、`address_space_replaced`、`kernel_invariant_failure` に限定し、policy
reason を追加しない。

## Kernel Design

### Architecture-neutral module

`kernel/src/memory/mapping_lease.rs` を唯一の authoritative registry とする。

- `AddressSpaceLeaseState`: root identity、incarnation、next epoch、member PIDs、state
  (`Live | Dying`)、lease entries、mutation mutex。
- `MappingLeaseEntry`: canonical request、lease id、epoch、physical spans。
- `AddressSpaceMutationGuard`: bind scan と全 mapping mutation が共有する guard。

lock order は `address-space mutation lock -> ProcMem/VMA lock -> page-table/frame allocator`
に固定する。MapTx の verify と apply は一つの mutation guard 内で行い、verify/apply 間の
TOCTOU を残さない。output safe-copy が失敗した場合は同じ guard 内で新規 entry を削除
してから返す。

### Current sys605 copyout boundary (2026-09-09)

`sys_exo_mapping_lease_bind` は request usercopy が要求する既存の execution/root identity を
使い、呼出し中に member を再登録・prune しない。`prepare_mapping_lease_output` は receipt
と spans の独立した範囲を prefault してから、一回の execution reader → MappingLease
lifecycle/registry → Proc page-table pin で保持する。離れた範囲の間の未使用領域を走査せず、
TBI を除去した後に重なる二つの出力は `EINVAL` とする。capacity 0 は receipt だけを準備する。

`AddressSpaceMutationGuard::bind_and_publish` は既に保持する registry を使い、root が一致する
PID にだけ bind する。production `bind_publication` core と output adapter は、span copy →
receipt copy の間も同じ custody を保持する。no-fault copy は lock を再取得せず、失敗時は
新規 entry を同じ guard 内で rollback する。容量不足は lease id/epoch 0 と required count を
書き、現在の incarnation を保持する。部分出力は成功 receipt ではなく、呼出し側は syscall
error を必ず確認する。既存 request の再送失敗では既存 lease を残す。

Host harness は同じ production registry、publication core、output adapter、copy loop を実行する。
page-table/execution pin、prefault と物理アドレス変換は注入した host leaf であり、実 guest や
OS-backed custody の証明ではない。feature bit 11 は無効のままで、trap は引き続き `ENOSYS`。
resident origin/invalidation/host ACK と全 mutation-path closure は未達である。この内部修正だけで
surface-capture、StorageOS queue 接続、release acceptance を成立させない。上記 ABI table の 0x000E は
当初導入時の値であり、現在の version authority は `abi/src/version.rs` とする。

### Address-space lifecycle

- `kernel/src/proc/arch/{x86_64,aarch64}.rs::set_cr3` で root membership を登録する。
- 同じ root を共有する thread / process alias は同じ incarnation を参照する。
- root が変わる場合は旧 membership を detach してから、新しい globally monotonic
  incarnation を割り当てる。
- `release_inner` / `release_light` / bootstrap failure は page-table reclaim より前に
  detach する。最後の member の teardown は state を `Dying` にし、新規 bind を拒否し、
  invalidation を発行して全 lease を消去してから page table を解放する。
- CR3 / TTBR0 physical root や PID slot が再利用されても、以前の incarnation / epoch /
  lease id を再利用しない。

### Architecture adapters

- x86_64 adapter（未作成）: current PML4 を mutation guard に束縛し、
  4 KiB PTE と permission を列挙する。
- `kernel/src/arch/aarch64/paging/mapping_lease.rs`: current TTBR0 と low/userhi12/userhi13
  table を同じ guard に束縛して列挙する。
- huge page / block mapping は正確な 4 KiB page index と physical span へ展開するか、
  V1 で未対応なら bind 前に `EINVAL` で拒否する。黙って先頭PAだけを公開しない。
- x86 の旧 `SEAL_TABLE` と aarch64 の `va_seal_current` stub は、第二の authority として
  残さない。既存 caller は authoritative registry へ移すか、完全に削除する。

## Mutation-path Coverage Matrix

feature bit を arch ごとに有効化する前に、下表の入口とleaf mutationの両方を同じ
`AddressSpaceMutationGuard`へ接続する。

| Mutation class | x86_64 path | aarch64 path | Required behavior |
| --- | --- | --- | --- |
| root install / release | `kernel/src/proc/arch/x86_64.rs::{set_cr3,release_inner}` | `kernel/src/proc/arch/aarch64.rs::{set_cr3,release_inner}` | incarnation attach/detach、final teardown cleanup |
| MapTx / commit(MapTx) | `kernel/src/arch/x86_64/syscall/handlers/{ptcommit_irq,iommu_commit}.rs`; `kernel/src/memory/arch/x86_64/maptx.rs` | `kernel/src/arch/aarch64/syscall/trap_entry.rs`; `kernel/src/memory/arch/aarch64.rs::maptx` | verify+apply atomic、overlapは`Sealed` |
| mmap / munmap / brk / unregister | `kernel/src/memory/proc_mem.rs`; `kernel/src/memory/arch/x86_64.rs` | `kernel/src/memory/proc_mem.rs`; `kernel/src/memory/arch/aarch64.rs` | MAP_FIXED、shrink、rollback unmapを含めmutation前拒否 |
| page-map / map-caps | `kernel/src/exo/arch/x86_64.rs::exo_page_map_at`; `handlers/mmap_mapcaps.rs` | `kernel/src/arch/aarch64/syscall/{wait_memcpy_reclaim,entry_resume_alloc_handoff}.rs` | direct mappingも同じoverlap checkを通す |
| alloc-and-map / rootless | `handlers/wait_kill_alloc.rs`; `register_rootless_mapping` | `entry_resume_alloc_handoff.rs`; `register_rootless_mapping` | rootless windowを例外にしない |
| clone / shared address-space / COW | arch process clone と ProcMem clone paths | `kernel/src/memory/arch/aarch64.rs` の shared-owner / clone paths | shared rootは同一incarnation、new root/COWはoverlap拒否または新incarnation |
| reclaim / swap / page-fault remap | `kernel/src/memory/arch/x86_64/reclaim.rs` と page-fault mapping leaf | `kernel/src/memory/arch/aarch64.rs::reclaim` と page-fault mapping leaf | leased PFNをfree/remapしない。未実装経路もnegative testで固定 |
| teardown / failed spawn | ProcMem teardown、process handoff、kill paths | ProcMem teardown、thread/group exit、failed clone paths | cleanupはpage freeより先、root reuseはnew incarnation |

Linux compatibility や service-specific callerが最終的に上記leafを通ることを call-site
auditで確認する。直接PTEを書き換えるbypassが1つでも残る arch は feature bitを公開しない。

## DisplayOS Integration

1. `libraryOS/common/src/mapping_lease.rs` にfeature query、request canonicalization、syscall
   wrapper、receipt/span validationを置く。
2. DisplayOS は frozen chunks、record ring、ACK ring、control page を一つのbatch requestで
   bindする。全rangeは同一incarnation・単一lease・単一epochとなる。
3. `ArtifactStreamControlPageV1` は `lease_id`、`address_space_incarnation`、64-bit
   `mapping_epoch`、canonical receipt/span digestをstatic bindingへ含める。zero、truncation、
   digest mismatchを拒否する。
4. producer generation とhost bindingは backend generation、source generation、lease
   tuple、static digestを同時にbindする。
5. feature missing、bind failure、span mismatch、teardown/restartを、
   `mapping_lease_unavailable` / `mapping_lease_invalidated` のtyped blocked artifactとして
   閉じる。raw PTE query、serial locator、RemoteOps dumpへacceptance fallbackしない。
6. 同一address-space hotloadは同じ `client_request_id` のexact replayで同じreceiptを使う。
   address-space交換時は新incarnation/epochだけを許可し、hostの旧PA bindingを破棄する。

## Milestones

### M0: ABI and contract reservation

- ABI types、syscall 605、minor 0x000E、bit 11、docs/specを追加する。
- 両arch dispatchはbit off + `ENOSYS`から開始する。
- struct layout、unknown flag、overflow、feature/syscall parity testsをgreenにする。

Exit: ABI reservation complete。mapping protectionやArtifactStream closureは未主張。

### M1: AArch64 ArtifactStream static-span closure

- authoritative registry、atomic guard、AArch64 walker、表のAArch64 mutation paths、teardown
  cleanupを実装する。
- AArch64 negative matrixが全てgreenになった後だけAArch64 feature bitを有効化する。
- DisplayOSをbatch leaseへ移し、旧PTE-only bindingをacceptance pathから削除する。
- component artifactは `artifact_stream_static_span_ready=true`、
  `generic_mapping_lease_complete=false`、`x86_parity=false`、`release_proof=false` とする。

Exit: current AArch64 ArtifactStream静的spanはlease-backed。generic project closeoutではない。

### M1A: independent invalidation evidence and ACK barrier

M1 の feature bit を有効化する前に、teardown 対象 DisplayOS の leased ring とは独立した
resident evidence consumer を実装する。DisplayOS が自分で `MappingLeaseBoundV1` を KLog2
へ投影することは、kernel syscall receipt を観測した証跡にはなるが Kernel authority や
host delivery ACK にはならない。その projection 単体を primary acceptance へ昇格しない。

Kernel registry の retirement FSM は次に固定する。

```text
Bound
  -> InvalidationPending
  -> Published(event_digest, consumer_set_digest)
  -> AwaitingConsumerAcks
  -> FullyAcked
  -> Reclaimable
```

consumer callback の成功は `Published` までとし、pinned span を解放しない。required
consumer set は invalidation 開始前に bounded / immutable に seal する。各 ACK は
`lease_id`、incarnation、mapping epoch、invalidation sequence、consumer id/generation、
context/authority/resource/backing-ownership digest、event digest、artifact chunk sequence、
payload digest、host commit sequence を束縛する。unknown consumer、stale generation、wrong
tuple/digest、conflicting duplicate は fail-closed に拒否し、exact duplicate だけを
idempotent に受け入れる。

invalidation transport は teardown 対象 address-space の ring に置かない。Kernel-owned
lossless lane または別 address-space の resident evidence consumer が durable publish し、
host `ArtifactAck` の digest-bound receipt が Kernel へ戻った後だけ `FullyAcked` へ進む。
event loss、sequence gap、consumer-set mutation、ACK 欠落では root と pinned spans を保持し、
strict verifier を invalid にする。

M1A exit:

- `MappingLeaseBound` / `MappingLeaseInvalidated` / `MappingLeaseConsumerAcked` /
  `MappingLeaseConsumerAckRejected` が lossless KLog2 schema として存在する。
- independent resident lane と host-ACK return path が same generation / same authority に
  束縛される。
- 2 consumer partial ACK、unknown/stale/wrong digest、reorder/gap/loss、duplicate conflict、
  DisplayOS self-ACK、backend generation rollover の negative matrix が green である。
- それまでは AArch64 を含む全 arch で feature bit 11 を off にし、host control-page reader は
  `acceptance_eligible=false` / `release_proof=false` を維持する。

### M2: x86_64 parity and legacy seal removal

- x86 walker、全x86 mutation paths、teardown cleanupを実装する。
- 旧overlap-is-success seal、saturating range、raw-CR3-only identityを削除する。
- x86 negative matrixがgreenになった後だけx86 feature bitを有効化する。

Exit: arch parity complete。ただしstress / lifecycle / performance closeoutは未完。

### M3: Generic closeout

- clone/shared-root、COW、reclaim、root reuse、table exhaustion、concurrent mutation stressを
  両archで閉じる。
- 1000 publish/readで追加PTE walkがゼロ、hot pathの追加hash/bindが1回であることを計測する。
- docs/spec、boundary manifest、runbook、strict negative corpusを同期する。

Exit: `generic_mapping_lease_complete=true` を主張可能。product release proofはなお別gate。

## Executable Verification Plan

実装 milestone ごとにbroker越しで次を実行する。

```bash
scripts/kagiroi_build_broker.sh --scope mapping-lease-abi -- cargo test --package abi mapping_lease -- --nocapture
scripts/kagiroi_build_broker.sh --scope mapping-lease-kernel -- cargo run --package xtask -- test
scripts/kagiroi_build_broker.sh --scope dev-cycle --timeout-secs 900 -- cargo run --package xtask -- dev --changed --artifact-dir out/reactor/development-cycle-v1
```

必要な executable tests:

- ABI size/alignment、minor/feature/syscall parity、reserved/unknown field rejection。
- positive multi-range bindとordered physical spans。
- zero/misaligned/overflow/non-present/permission不足/capacity不足のside-effect-free拒否。
- exact replay idempotency、same-id conflict、partial overlap拒否、adjacent range許可。
- MapTx verify/apply race、direct mmap/munmap/map-caps/rootless overlap拒否。
- clone/shared root/new root、COW、reclaim、page-fault remapのnegative tests。
- teardown cleanup、PID/CR3/TTBR0 root reuse時のnew incarnation/epoch。
- table/ID/epoch exhaustionのfail-closed。
- aarch64/x86 parityとfeature bit off archの`ENOSYS`。
- featureなしではcontrol pageをpublishしないこと。
- hotload same-AS receipt再利用、new-AS旧PA拒否、1000 publishで追加PTE walkゼロ。
- diagnostic serial/host stdout/RemoteOps fallbackがacceptance verdictを変えないこと。

## Artifacts And Proof Boundary

component evidence root:

```text
out/review/pinned-mapping-lease-v1/abi-contract.json
out/review/pinned-mapping-lease-v1/mutation-coverage-aarch64.json
out/review/pinned-mapping-lease-v1/mutation-coverage-x86_64.json
out/review/pinned-mapping-lease-v1/lifecycle-negative-corpus.json
out/review/pinned-mapping-lease-v1/performance-report.json
out/reactor/artifact-stream-control-page/mapping-lease-binding.json
```

各artifactはsource/backend/run identity、arch、feature word、lease tuple、range/span digest、
test matrix、completeness/invalidation、`release_proof=false`を持つ。screen、serial、host-only
scan、Codex self-report、control page単体はrelease proofにならない。product releaseはfreshな
governed inputsを用いる`release verify --strict`でのみ閉じる。

## Rollout And Rollback

1. ABI/types/dispatchをbit offでlandする。
2. AArch64 M1を同一milestone commitでkernel + DisplayOS + testsまでlandし、green後にbitを
   有効化する。
3. x86 M2も同じ順で有効化する。archごとに未対応状態を明示できる。
4. control-page layout変更はproducer/host readerを同一commitで更新し、旧layoutを
   acceptance互換として残さない。

rollback anchorは各milestone commitとimmutable failed-run artifactsとする。structured
regressionを確認した場合だけ`git revert`を使う。rollback後はfeature bitをoffにし、
DisplayOSをtyped-blockedにする。旧PTE cache、固定epoch、serial locator、timeout survivalを
primary pathへ戻すことはrollbackではなく禁止されたlegacy acceptanceである。
