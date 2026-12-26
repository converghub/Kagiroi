---
doc_id: PLAN-VIRTIO-GPU-ENDPOINT-EXECUTION-V1
type: plan
status: active
owner:
  - architecture
  - orchestratoros
  - displayos
  - kernel
  - abi
version: 2026-10-01
source_of_truth: docs
applies_to:
  - xtask/src/qemu/gdb_capture.rs
  - xtask/src/qemu/run_parts/aarch64_runner.rs
  - xtask/src/cmd/run_parts/prelude_args.rs
  - libraryOS/displayos/src/runtime/progress.rs
  - libraryOS/kagiroi_rt/src/wait.rs
  - kernel/src/sched/timer_wake_core.rs
  - kernel/src/sched/waitset.rs
  - kernel/src/sched/arch/aarch64.rs
  - kernel/src/sched/arch/aarch64/run_queue_core.rs
  - xtask/src/qemu/run_parts/gpu_failure_snapshot.rs
  - abi/src/gpu_progress.rs
  - abi/src/gpu_arm.rs
  - libraryOS/orchestratoros/src/spawn_server/gpu_armed.rs
  - libraryOS/displayos/src/orchestrator/gpu_observation_channel.rs
  - abi/src/gpu_parent_state.rs
  - libraryOS/orchestratoros/src/spawn_server/gpu_progress.rs
  - xtask/src/qemu/run_parts/gpu_probe_dispatch.rs
  - xtask/src/cmd/klog2/gpu_probe.rs
  - xtask/src/cmd/initial_export/stream/gpu_window.rs
  - libraryOS/displayos/src/runtime/tasks/gpu_probe.rs
  - libraryOS/displayos/src/runtime/tasks/gpu_probe/guest.rs
  - libraryOS/displayos/src/runtime/tasks/gpu_probe/parent_state.rs
  - libraryOS/displayos/src/orchestrator/spawn.rs
  - abi/src/klog2.rs
  - apps/virtio_gpu_probe/src/main.rs
  - apps/virtio_gpu_probe/src/command.rs
  - apps/virtio_gpu_probe/src/scanout.rs
  - apps/virtio_gpu_probe/src/cursor.rs
  - apps/virtio_gpu_probe/src/negative.rs
  - apps/virtio_gpu_probe/src/stage_wait.rs
  - apps/virtio_gpu_probe/Cargo.toml
  - libraryOS/common/src/virtio/gpu_probe.rs
  - libraryOS/common/src/virtio/gpu_probe/completion.rs
  - libraryOS/common/src/virtio/gpu_probe/scanout.rs
  - libraryOS/common/src/virtio/gpu_probe/observation.rs
  - libraryOS/orchestratoros/src/spawn_server/gpu_guard.rs
  - libraryOS/orchestratoros/src/spawn_server/gpu_fault.rs
  - libraryOS/common/src/virtio/gpu_probe/stage.rs
  - abi/src/iommu_probe.rs
  - abi/src/iommu_control.rs
  - kernel/src/iommu/**
  - kernel/src/memory/physical_access.rs
  - kernel/src/memory/physical_access_core.rs
  - kernel/src/memory/arch/aarch64.rs
  - kernel/src/arch/aarch64/paging.rs
  - kernel/linker-aarch64.ld
  - kernel/src/arch/aarch64/paging/kernel_alias_core.rs
  - xtask/src/cmd/aarch64_kernel_alias.rs
  - kernel/src/memory/arch/aarch64_physical_fence.rs
  - kernel/src/memory/ram_resource.rs
  - kernel/src/protected_endpoint/initial_export/runtime.rs
  - kernel/src/arch/aarch64/pci.rs
  - libraryOS/orchestratoros/src/spawn_server/**
  - libraryOS/displayos/src/drivers/virtio/gpu/**
related_tests:
  - kernel/src/sched/execution_user_access_core.rs
  - kernel/src/sched/execution_user_access_aarch64.rs
  - kernel/src/sched/mod.rs
  - kernel/src/memory/arch/aarch64_physical_fence.rs
  - xtask/src/qemu/gdb_capture.rs
  - libraryOS/displayos/tests/wayland_dbus_activation_policy_tests.rs
  - libraryOS/kagiroi_rt/src/wait.rs
  - xtask/src/qemu/run_parts/gpu_failure_snapshot.rs
  - abi/src/gpu_progress.rs
  - abi/src/gpu_parent_state.rs
  - libraryOS/orchestratoros/src/spawn_server/gpu_progress.rs
  - xtask/src/qemu/run_parts/gpu_probe_dispatch.rs
  - xtask/src/cmd/klog2/gpu_probe.rs
  - xtask/src/cmd/initial_export/stream/gpu_window.rs
  - libraryOS/displayos/tests/gpu_controlq_runtime_contract.rs
  - libraryOS/orchestratoros/src/spawn_server/gpu_endpoint/retirement.rs
  - apps/virtio_gpu_probe/src/stage_wait.rs
  - libraryOS/common/src/virtio/gpu_probe/stage.rs
  - libraryOS/orchestratoros/src/spawn_server/gpu_stage.rs
  - libraryOS/common/src/virtio/gpu_probe/control.rs
  - libraryOS/orchestratoros/src/spawn_server/gpu_endpoint/probe.rs
  - apps/virtio_gpu_probe/src/driver.rs
  - libraryOS/common/src/virtio/gpu_probe.rs
  - libraryOS/orchestratoros/src/spawn_server/gpu_endpoint.rs
  - libraryOS/orchestratoros/src/spawn_server/gpu_config.rs
  - abi/src/iommu_probe.rs
  - kernel/src/memory/arch/aarch64_record.rs
  - kernel/src/arch/aarch64/pci_controller_core.rs
  - kernel/src/cap/table.rs
  - abi/src/iommu_control.rs
  - libraryOS/orchestratoros/src/spawn_server/gpu_ram.rs
  - kernel/src/memory/physical_access_core.rs
  - kernel/src/iommu/virtio_fault.rs
  - xtask/src/cmd/boundary_policy.rs
  - kernel/src/arch/aarch64/paging/kernel_alias_core.rs
  - xtask/src/cmd/aarch64_kernel_alias.rs
  - kernel/src/memory/ram_resource.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: local-broker-verification-pending
replaced_by: null
generated_from: null
acceptance_eligible: false
release_proof: false
direct_merge: false
---
# 実endpointを使うvirtio-gpu実行子

MMIO修正をa1d777444、有限inventory更新を22ca809deに保存した。
capture-05で明示UNPROJECT、known parent RELEASE/PCI restore readback、receiver
exit0と同run ACKを確認した。失敗cycleは保全し、補完gateの成功と区別する。
required descendant-contained boundaryは対応実行基盤がなくpreexec blockedのまま。
固定surface-capture/hello-hotload、親A–G/GT1、Lean holdとunknown再送禁止を維持する。

## 選定と範囲

読み取り専用のレビューで、親がIOMMUとRAMを保持しactual GPU子へ
CPU executionだけを投影する案を選んだ。root/endpoint/domain/binding tokenは親に保持し、
子への新しい汎用DriverContext権限は初回sliceに入れない。デバイス選択、queue protocol、
描画、再試行判断とUI stateはlibOS/serviceに置く。Kernelは既存resource/identity/custodyと
必要なbounded PCI config read、binding付きbulk DMA、BME保護機構だけを扱う。

現行PROJECTは同じownerへの投影を拒否する。parent内self-map例外を足さない。
親所有RAMはactual ProcCapと既存map_pageにより子へ投影する。Frame MAC/RES/PFN一致、
target root pin、MappingLease/censusを維持し、実childで確認するまで能力成立と言わない。

## 現在の欠落

- DMA登録は先にHardwareEnforcedを要求し、その後domain_identity=NoneでNoBinding。
  数値domainを埋めるだけ、global ready flag、boot roleのrelabelでは解消しない。
- 初期Orchestrator identityとowned capに限定された637のguardは維持する。
  actual bindingを保持する最大16384pages/単一CapTable/hidden output/page-pin custodyを
  接続し、約900 framebuffer pagesを1 run/1 mapping ownerにする。object/journal上限を
  大量のMAP_PAGEや入力制限の単純緩和で回避しない。
- GPUは実inventoryのvendor1af4/device1050を選ぶ。旧CPU probeの1052は流用しない。
  modern common/notify/ISR/device offsetsは実assigned PCI configをlibOSが解釈し、
  exact BAR projection内に制限する。KernelへGPU protocolの解釈を追加しない。
- production activationとendpoint BME enable/disable/readbackが未接続。
  actual binding/MAP/UNMAP/negative fault/isolation/journal/backend identityを結ぶ。
  activationが不足ならqueue publication前にtyped blockedにする。
- 現GPU command集合は2Dのみ、cursor queueなし。surface uploadは
  MappingLeaseReceiptRequiredでblocked。first scanoutだけでGPU合成完了にしない。

## 縦接続の順序

1. exact parent root→実GPU endpoint/domain/binding→owned RAM確保。
2. actual child ProcCapへDevice/NX RW BARと未DMA登録のRW+D RAMを投影した後、
   親でbinding付きbulk DMA登録・activationを行う。既存の汎用Frame共有条件を使い、
   固定service PID例外に依存しない。immutable execution descriptorを
   child incarnation/projection generation/UVA/IOVA/modern windowsへ束縛する。
   descriptorの数値・digestは観測でありIOMMU authorityではない。
3. 子の実GET_DISPLAY_INFO/CREATE_2D/ATTACH_BACKING/SET_SCANOUT/TRANSFER/FLUSHを
   used head/length/queue generation/fenceと結び、異なるdamageを2回presentする。
4. Display pixel/damage IPC、実cursor queue、GPU layer compositionのbackendを接続する。
5. device quiescence→BME停止/readback→known UNMAP→binding/domain退役→MMIOの
   known descriptor/TLBI terminal→parent BAR restoreを閉じる。

## 外部substrateとproof境界

2026-10-01の既存capability CLIはHomebrew QEMU11.1.1にvirtio-gpu2Dはあるが
virgl/venus/rutabaga/gfxstream/gl transportがないと報告した。
reason=QEMU_VULKAN_TRANSPORT_UNAVAILABLE。これはhost read-only diagnosticで、
guest renderingや実GPU合成の証拠ではない。2D/resource custodyの実装は継続できるが、
GPU layer compositionには実backendの供給とsame-run guest runtime証跡が必要。
新しい権限・資格情報、費用、削除や配布が必要なら具体的な必要操作を先に報告する。

effect_class=reversible_local_source_and_owned_guest_diagnostic、authorization_mode=explicit_user_goal。
rollback anchor=22ca809de、一次回帰を確認した場合だけgit revert。
positive=queue2pages+実寸framebuffer/実completion/2damage/known退役。
negative=wrong child/token/binding、非連続/重複/foreign RAM、overflow、activation missing、
stale completion。unknown MAP/queue/UNMAP/resetはRAM/binding/projectionを保持し、効果再送しない。
KLog2＋同run artifact/digest/ACK/cursor/loss/invalidationで回収する。
serial、host-only report、screenshot、CPU direct framebufferをacceptanceへ昇格しない。
Kernel/ABI/boot/shared変更はhotload対象外。fast feedback→局所test→必要gate→review→commit。

## PCI configの明示read契約

レビューと[Virtio1.2 §4.1.4.9](https://docs.oasis-open.org/virtio/virtio/v1.2/virtio-v1.2.html)で、
PCI_CFGのpci_cfg_data読取りがBAR accessへ転送され、ISR等を指せばread-clearを起こすことを
確認した。未実行の256byte一括snapshot案を削除し、owned root/endpointに対する
aligned offset0..252の単一DWORD readへ限定する。返答はoffset・endpoint/resource/
generationへ束縛し、tokenを発行しない。Kernelはcapability typeを解釈しない。
libOSがstandard headerとcapability chainを辿り、必要なCommon/Notify/ISR/Deviceの
宣言metadataだけ読み、PCI_CFG payloadは読み飛ばす。APIを副作用ゼロsnapshotとは呼ばない。
read後のcopyout invariant lossはfail-stopとし、unknown readを再送しない。
read-clear Fakeで未指定offsetが実際に読まれないことを確認する。

## activation前の一括RAM mapping

DMA公開まで一度に接続すると、generic dropが保持するCAP guardとRuntimeの再captureが
衝突し、既存DMA quarantineの再sealからunknown UNMAPを再送できてしまう。
ソースのレビューで、まず既存IOMMU Mapping ownerで一括runを閉じる
段階化を選んだ。Kernel sourceの64 route/256 object/128 control capの上限から、
900 framebuffer pagesをMAP_PAGEへ分割するlibOS側だけの実装では成立しない。
上限を緩めず、policy-freeな既存MAP機構のbounded runを追加する。

Contract: ABI minor0x001E、AArch64 feature28、syscall639のMapRunRequestV2(56bytes)。
MapRunReplyV2(104bytes)は実mappingのIOVA/page count/generationと実commandのbackend
incarnation、既存control capを返す。numeric fieldsは観測でありDMA authorityではない。
root/bindingの実capと1..16384個のcaller-owned RAM capを受ける。全入力copyの後、
prepared outputをzeroし、専用captureでroot/binding/全RAMを一度のCAP/RES batchへ束縛する。
汎用3入力captureは不変。連続PFN・RWMD・全範囲のreserved overlapを検証し、
Mapping RES incarnationをgenerationとして1 run/1 object/1 command/1 routeへ接続する。
全allocationとhidden output予約をhardware前に完了する。

State before: actual bindingはあるがbulk callerなし。Missing transition: owned RAM run→
binding-bound exact hardware MAP→Mapping control cap(type0xF/RW)。全RAMとcomplete binding
identity/pinはknown UNMAPまで保持する。mapping中のDETACH/RELEASEをhardware前に拒否する。
unknown MAPはcap未公開/quarantine、unknown UNMAPは全pins保持/Runtime invalidationとし、
同generationの再送は拒否する。release後もtransportのgeneration high-waterを下げない。

このrunはpreactivation mapping controlだけである。DMA cap、HardwareEnforced、BME、
GPU queue公開は未成立。activationのpositive MAP/UNMAP・negative fault/isolationが閉じた後、
検証runをknown UNMAP→RELEASEし、fresh DmaRegistrationで同RAMを新generationへ登録する。
既存mappingのadoptや数値domain/ready flagでの昇格は追加しない。

Tests: 2/900/16384 pagesのexact一回MAP/UNMAP、wrong/foreign/stale cap、duplicate/
noncontiguous/oversize、途中だけのreserved overlap、mapping中の退役、unknown後no replay。
source/host testsはdiagnosticで、live artifact expectedは同run実binding/MAP/UNMAPのKLog2
＋専用artifact/digest/ACK/cursor。GPU consumer接続時にstructured event/decoderを追加してから
実guestを起動する。未生成eventやhost fixtureをlive成立として扱わない。
Completeness: exact mapping identityと全pinsのknown retirement。Invalidation: 不明なhardware
結果、binding/世代/descriptor drift、loss。legacy/fallback excluded: DMA旧boot role/global ready。
Evidence rootは上記GPU root、rollback anchor=3b01674b7、権限・memory/preference mutationなし。

旧MAP_PAGEには現行caller libraryOS/orchestratoros/src/iommu_bootstrap.rs:71が存在する。
その一回のinput scratch MAP/UNMAP診断はacceptance_eligible=falseで保持する。
GPU runは639だけを使い、旧8へfallbackしない。bootstrap callerを639へ移行し、
scratchのexact退役・負例を確認した時点で旧MAP_PAGE/feature25を削除する。

## 親RAM supplierの接続準備

gpu_ramはactual ProcCapを借りてRW・NXのCPU projectionを行い、その後639へ渡す。
Shared unmapped RAM modeにより親所有・RWMD・非transferableを保持する。
allocation前にglobal owner/全receipt/result/pin-input vectorの領域を用意し、global/inner
lockをsyscall越しに保持しない。AlreadyOwnedByCallerのexact observationを全ページ分
確認し、全CPU projectionが揃うまでMAPを発行しない。requestのcap配列は保持ownerの
固定heapに置き、MAP中の再allocation・変更を許さない。
部分claim/CPU projection、MAP error、malformed successはRetainedへ移し、raw結果と
返答を保持して同generationの再割当・再送を止める。

このsupplierは既存allocatorの1..4096page上限に従い、900page framebufferを扱える。
1run16384pageのKernel上限をallocatorへの暗黙な上限緩和には使わない。
GPU KEX admission callerとsame-run liveは未接続。persistent ownerには退役を付与せず、
今後のknown child CPU terminal/UNMAPまで保持する。activation/BME待ちをRAM準備greenで
閉じない。modern BAR coverageはoffset/lengthからpage境界へ丸め、16page上限・alignment・
overflowを確認し、Kernelのactual BAR authority検証へ渡すdata planだけを返す。
testsは2/900/4096pagesの順序・全保持・lock解放と各部分失敗no replay、BAR4page coverage。
hotload/liveはこの未接続admissionを実能力として扱わず、source feedback/host testsで確認する。

## 承認済diagnostic DMA probe

2026-10-02のユーザー「仕様案を承認します」により、DMA_PROBE_PROPOSAL.mdの
backend別証拠契約と所有QEMU guest限定DiagnosticDmaProbeWindowV1を承認された。
host権限・credentials・費用・公開・push/merge/release/CIの許可は追加されない。
通常DMA公開は実MAP/UNMAP・正常DMA・exact fault・guard不変・known closeの
same-run KLog2/artifact/ACKがそろうまでDisabledを保つ。物理table読出しを実施したとは
主張せず、ACK route modelは別fieldへ置く。

実装順はphysical no-execute fence→actual root/binding/mappings/guard Framesを捕捉する
one-shot probe owner→期待fault分類→限定BME write/readback→libOS GPU command→
known quiescence/BME-off/UNMAP/CPU退役とする。prepare前からある実行可能aliasと、
map/mprotect/clone/COW/direct/unpublished publicationをfenceで拒否する。
Root/DriverContext例外、数値でのbinding構築、fault ignore flag、失敗時再送を追加しない。
faultのendpoint/address/reason/backend incarnation/ordinalを事前固定し、期待一件のみを
診断観測へ移す。未報告READ/WRITE方向はunknownのまま保持する。
duplicate/window外/欠落/lossは従来どおりinvalidateする。
BME-offだけでin-flight終端を主張せず、unknownでは全RAM/binding/projection/fenceを保持する。
承認は実装・live証跡ではない。release_proof=false/direct_merge=falseを維持する。

### 物理実行権限の保護機構

MAP_RUN ownerは通常DMA registryに登録されないため、libOS側のNX指定だけでは
他rootのmprotect/clone/direct publicationを排除できない。Kernelへ置くのは物理範囲の
実行権限公開との排他とactual PTE/Frame所有物の照合であり、GPU protocolや再試行policyを含めない。
4K/2M exact writerはgeneration permitの有無によらず共通physical registryを通る。
normal/unpublished stageは最初のL3/leaf store前に実行権限のcapacity/nonceを予約し、
normal transactionはrollback先も予約する。writerは同じ予約を再利用し、NX/unmapは
追加allocation/nonceを必要としない。unknownでは候補と以前のpublished行を保持する。
hidden commit後はpersistent published行がselector公開前から保護を継続する。

raw root退役はexact root generationの固定容量予約を効果前に取る。
actual descriptor切離しとinner-shareable TLBIの私有receiptでだけpublished行を退役し、
allocator/L3 lockを解放してからregistryを更新し、物理ページ返却前に完了する。
prefix cancelはまだdescriptorを書いていないprepared ownerに限定する。
数値root、bool、digest、PID不在やDropだけでknown terminalを作らない。

without-backingのlast-root callerも、complete actual leaf/low-block inventoryを持つ
PreparedPageTableReclaimV1のraw detachへ一本化する。allocator/L3 lock保持中に
generic leaf writerを再取得する二重transactionはcaller移行後に削除した。
InventoriedExactはadditional allocator-return batchがNoneでも2M blockを消去する。
descriptor-cleared rollback modeの全消去済み検査は保持する。
table/BootInfoのreturn予約と、元callerによるowned dataのexact receipt返却・foreign保持を区別する。
rollback anchor=a8a91b331、full inventory/世代不一致のprefix拒否とsuffix lock再取得禁止を回帰で維持する。

user側の実行権限公開の排他だけでは既存Kernel aliasのNX化を証明しない。
9bbca4148時点のlow DRAM先頭1GiBとHHDM DRAM aliasは実行可能だった。
その後のNX sliceではlinkerが示す.text開始から.vectors全体の終端までに重なる
2MiB blockだけ低位EL1実行を許し、HHDM両GiBはWB/Inner属性を保持してNXにする。
最後の実行blockへ混在するrodataもFrame受入から除外し、全dataのNXとは主張しない。
新user rootは恒久Kernel L2を継承する。このtableをuser reclaim対象へ追加しない。
actual二root/pin付きcontextからBootstrap/Proc低位鎖・TTBR1高位鎖・全対象blockの
実PA/cache/PXN/UXNを読む観測adapterを追加した。Frame fence callerは未接続。
Kernel NC writerにも同じpersistent fenceを排他検査し、descriptor/TLBIまで保持する。
将来のconsumerは同じspanのPending fenceを先に保持してから観測し、観測値だけでarmしない。

正規buildは実ELFの全allocated executable section、defined symbolのsection ordinal、
VMA/LMA、実file bytes、PT_LOAD一意性とphysical/BSS overlapを検査する。
extent外sectionや不正ordinal/EOF/overlapはblockし、ELF解釈はxtaskに置く。
host ELF診断とsource reviewはactual PTE/DMA/live受入ではない。
EL1_EXISTING_EXECUTABLE_RAM_ALIASの解消はactual Frame fenceのsame-run Kernel readbackと
ownedguest boot/probeで別に確認し、実施するまでprobe armを禁止する。
host core/production compileはsource診断であり、actual二root scan・Frame pinを持つ
fence owner・限定BME probeのcallerは未接続。fence単体からDMA activationを発行しない。

### Actual Frame fenceの準備と読み取り

N=2 captureはdistinctなactual rootを正規順に並べ、2つのexecution writer、1つの
batch MappingLease、2つのreal Proc address pinを保持する。Frame ownerは実RES dependency
pinとauthority、RAM backing registryのUserData allocation identityからのみ捕捉し、
親PID・incarnation・PFNを束縛する。scalar PFNやauthorityだけで作らない。

Pending row・全Frame pins・root pairは一つのaggregate ownerで保持する。physical mutexを
解放してからKernel aliasを観測し、1回のresident export借用、mapping dependency census、
raw ProcMemの順で走査する。shared root、hidden第三PID、余剰/欠落receipt、actual PA/権限不一致を
拒否する。InitialImageExportは実mapping owner・lease・pin付きcontextを借り、全journal/PTE/
allocationを照合した私有read witnessだけが完全leaf coverageを与える。退役用exclusionや
数値件数だけの減算を使わない。

hidden fork rollbackでは、external Frame census/pinの撤去をactual descriptor rollbackと
TLBI receipt検証の後へ移した。未知結果でcensusを消さず、Pending scanが第三rootを見失わない。
known Pending取消だけがpinsを返す。取消/activation custody lossでは全所有物を保持しfail-stop。
Active候補はregistry phase変更前にpinsを受け取り、Dropはquarantine/retainする。
通常のNX共有を永久に二rootへ制限する契約とは区別する。

private probe resource adapterのprefixを実装した。単一入口はactual N=2 writer/MappingLeaseを
先に捕捉し、Root/binding/owned guard/target-resident ProcCapを一つのexact CAP batchで認証する。
Runtimeはhealthy attached bindingと全保持mapping、guardの全domain IOVA/PA非重複を照合し、
Root/endpoint/domain/binding/mapping/guard/Procの実dependency pinsを一回限りの予約へ保持する。
mappingのpage pinsは集合であり、順序をPFN順と仮定しない。実resource順に並べた借用pinを
照合してから全Frameを捕捉する。解除済みboolやnumeric authority receiptは作らない。

Preparing予約中は通常MAP/UNMAP/DETACH/RELEASEとMMIO PROJECT/UNPROJECTを拒否する。
実Runtime guard、実CAP guardを明示dropした後にprivate memory installを呼び、再取得した
同一Runtime予約へActive fenceを移す。既知のpre-arm memory取消だけが予約を返し、nonceは
再利用しない。owner loss/wrong completion/unknown suffixは依存pinとfenceを保持する。
実Active Frame fenceの借用から、TransportのReady backend incarnation・actual fault cursorへ
private windowを接続した。fresh CAP batchで同じRoot/binding/guard/target ProcCapを再認証する。
scalar PAや解除済みboolではborrowを作れず、実registryのActive phase・全Frame/root pinsを
再照合してから、実queueの次ordinalを固定する。fault queueの原検証を維持し、期待raw fault
一件だけをdiagnostic observationとして扱う。malformed/gap/duplicate/wrong scope/lossは
windowとlaneをinvalidateし、最初のraw evidenceを保持する。validなcoalesced batchは
window外のfaultがあっても全実entryを回収してからinvalidateする。

この入口のpublic syscall/caller、BME、device quiescence/known closeは
まだ未接続であり、通常DMAはDisabledのまま。hardware終端後はroot pinの移行/解放をchild
完全退役より先に閉じ、循環待ちを作らない。実guest/Frame scan/BME/DMA/fault/known closeは
未実行で、local source/testをlive proofへ昇格しない。

known closeの実装は、構造のレビューに従って
最小資源機構へ限定する。fresh N=2 writer/batch→fresh CAP（実Endpoint capを含む）→Runtimeで
同一probeをClosing予約し、実pair member借用によるUNPROJECT/PTE/TLBIの私有CPU receiptを
発行する。実fence/common window/projection/全pins/mapping集合をmove-only Closing ownerへ
移し、Runtimeは同nonceのBusy予約を保持する。Runtime→CAP→pairの順で解放する。

その後Kernelが同じactual common ownerへ固定status=0を一回だけ書き、MMIO順序とbounded
readback、BME-off、assignment一致を確認する。これはVirtio共通transportの資源回収機構であり、
GPU opcode、feature交渉policy、queue設定、retryをKernelへ入れない。PCI guardを解放してから
Runtimeを再取得し、同bindingの全actual mappingのknown UNMAP ACKと実mapped集合の空を
確認する。private terminalは実Active fenceそのものを所有し、Runtime解放後にmemoryで消費する。
fence退役→Frame/root read pins解放→child完全退役の順を守る。unknown Dropはcommon windowを
含む全所有物を保持する。MMIOアクセス自体の停止時間までboundedとは主張しない。

pre-armは同runのexact QEMU iommu_platform=on、actual offered/driver bits、FEATURES_OK、
actual projection target PID/root/inc/revision/generationと同じwriter排他を必要とする。proxyのdriver
feature値だけをauthorityにせず、通常DMA authorityのfakeを追加しない。以上は未実装/未実行の
close契約であり、reviewやterminalを正常DMA/期待fault/GPU合成成功の証明へ昇格しない。

## 2026-10-02: private known-closeのsource接続

上記のclose契約をprivate resource adapterへ接続した。実N=2 writer/batchのmemberを
既存descriptor transactionへ借用し、最終TLBI完了後だけ同じactual projectionに束縛した
非Copy CPU cutover receiptを発行する。fresh root/binding/Endpoint/guard/targetのCAPを
確認し、Runtimeはdescriptor effect前からClosingとなる。全実資源をmove-only ownerへ
移した後も同nonceのBusy tombstoneを残し、通常のUNPROJECT/UNMAP/退役は許可しない。

pre-armから保持したactual common windowが同じassignment Arcであることを確認し、
Kernelはcommon status=0を一度だけ書く。物理counterの100ms絶対deadlineと最大1,000,000
readでreadbackを打ち切り、BME-offとheader/BAR/ROM/command一致を再確認する。
MMIO transaction自体の遅延上限は主張しない。この処理の条件は
[Virtio 1.2 common configurationのreset契約](https://docs.oasis-open.org/virtio/virtio/v1.2/virtio-v1.2.html#x1-940004.1.4.3)
に基づく。GPU protocol、feature negotiation、queue setup、retryはlibOSへ残す。

PCI guard解放後にRuntimeを再取得し、通常CAP経路と同じactual binding/Transport/known-ACK
機構で全mappingをUNMAPする。actual inventoryが空で、同じstop ownerを確認した場合だけ
実Active fenceを所有するhardware terminalを発行する。Runtimeを解放してmemoryがこれを
消費し、same Active registry rowの退役後にFrame/root pins、BAR window、RES pinsを解放する。
memoryだけが構築できるsame nonce/root/binding receiptでBusy tombstoneを消費する。
Pending、異nonce、quarantineはfence解除できず、unknown Dropは全資源を保持する。

Contract: private probe known-close / same actual owner、通常DMA公開なし。
State before: Fenced resource reservationとactual fault window、normal DMAはDisabled。
Missing transition: CPU cutoverからhardware stop/UNMAP/physical fence退役への順序接続。
Structured event added or consumed: actual descriptor/TLBI、private CPU/stop/hardware/fence receipt。
Completeness condition: 全mappingのknown ACK、同bindingのactual mapped集合が空、exact Active row退役。
Invalidation condition: guard/CAP/projection/fence/assignment drift、reset/readback/ACK不明、owner loss。
Legacy/fallback excluded: scalar/digest/bool terminal、ordinary Busy exemption、unknown replay、timeout緩和。
Tests added: Pending/異nonce/quarantineの退役拒否、nonreused nonce、同BAR labelsの別Arc拒否、Closing Busy。
Live artifact expected: same-run BME/DMA/negative faultとknown close。現sliceでは未実行。
Resident session: 未接続。public diagnostic syscall/callerも未接続。
Effect class: reversible local source / authority-free-local-diagnostic。
Authorization mode: user goal / approved diagnostic probe specification。
Rollback anchor: `6c725e409f0f82cf4e7900f83849f91def5ef5d5`。一次回帰確認時にgit revert。
Preference/trust/memory mutation: none。
Negative corpus: wrong actual owner、Pending/Quarantined retirement、Closing normal mutation。
Architecture escalation: 承認済みprivate known-close契約の実装。新しいprotocol/policyをKernelへ追加しない。
acceptance_eligible=false、release_proof=false、direct_merge=false。

## GPU command bufferのterminal前mutationを禁止する

2026-10-02のsource確認で、cmd_*が共有request/responseを書いた後にsubmit側が
前のasync completionを待っていることを確認した。前のdescriptorがまだdevice-ownedの
場合にrequest上書き/response zeroingが先行する。descriptor再使用をbegin側で拒否しても、
書込み済みのDMA bufferは戻せない。範囲はDisplayOS GPU driverのcommand preparation。

Contract: GPU controlq device-owned bufferはsame generation/head/used index/length/fenceの
known terminal確認までCPUが再使用しない。State before: buffer write→async wait→begin。
Missing transition: terminal確認→buffer write→descriptor publication。
全cmd_*は一つのprivate typed preparationへ接続し、既存bounded async completionを
先に閉じ、descriptor reuse/実avail・used index/lifecycleを確認してからrequestを書き、
responseをzeroする。submissionの後段チェックも保持する。
unknown/invalidated/Pending同期owner、index drift、identity欠落ではmutation-zeroとし、
再送・timeout延長・fallback・Kernel変更は追加しない。

Structured event added or consumed: 既存controlqのowned notify/used/terminal transitions。
Completeness condition: 全actual command writerが同じpreparation入口を使用し、host negative
corpusでdevice-owned request/response/descriptorをCPUが上書きしない。
Invalidation condition: lifecycle/avail/used/fence/head/length drift、bounded completion不明。
Legacy/fallback excluded: late reuse check、serial text proof、CPU fallback、fake DMA readiness。
Tests added: actual command preparationのpending/unknown/invalidated/wrong index拒否、known
completion後の再使用、全command writerのbuffer preservation。
Live artifact expected: same-run delayed GPU completionと2 damage/known close。未実行。
Resident session: unavailable。既存fast feedback/hotload/canonical cycleで状態を記録する。
Effect class: reversible local source / authority-free-local-diagnostic。
Authorization mode: continuing approved GPU implementation goal。
Rollback anchor: `11d05ec93`。一次回帰確認時のみgit revert。
Preference/trust/memory mutation: none。
Negative corpus: device-owned write、unknown reuse、index drift、false authority/release promotion。
Architecture escalation: 既存owned queue契約の欠落edgeを修正。新しいprotocol/権限は追加しない。
acceptance_eligible=false、release_proof=false、direct_merge=false。

## 2026-10-02: private diagnostic armのsource接続

known-closeを`ce08c37c4`で保存後、pre-armを同じprivate resource ownerへ接続した。
fresh N=2 writer/batch→Endpointを含む5 CAP→Runtimeで同probe/target/projectionを照合し、
actual backend incarnationと未消費のactual fault cursorを再確認する。実Frame fence、
同じretained common window、actual assignment Arcを借用するsealed authorityからだけ
BME-onの一回のwrite/readbackへ進む。Fenced→Armingをeffect前に固定し、unknown時は
Armingのまま全資源を保持して再送しない。known closeは同じArming/Armed ownerからも
CPU cutover→reset→BME-off→known UNMAP→fence退役を行う。

Kernelはactual common registersのoffered/driver featuresを、二つの実read selectorを
保存・復元して読む。VERSION_1/ACCESS_PLATFORMが両側に存在し、driverがofferedの部分集合、
statusがACKNOWLEDGE/DRIVER/FEATURES_OK/DRIVER_OKの全ビットのみであることを要求する。
config_generation/statusとselectorのreadback driftは拒否する。libOSのfeature negotiationや
GPU queue/opcode/retry policyはKernelへ入れない。普通のDMA authorityはDisabledのままで、
diagnostic arm receiptを正常DMA/GPU/guest実行の証明へ昇格しない。

Contract: actual fenced ownerによるone-attempt diagnostic BME admission。
State before: same reservationのactual common window/fault cursor、BME-off。
Missing transition: actual writer/CAPとcommon feature/status observationからdiagnostic armへの接続。
Structured event added or consumed: private arm record、actual pending cursor、common/status/BME readback。
Completeness condition: actual assignment/window/pair/projection/current cursorと全readbackが一致。
Invalidation condition: missing platform/version bits、unoffered driver bits、bad status、cursor/owner/selector drift。
Legacy/fallback excluded: ordinary DMA boolの偽装、copied scalar authority、unknown replay、driver交渉のKernel化。
Tests added: 全256 status、両platform bitsの提示/受諾欠落、unoffered bit、cursor drift/observed/lostの再使用拒否。
Live artifact expected: exact owned workloadのQEMU iommu_platform=onとsame-run actual feature/BME/DMA/fault/close。
Resident session: public syscall/callerと実guest workloadは未接続。実BME writeも未実行。
Effect class: reversible local source / authority-free-local-diagnostic。
Authorization mode: approved diagnostic probe specification。caller公開前にsame-run host workload custodyを閉じる。
Rollback anchor: `ce08c37c425ccc5db1692180bd4f880430a58503`。一次回帰確認時のみgit revert。
Preference/trust/memory mutation: none。
Negative corpus: missing offer/acceptance/status、unknown or reused cursor、wrong projection/writer/window。
Architecture escalation: 既存承認済みpre-arm契約の接続。通常DMA公開とGPU protocolは本sliceの外。
acceptance_eligible=false、release_proof=false、direct_merge=false。

## CAP主体のpublic診断入口

一点read-only review（out/review/virtio-gpu-endpoint-20261002-public-probe/ARCHITECTURE_REVIEW.json）
でhost同run条件を確認した。Kernelの権限根拠はcurrent initial Orchestrator、fresh actual
CAP/RES/pins、N=2 writer、projection/fence/assignment/fault cursorである。hostの実loaded
owner、run/image/endpointとQEMU iommu_platform=onは必須workload admission/evidence条件として
host側に置き、KernelへJSON/bool/scalar authorityを輸入しない。実ARMのdispatchはこのhost
admissionが成立するまで親adapterが停止する。security設定/永続アクセス/Root委譲は追加しない。

Contract: ABI minor0x001F/feature29/AArch64 syscall640、Request104bytes。
PREPARE/ARM/CLOSEは出力UVAなし・statusのみ。OBSERVEはzero済みprepared output160bytesへ
phase/fault state/nonce/backend/projection/実raw fault/digestを返す。scalarは相関dataだけで、
normal DMAはDisabled、flagsはdiagnostic/not-normal-DMA/not-acceptanceの固定値7。
Root/binding/Endpoint/guard/targetの5 CAPを認証し、dynamic targetのgeneration欠落を拒否する。

PREPAREは実Frame reservation/fence/fault windowまででBMEなし。ARMは同nonceをfresh
N=2 writer/CAPで照合し、既存private一回限りのArming/BME/readbackを呼ぶ。CLOSEも同nonceの
既存CPU cutover/reset/BME-off/UNMAP/fence退役を使用する。新しい効果経路は作らない。
OBSERVEはprepared outputが保持するreaderと競合するwriterを取らずfresh CAPのみで照合する。
Pending/Observed/Invalidatedを区別し、実fault drain後のcopyout invariant lossはfail-stop。
probe不在をCLOSEDへ変換せず、実retirement terminalからのみCLOSED記録を作る。同じCAP
数値のreclaimでも旧authority snapshotと異なればCLOSED観測を拒否する。

State before: private probe caller0、通常DMA Disabled。
Missing transition: fresh actual ownersをstatus-only control/別OBSERVEへ接続する薄いsurface。
Structured event added or consumed: 実reservation/arm/fault window/retirement terminalのsnapshot。
Completeness condition: exact5CAP/nonce/projection/fence/cursor、copyout custody、terminal由来CLOSED。
Invalidation condition: recycled bootstrap/target PID、foreign/stale CAP/nonce、二重ARM、unknown再送。
Legacy/fallback excluded: normal DMA bool、host JSON権威、probe absenceからCLOSED、Pending成功扱い。
Tests added: request/nonce/shape/flags/reserved/dynamic generationの負例、fault snapshot状態。
Live artifact expected: admitted same-run actual non-root GPU/BME/DMA/negative fault/known close。未実行。
Resident session: unavailable。parent ARM caller/admitted host workloadは未接続。
Effect class: reversible local source / authority-free-local-diagnostic。
Authorization mode: approved diagnostic probe specification / continuing GPU goal。
Rollback anchor: fa104389a。一次回帰確認時のみgit revert。
Preference/trust/memory mutation: none。
Negative corpus: wrong/replayed nonce、stale/reclaimed CAP、output-on-mutation、invalidated fault/copyout。
Architecture escalation: 承認済みCAP主体の診断契約。GPU protocolはlibOS、host admissionはhost owner。
acceptance_eligible=false、release_proof=false、direct_merge=false。

## 2026-10-02: 実GPU child admissionとimmutable設定RAM

同じbuildのdistinct `virtio_gpu_probe.kex`だけをstrict sink postureへ加えた。
既存CPU probeの1052/RO grantは変更せず、GPUは実inventoryの1050を一つだけ選ぶ。
実committed ProcCapをscheduler publish前に借り、root/endpoint/domain/bindingを親に保持し、
actual BAR RW Device/NX projection→1024ページowned RAMのchild RW投影→MAP_RUNを接続する。
途中effectの出力は検証前にglobal ownerへ保持し、unknown/partial failureから再入しない。

configはGPU DMA runとは別のSharedDataページ。CAPを含まない160bytesの実行dataを親RW
aliasで初期化・readbackし、親aliasの解除成功後にだけactual ProcCapへRO投影する。
PID/endpoint RES incarnation/range/modern offsets/IOVA/trace/seq/exact image digestを束縛する。
数値・digestはdataでありhost admission、ordinary DMA readiness、BME permissionを作らない。

この導線の一次source調査で、CAP MAP_CAPSがVMAなしのbacking receiptを登録する一方、
munmapがVMA overlapだけをjournalにし、receiptを消してPTEを残す欠落を確認した。
Kernelはprune前のVMA overlapとExternalBorrowed receiptページをunion/dedupして既存の
PTE/physical/provenance preflight、actual descriptor journal、TLBI、RES依存退役へ接続する。
foreign EndpointBar overlapのgeneric拒否とRAM所有権を維持し、高水準GPU policyを入れない。

専用childはRO configと実self QUERYを照合し、actual modern common offered featureを
selector save/restore/readbackとconfig generationで観測する。offsetとVERSION_1/ACCESS_PLATFORM
は[OASIS Virtio 1.2 section4.1.4.3/6.1](https://docs.oasis-open.org/virtio/virtio/v1.2/virtio-v1.2.html)
を参照する。このprefixはqueueをpublish/notifyせず、activation不足をexit6で保持する。
実host loaded owner/run/producer/endpoint/iommu_platform=on admissionはまだ未接続であり、
親にARM dispatchを追加しない。GPU command completion/描画/合成/cursor/damage/closeは未達。

Contract: creator-owned GPU admission/config RAM、generic external RAM munmap journal coverage。
State before: GPU RAM/parser caller0、external CAP aliasのVMA欠落でmunmap journal0。
Missing transition: actual ProcCapへのprojection/config deliveryとprune前のexternal receipt計画。
Structured event added or consumed: self Descriptor/feature readbackの64bytes diagnostic、known munmap status。
Completeness condition: exact-build strict sink、actual ProcCap/5resource owners、known parent alias退役→child RO。
Invalidation condition: stale/foreign PID/endpoint/incarnation、bad config、unknown setup/unmap、二重準備。
Legacy/fallback excluded: CPU image/grant流用、config echoのGPU達成化、zero-VMA成功によるPTE残存、host bool ARM。
Tests added: actual metadata coreのfresh external no-VMA/partial/dedup/holes/drop、parent effect順序/unknown、config RO順序/再送拒否、wire負例。
Live artifact expected: same-run actual child/self/query/feature/owned parent config退役、後続GPU DMA/fault/known close。未実行。
Resident session: unavailable。same-run host admissionを伴うARM dispatchが未接続。
Effect class: reversible local source / authority-free-local-diagnostic。VMは未起動。
Authorization mode: continuing approved GPU diagnostic specification。
Rollback anchor: fcbccc305。一次回帰確認後のgit revertのみ。
Preference/trust/memory mutation: none。
Negative corpus: foreign self/rights/overflow/reserved/shape、unknown reply/alias unmap、missing admission、duplicate GPU endpoint。
Architecture escalation: generic mapping retirementのminimal mechanismを局所修正。GPU protocol/policyはlibOS。
acceptance_eligible=false、release_proof=false、direct_merge=false。

## 2026-10-02: PCI negotiationとcontrol/cursor empty queue

source childを実self descriptor照合後の一回限りnegotiationへ進める。resetは一度だけ、
100ms absolute deadlineと最大1,000,000 readで確認する。直前clockからの逆行、clock欠落、
status読出し後のdeadline超過もunknownとして保持し、再初期化/retryへ戻さない。
ACK1→DRIVER3→offered VERSION_1/ACCESS_PLATFORM両bit→driverのこの2bitだけ→FEATURES_OK11
を実selector save/restore/readbackで照合し、offered外featuresやstatus driftを拒否する。

control0/cursor1を別々に選択し、qmax>=8、未enable、size8、MSI-X off65535、desc/avail/used
のdevice IOVA readback、notify windowを確認してenable1へ進む。通知multiplierは0または
4以上のpower-of-twoだけを受理する。最後にstatus15を照合する。CPU RAM VAとdevice IOVA
を区別し、shared checked split-ring layoutをDisplayOSの現production layout_vringと
childへ接続する。各queue8192bytes内のreq/respは各1024bytes、offset/limit/overflowを検査。
ring全体をzero初期化するだけでavail publication/notifyは行わず、親ARMは未接続のまま。

execution dataは160bytesのV2だけに原子的切替え。以前のreserved128に実MAP_RUN
mapping_generationを格納し、zero generation/V1 wireを拒否する。現V1 caller0としshim/
dual-read/fallbackは追加しない。Kernel ABIやCAP permissionsは変更しない。
V1 spawnには専用GPU exact imageのstrict V2 admissionがないためcreation前にDENIEDとし、
V2のAdmission必須guardを迂回しない。source orderingとexact-image負例を追加する。

[OASIS Virtio1.2 section3.1/4.1.4.3/5.7](https://docs.oasis-open.org/virtio/virtio/v1.2/virtio-v1.2.html)
を仕様根拠とする。hostで観測したQEMU CLI versionは11.1.1だが、actual loaded executorの
version/source digest照合は未実行。upstream cursor handlerはused len0でresponse/fence echoを
返さない場合があり、controlqの24byte response+fence terminalをcursorへ流用しない。
新cursor queueのcommand/terminalは実executor contract確認後に接続する。

Contract: one-shot PCI prepare、shared checked split-ring geometry、generation-bound V2 data。
State before: GPU childはcommon offered metadataのみ、2queue/feature negotiation未接続。
Missing transition: 実child IOからstatus/features/2queueのreadbackまで。ARM/submitは次のfrontier。
Structured event added or consumed: self descriptor+feature/queue/generation readback128bytes diagnostic。
Completeness condition: exact descriptor/data、clock、status、selectors、2queue identity/IOVA/range readback。
Invalidation condition: missing/drift/overflow/clock逆行/deadline/既enable/unknown/再入。
Legacy/fallback excluded: V1 GPU creation、V1 data、CPU VAをdevice addressに使用、notify/ARM bool。
Tests added: same production prepareのpositive/15device failure/shape/no-replay、shared layout、V1 denial。
Live artifact expected: admitted same-run real GPU queue/command/negative fault/known close。未実行。
Resident session: unavailable。same-run host admissionが未接続でARM/BME/notifyを停止。
Effect class: reversible local source / authority-free-local-diagnostic。actual VM未起動。
Authorization mode: continuing approved diagnostic GPU specification。
Rollback anchor: 1f0862c60。一次回帰確認後にgit revert。
Preference/trust/memory mutation: none。
Negative corpus: reset/clock/feature/status/selector/size/enable/IOVA/notify/generation、duplicate attempt。
Architecture escalation: GPU protocolはchild/libOS、Kernel変更なし。host/testをliveへ昇格しない。
acceptance_eligible=false、release_proof=false、direct_merge=false。

## 親probe controlの接続契約

ソースのレビュー（out/review/virtio-gpu-queues-20261002/HOST_ADMISSION_REVIEW.json）に従い、
同じproducer/consumerと権限範囲でlibOS GPU controlを追加する。Kernelはopaque transportと
既存syscall640のactual5CAP機構だけを保つ。host admissionのbool/JSONやwire上のPID/digestを
権限として受理せず、actual exact-image Admissionから保持したjobと照合する。

子の既存128bytes READYを厳格codecにし、parentの保存済ExecutionDataV2とPID/endpoint/
incarnation/IOVA/MAP_RUN generation、queue0/1/status/featuresを一致させる。GPU controlは
private ConsumerBoundSpawnRequestのcontextをraw view化前に一度消費し、元spawn seq/trace/image
と現在のtransport sequenceを照合する。PREPARE/OBSERVE/CLOSEだけを認識し、ARM操作は設けない。

PREPAREはparent-owned未map Shared RAM guardを一回確保・actual CLAIM receipt保持後、保存済み
root/binding/endpoint/targetとguardの5CAPで既存status-only PREPAREを呼び、別OBSERVEでFENCEDの
actual nonce/projection/backend/guard IOVA/fault Pendingを検査・保持する。CLOSEはその保存nonce
だけを使用し、成功status後の別OBSERVE CLOSEDまで確認する。wireからnonce/CAP/jobを生成しない。
親内部のsnapshotは非受入dataであり、CLOSEDはDMA/fence closeまで。子CPU終端・RAM返却・control
resource retirement・BAR restoreをこのstatusへ合算しない。どの部分失敗でも出力/guard/CAPを
保持し、再送・新allocation・probe不在からの成功推定をしない。

Contract: creator-owned one-shot probe control。State before: 子READYまでで親640 caller無し。
Missing transition: private bound ingress→held job→actual guard/PREPARE/OBSERVE/CLOSE。
Structured event: 厳格READY128とcontrol200、親内部のKernel Observation160。hostへの完全exportは未接続。
Completeness condition: same job/actual5CAP/nonceとknown CLOSED。ARM/DMA動作/完全資源退役は未達。
Invalidation condition: wrong/stale/duplicate job、transport replay、malformed READY、partial/unknown effect。
Legacy/fallback excluded: raw view、host_admitted scalar、wire CAP、no-probe=CLOSED、retry。
Tests: codec負例、効果順序、callback間lock解放、partial loss/duplicate/wrong identity拒否。
Live artifact expected: admitted GPU workloadのREADY→park→probe。実host sender/child stage channelは未接続。
Resident session: unavailable。Effect class: reversible local source / authority-free-local-diagnostic。
Authorization mode: approved diagnostic GPU scope。Rollback anchor:4215e5553、一次回帰後git revert。
Preference/trust/memory mutation:none。Kernel/newCAP/class/固定hello-hotload/surface-capture変更なし。
acceptance_eligible=false、release_proof=false、direct_merge=false。

親の実Shared RAM guardを接続したhost regressionで、既存probe ABI shapeが誤ってR/W/M/T
(0x1b)を要求し、Kernelの既存R/W/M/D(0x4b)検査と不一致であることを確認した。
ABI wire検査をsymbolic RightsのR/W/M/Dへ修正し、Shared modeのT無しCAPを受理、D無しを拒否。
全256 rights組合せを検査する。KernelのCAP/RES検証・syscall layout/version・権限は変更しない。
この修正を以前のhost-greenに遡及して実guard/live成功と扱わない。

## 子の有界待機とknown CLOSE通知

immutable ExecutionDataV2とは別のSharedDataページを、実ProcCapへchild RO、親へRWとして投影する。
このpageはIOMMU MAP_RUN/guardの外に置き、Root等CAPは配送しない。保持ownerは最初のallocation前に
設置し、partial setup/publishは保持・再送不可。親write aliasの退役とRAM返却は子CPU終端後の別段階。

初期stageはWaiting。32個のaligned AtomicU64で256bytesの固定snapshotを運ぶ。publication0=初期、
1=書込み中、2=Closed一回発行済み。全body wordをatomicで更新し、最後のsequenceをRelease発行、
子は前後Acquireの同sequenceだけをdecodeする。odd/変化中は未完、未知sequenceや不正snapshotは失効。
closed snapshotは保存済みjob全ExecutionDataV2、実Kernel nonce、元projection generationを含むdataのみ。
親はCLOSE statusと別OBSERVE CLOSEDを確認した後にだけ発行する。ARM/SUBMITの語彙は追加しない。

子はREADY出力後、既存10秒absolute budget内でread-only snapshot観測と10ms nanosleepを最大1000回
行う。clock逆行/欠落/期限超過/睡眠失敗は非成功。Closedを読んでも直ちに成功にせず、元のself
projection generationをQUERYしEPERMを確認した場合だけstructured ClosedObservationを出し終了する。
これはGPU/DMA成功や完全RAM返却の証明ではない。失敗時のreset・未知effect再送・timeout延長をしない。

Contract: parent-W/child-R one-shot stage page、同jobのclosed notification→self QUERY解除確認。
State before: READY後10sec sleep→exit6で親CLOSEと子CPU終端が接続されていない。
Missing transition: known parent CLOSED→atomic snapshot→child observed removed→exit。
Structured event: Stage snapshot256、child ClosedObservation64（全てdiagnostic/非受入）。
Completeness condition: actualProcCap projection、samejob/nonce/generation、known CLOSED、self QUERY EPERM。
Invalidation condition: partial publish、wrong data/generation、duplicate/out-of-order、clock/deadline/sleep failure。
Legacy/fallback excluded: mutable config ARM flag、wire authority、sleepだけの終了、probe/PID不在成功、retry。
Tests: snapshot/transition negatives、actual publisher/consumerのhostモデル、親CLOSEの前後順序/unknown保持。
Live artifact expected: 同runのchild/parentclose/CPU終端。host sender未接続で実VM未実行。
Effect class: reversible local source / authority-free-local-diagnostic。Kernel/ABI/newgrant/class変更なし。
Authorization mode: approved GPU diagnostic lifecycle scope。Rollback anchor:c8820d9e0、一次回帰後git revert。
Preference/trust/memory mutation:none。完全資源退役・ARM/GPU commands/描画/合成/cursor/delta presentは未達。
acceptance_eligible=false、release_proof=false、direct_merge=false。

## GPU親資源の既知退役

子completion/NotFoundはcleanup着手候補でありCPU terminal権限ではない。保持中GPU jobの
実Kernel CLOSED＋stage publication完了がある場合だけ、既存cleanup hookから退役を進める。
RAM revokeは既存syscall501のactual CAP/RES incarnation、sole backing dependency、physical
reclaim guard、allocator returnの成功を終端とする。残るCPU alias/DMA/delegationはKernelがBusyで
拒否するため、PID不在/exit/self-reportだけからRAMを返さない。新Kernel機構/権限は追加しない。

順序はknown UNMAP済mapping control RELEASE→parent stage alias munmapとstage RAM revoke→
config RAM revoke→GPU RAM全pageのexact revoke→guard revoke→DETACH→binding/domain/endpoint/root
RELEASE。endpoint RELEASEは既存known projection terminalと実BAR/command restore readbackを消費する。
全syscallの成功cursorを保持して再実行しない。Kernelが既知pre-effect/resumable Busyを返すrevoke/RELEASE
だけは既存cleanup backoffから再確認可能。DETACH/malformed reply/その他unknownはowner保持・再送禁止。
parent alias munmapも一回限りで、unknownをno-effectや成功へ変換しない。

Contract: held closed job→exact resource retirement cursors。State before: closed後も全parent資源が常駐。
Missing transition: completion candidate→Kernel guarded revoke/RELEASE→known retired owner。
Structured data: 各operation/cursor/resultは保持ownerへ記録。host full-retirement exportは未接続。
Completeness: 全RAM/control終端とendpoint restore。Invalidation: wrong job、partial/unknown、replay、stale CAP。
Tests: 順序、成功cursor非再送、Busy保持、unknown再送拒否、wrong PID/closure拒否、lock非保持。
Live expected: 同run childCPU終了→各資源退役→BAR restore。actual VM未実行。
Effect class: reversible local source/authority-free-local-diagnostic。Authorization: approved diagnostic GPU lifecycle。
Rollback anchor:db0654d82、一次回帰後git revert。preference/trust/memory mutation:none。
Kernel/newCAP/class/固定hello-hotload/surface-capture変更なし。ARM/実GPU描画・合成・cursor・delta presentは未達。
acceptance_eligible=false、release_proof=false、direct_merge=false。

正常known CLOSEDのほか、保持jobがConfiguredでprobe attemptが一度も無い早期exitを別の未arm経路として
扱う。この場合のみ既存UNMAP_PAGEを先行し、そのknown成功後にmapping RELEASEへ進む。probe=Noneを
CLOSEDへ変換しない。Preparing/Fenced/Arming等の中間・unknown状態から退役権限を再構成しない。
各操作は有限の既存CAP集合（GPU RAMは最大4096、現job1024pages）を走査し、待機・sleep・新timeoutを
追加しない。busyは既存cleanup backoffへ戻る。実guestでの退役時間/CPU waitは未測定であり性能は未主張。

## GPU専用frontend: READYからCPU閉鎖観測まで

`spawn gpu-probe`はsame-build `virtio_gpu_probe.kex`をREQUIRE_HASH / strict
stdout sink付きで一度だけ起動する。既存MMIO、hello、固定hello-hotloadのimage/state/sinkを
流用しない。起動前stateを保持し、tracked responseのfull-generation PIDとseq、
strict trace、image digestをREADY128へ結合する。READYの構造とPIDを検証後に
GPC1 PREPAREを一回enqueueし、同control trace・増加seq・同PID・status OK・
reason zero・cap_count zeroを確認してからCLOSEを一回enqueueする。各状態は
送信前にPendingへ移る。再送、ARM、notify、host-admitted boolはない。

親の実consumer leaseとretained job/Kernel CAP検査は従来のまま。PREPARE/CLOSEの
成功応答もCPU閉鎖観測もhost dispatch admissionを作らない。子からのCLOSED64は
same spawn trace/seq/PIDとREADYのprojection generation、nonzero nonce、self QUERY
EPERMを要求し、lossなし・exact192 bytes・消費済wait exit0がそろったときだけ
`GpuProbeCpuClosedObserved`をKLog2に一度発行する。parent RAM退役、DMA、GPU描画、
formal acceptance、release proofの証明にはしない。

このeventのGPF1 wireは320 byte little endian。0..4 magic=0x31465047、
4..8 version1/size320、8..12 diagnostic flags7、12..16 PID、16..24 spawn trace、
24..32 spawn seq、32..64 KEX digest、64..80 PREPARE trace/seq、80..96 CLOSE trace/seq、
96..128 reserved zero、128..256 READY128、256..320 CLOSED64。flags7はCommon probe
wireと同じ診断専用表現であり、acceptance_eligible/release_proof/direct_mergeはfalse。
KLog2 envelopeのentity/trace/auxもPID/spawn trace/spawn seqへ一致させる。
`GpuProbeCycleInvalidated`はKlogAppEffectEdgeを使うsticky失効通知である。
両eventはDiagnostic classかつLosslessOrInvalidate。ring書込失敗・輸送loss・追加bytes・
late/conflicting response・既存30秒deadline到達は成功へ補完しない。tick当たりの
stdout drainは8件まで。初回dispatchは既存のactual dormant state/last_run_tick検査を
一度だけ呼び、unknownを再試行しない。終了済waitはcleanupに記録して再消費を防ぐ。

Contract: exact GPU diagnostic frontend / GPC1 / child stage closure。
State before: 親controlと子READY/CLOSEDは存在するがDisplayOS callerが未接続。
Missing transition: strict spawnからREADY、PREPARE応答、CLOSE応答、query/exitの相関。
Structured event: GpuProbeCpuClosedObserved / GpuProbeCycleInvalidated。
live時は既存KLog2 artifact stream。
Completeness: 上記same-run binary record + loss/invalidation確認。host sender/readerは未接続。
Invalidation: malformed/reordered/duplicate/lost/timeout、相関不一致、異常exit。
Legacy excluded: MMIO1052、fixed hello-hotload/surface-capture、serial text、screenshot、CPU rendering。
Tests: production frontendを既存gpu_controlq_runtime_contractへ直接includeしたhost corpus。
Resident session: none。Effect class: authority-free-local-diagnostic（ローカル検証のみ）。
Authorization mode: ユーザー承認済GPU準備・閉鎖実装。Rollback anchor: 681ba6a83。
Preference/trust/memory mutation: none。Architecture escalation: 新権限なし、既存契約のcaller接続。
残る実行条件: actual loaded ownerとexact PCI1050/iommu_platformのhost one-shot sender、
正規guest class、current KEX/Kernel rebuild、GPU backend / draw / composition / present、
same-run structured readback。今回のhost passやevent schemaだけでこれらを閉じない。

## GPU host entry: exact loaded ownerと一度だけの送信

既存token-free `--initial-export-capture-dir`へ `--initial-export-gpu-probe`を追加する。
presentable-surface/hello/MMIO/hello-hotload selectorとの併用を拒否し、existing native diagnostic profileと
`authority-free-local-diagnostic`だけを使う。qemu-guest-containedのCodex workload、
auth projection、broker grammarの拡張・fallbackではない。buildとrunは分離し、
no-build preflight不一致は起動前に停止する。

通常のMMIO表示デバイスを維持し、固定virtio-IOMMU PCI 00:02.0とGPU1050
00:03.0 (`kagiroi-gpu-probe`, iommu_platform=on)を別に追加する。host boolやCLI
stringだけでdispatchを許可しない。actual paused load gate中に、実loaded Kernel owner
と同じprocess identityを照合し、同じQMP接続からquery-pci、exact QOM pathの
realizedとiommu_platformを取得する。応答の型・vendor/device・BDF・qdev_id・
候補数を検査する。unexpected bridge、欠落、重複、不一致はfail-closed。有限5秒の
総QMP予算を使用する。これはGPUの3D能力や描画成功を推測する検査ではない。

KEXはO_NOFOLLOW/O_CLOEXECの実FDを保持して、file identity・size・全bytes digestと
verified KEX image digestを固定する。送信前にも保持FDを再検証する。
`AdmittedGpuDiagnosticDispatchV1`はprivate/non-Clone/non-Serdeで、loaded ownerと
actual QMP確認からのみ生成する。runtimeの実Started identity/kernelへ再照合して
一度だけ消費し、cloneしたreaderは同じMutex状態を共有する。固定文字列の送信試行前に
attemptedを保持し、wrong command/owner loss/partial write/timeout/errorを再送しない。
実行deadlineはexisting execution epochから計算し、serial writeは残り時間以下にする。

汎用ExactPrimarySerial、InitialExportExecution traitとretained readerの意味を変更しない。
GPU専用wrapperが既存の実readerとwriterを委譲し、policyを追加する。
`GpuWindow`はdurable ShellReady chunkへのguest ACKを観測後に固定commandを要求し、
GPF1をsame image/PID/trace/seq/control order/projectionへ照合して、そのchunkのguest ACK
まで追う。host decoderはschema/version/flags/reservedとKLog2 envelopeをfail-closedで
検査する。window errorはsticky、late/duplicate/lossを成功へ補完しない。全reportは
診断専用で、stream_completed=false、GPU/DMA/parent全RAM退役証明=falseを維持する。

根拠: [QEMU PCI QAPI](https://raw.githubusercontent.com/qemu/qemu/v11.1.0/qapi/pci.json)の
bus/slot/function/id/qdev_id契約と、[virtio共通初期化](https://raw.githubusercontent.com/qemu/qemu/v11.1.0/hw/virtio/virtio.c)の
virtio-backend property alias。upstream sourceの参照はinstalled binaryの同一性やlive
動作の証明ではない。実runは既存exact executable snapshotとactual QMP応答を必要とする。

Contract: exact GPU initial-export diagnostic dispatch / GPF1 window。
State before: guest frontend完成、host sender/GPF1 readerは未接続。
Missing transition: 実loaded ownerとactual GPU deviceを固定送信へ結び付けること。
Structured events consumed: ShellReady/ShellCommandParsed/GpuProbeCpuClosedObserved/
GpuProbeCycleInvalidated、既存Artifact ACK/cursor/loss。
Completeness: exact binary recordのdurable保存とsame stream ACK/cursor、owned QEMU cleanup。
Invalidation: identity drift、unknown send、command/reply重複、loss、deadline、cleanup failure。
Legacy excluded: 汎用serial入力、host bool、固定hello-hotload/surface-capture受入の流用、CPU presentのGPU昇格。
Tests: actual production decoder/window/dispatch state、CLI conflict corpusと既存initial-export回帰。
Resident session: runごとにbounded、永続targetなし。
Effect class: authority-free-local-diagnostic。Authorization: 承認済GPUの準備・閉鎖診断。
Rollback anchor: b8b0f542c。Preference/trust/memory mutation: none。
Architecture escalation: 新class/Kernel権限なし、existing owner上の固定libOS diagnostic policy。
残課題: actual live capture、admitted ARM、positive/negative DMA、実GPU backend/描画・合成・
cursor/delta present、parent全退役。新しいhost security設定やインストールは別承認とする。

## GPU準備進捗の診断契約

capture-01は実host GPU admission/送信/ACKまで到達したが、parentのspawn応答を30秒で
失った。ソースのレビューは自己deadlockを確定せず、spawn state/pending manager保持中の
同期GPU準備と1024 CLAIM/CPU MAPを指摘した。実停止箇所と同期コストの因果は未確認。

新しい112-byte GPP1は既存response ringの専用kindで運び、final SpawnResponseV2と
混同しない。fieldsはversion/size/diagnostic flags、PID（handler段階のみ0可）、spawn
trace/seq、verified image digest、stage、Enter/Returned、ordinal/completed、syscall raw status（libOS adapterは対応errnoへ正規化）、
monotonic ms、producer sample sequence、累積loss。reservedは0。観測値はdataのみ。

publisherは実response ring/doorbellから借用し、SPAWN_STATE/pending manager内の
callbackからそれらを再lockしない。GPU handler、permit/commit、PCI discovery、domain/
ATTACH、MMIO PROJECT、RAM allocate、CLAIM/CPU MAP loop、MAP_RUN、config/stage page、
prepare returnを観測する。loopは最初/256-page間隔/最後だけを記録し、1024頁は変えない。
producer sampleは送信試行前に消費する。満杯/flush/notify失敗で再送せずlossを保持し、
次のrecordへ累積lossを載せる。診断lossはnative effectの再試行・省略を引き起こさない。

DisplayOSは実inflight seq/strict trace/owner lane/GPU sourceとcodecを検査し、bounded
queueを通じてGPU taskへ渡す。final responseやその期限/cleanup stateを変更しない。
GPU taskはimage、progress sequence、counter、PID/seq整合を検査し、KLog2へ転送する。
response laneは1 slotのため、known publication/notification failureに対応する欠落は
`progress_history_complete=false`として明示し、不完全な診断値を保持する。未説明のsequence
gap、duplicate、identity不一致はsticky失効。progressだけでspawn成功、child cleanup authority、
DMA/CPU閉鎖を認めない。最終応答・GPF1の従来条件を保持する。

Contract: GPP1 progress diagnostic。State before: parent同期処理中の段階が不明。
Missing transition: entry/returnedの観測。
Completeness: sampled sequence/loss/owner correlation、既存same-run raw KLog2/ACK。
Invalidation: duplicate/未説明gap/wrong owner/trace/seq/image/PID。既知lossは不完全診断。
Legacy excluded: serial marker。
Tests: codec/actual producer sampling・loss/consumer validationと関連spawn/GPU回帰。
Live: fixed GPU captureをsource変更後に一度実行し、停止段階を読む。
Effect class: authority-free-local-diagnostic。Authorization: 既存GPU準備診断、権限追加なし。
Rollback anchor: d23ae03a4。Preference/trust/memory mutation: none。
Architecture escalation: libOSのtyped progress追加。Kernelはopaque transportのまま。
Goal/受入/親RAM全退役/GPU描画証明には昇格しない。期限・ページ数を緩和しない。

進捗capture-01ではGPP1 Handler Enter（stage1/ordinal0）まで届き、そのReturnedや
GPU prepareへの到達はなかった。1024 CLAIM/MAPが今回の原因とはまだ言えない。
同じHandler stage内のordinalを次の境界に割り当てる: 1 endpoint snapshot、2 request
validation、3 plan build、4 KEX manifest、5 service caps、6 registration、7 bootinfo、
8 process create、9 cleanup custody、10 stack map、11 image load、12 mark prepared、
13 scheduler stage、14 deferred lifecycle begin。これは診断dataであり新しいeffectではない。
各stageで待機を追加せず、元のoperation/最終応答/期限は維持する。known lossの許容は
progressの完全性の主張を取り下げるだけで、CPU/DMA/受入条件を緩めない。

進捗capture-02はactual PID4103のPERMIT Enter（stage17）を記録した。履歴はknown lossを
含む不完全診断だが、handlerを抜けてpermit待ちに到達した。native Orchestrator loopは
lifecycle driveを毎回呼んでいる。LinuxCompat serverは先頭のforward成功で周回を終えるため、
連続forward中は後順位のexecution lifecycleを一度もpollしない。独立したソースのレビューも
このstarvation条件を確認したが、今回のrunの原因確定とは区別する。

同production pollをhelperへ抽出した旧動作で、busy forwardではvisits=[0,0,0]となり
lifecycleが呼ばれないことと、後続fatal errorが先行成功に隠されることを2件のred testで
確認した。各nonblocking queueを各周回1回ずつ処理してprogressをOR集約する局所修正を
行う。順序・権限・fatal error終端・idle waitを保ち、Kernel/nudge/timeout変更は加えない。
修正後の同期限captureでPermit Returned/COMMIT以降への遷移を確認し、進まなければ
endpoint dequeue/decision ACKの観測へ進む。GPU準備の重さへ根拠なく原因を戻さない。

## GPP publication custodyと有界backpressure

raw capture-03で確認できたGPPはsample1と30の2件だけだった。旧publisherのfalseは
pre-pushの容量不足と、post-push cache/notify不確実性を区別せず、optional doorbell不在も
lossへ数えていた。診断のsequence gapから後段未実行を推定してはいけない。

publisherをKnownUnpublished(reason)/Published(notification)/PublicationUnknownへ分ける。
実SpawnRingのFull/ConsumerStalledはentryを出版していないためCapacityとして同じrecordを
再試行できる。それ以外のpre-push失敗はUnavailableとして再試行しない。push成功後の
cache publication失敗はUnknownで停止し、決して再pushしない。cache publication成功後は
Publishedであり、optional doorbell不在/通知失敗はpayload未出版とは扱わない。

現行は各recordを1回だけ試行する。Capacityの有界spin再試行（20ms/4096回）は
試行capture-01で完全な履歴回収を得られなかったため取り除いた。過去の試行source/runを
保全し、余分な待機を恒久化しない。現在のnative GPU effect、元の30秒/90秒/180秒期限は
変更しない。Published/PublicationUnknownを再pushしない原則を維持する。

Contract: GPP publication outcome custody。
State before: boolで出版状態が不明。Structured evidence: GPP/KLog2/owned ACK。
Tests: production emitterの1回試行、Unknown非再送、通知なし/失敗でもknown publicationを
未出版にしない負例。ABI/Kernel変更なし。
Effect class: authority-free-local-diagnostic。
Rollback anchor: f354298ed。Authorization: 同じproducer/consumer/権限のGPU診断transport。

次の観測はGPU診断captureの失敗時だけ、同じowned QMP/runtimeからstop→paused確認→
query-cpus-fast→固定 `info registers -a` を行い、register snapshotを保存してquitする。
任意QMP/HMP commandやRAM読出しは追加しない。元のexecution epochからの90秒予算と
quit margin内、snapshot自身は最大2秒の残り予算で行う。snapshot成否で元のcapture失敗を
成功へ変えず、失敗後も必ずowned quit/cleanupを試行する。hello-hotload/surface-captureと成功経路は変更しない。
register textはrole=diagnostic_fallback/false flagsであり、live受入の判定材料にしない。
QEMU公式[info registers契約](https://raw.githubusercontent.com/qemu/qemu/v11.1.0/hmp-commands-info.hx)
を参照したが、実installed binaryの応答は同runで別に保存する。host側のps/attach/権限変更、
新しいgrant、Kernel policy追加は不要。source上の実停止位置を調べるための固定観測である。

### Permit progress correction (2026-10-03)

`PERMIT Returned` was emitted immediately after creator-event dequeue, before
kind/identity/permit decoding. Historical status=0 at that point proves only
dequeue, not validated permission. Preserve old artifacts with this narrower
interpretation. Decode first, then publish PERMIT Returned: ordinal records
actual event kind, status=0 only for validated Permit, -EINTR for an
Invalidation event, -EINVAL for other invalid input. Existing invalidation ACK,
poisoning, commit authority, deadline and one-attempt publication stay unchanged.
Test the production decoder/observer with exact Permit, wrong identity, malformed
body, Invalidation and wrong kind. This is diagnostic only; a validated Permit
still does not prove composite commit, GPU preparation, ARM or completion.

### First GPU failure reason (2026-10-03)

Repeated GPU invalidations currently collapse progress/response/output/exit/
deadline/emission failures into one boolean. Keep the first typed failure,
without changing cleanup, deadlines or success predicates. Emit GPX1 (20 bytes):
magic 0x31585047, version1/size20, diagnostic flags7, reason u32, detail u32.
Reasons 1 progress, 2 spawn enqueue, 3 spawn response lost, 4 spawn response
invalid, 5 late response, 6 control, 7 output, 8 child exit/wait, 9 deadline,
10 evidence emission. Existing exact KLog2 producer/actor/trace/entity/aux
envelope transports this diagnostic; seq/pid may be zero before spawn reply.
Host retains the decoded failure in the GPU window diagnostic then rejects
the capture. Malformed/unknown/legacy records also reject, never fallback to
success. GPX1 cannot confer cleanup/kill authority or acceptance.
Tests require first-failure retention, unchanged invalid terminal behavior,
positive/negative GPX1 envelope and wire decoding. Evidence root:
out/review/gpu-invalidation-20261003.

SpawnLost detail=0 is the consumer observation, 1 is actual inflight expiry,
2 is actual queued-request expiry. Progress detail=1 means decode failure,
2 means no matching actual tracked inflight, 3 means the bounded progress
queue is full. Emission occurs at existing failure branches; no timeout,
queue capacity or retry policy changes. Capture01 produced GPX1 SpawnLost;
serial-only timeout text was consulted solely to locate its source branch for
this structured-event migration, never as acceptance or a successful verdict.

### Cumulative creator poll diagnostic (2026-10-03)

GPP stage18 CREATOR_POLL keeps the existing 112-byte wire and diagnostic-only
identity/sequence/loss contract. It is emitted from the normal pending GPU
poll at most once per250ms, or when that poll takes an event. No new syscall,
peek, wake, retry or deadline is introduced. ordinal is the creator lane's
lifetime completed dequeue-call count, completed its EAGAIN count, each capped at u32::MAX and
reported as a lower bound at the cap. These counts cover the shared creator
lane, not only the contextual target PID. status is the first observed fatal
errno negated, or the shape-validated exact-target event kind taken in this
poll (0 means no local event). Non-Kernel adapter errors map to EINVAL.
Successful shared-lane dequeues can be derived only when no fatal error was
observed and neither counter is capped. A nonzero event kind does not prove
Permit payload validation; stage17 Returned remains the separate decoder
result. No received snapshot is never evidence of non-execution.
The client owns counters under its existing mutex, snapshots them with local
target dequeue, releases that lock, then publishes GPP. Errors/caps cannot
affect lifecycle authority or progression. Evidence root:
out/review/gpu-creator-poll-20261003.

Only stage18 admits full-width diagnostic counters; existing RAM/progress
ordinal bounds stay4096. A prior fatal error makes event-take/kind unknown
in that snapshot, rather than reporting a false negative.

### Explicit post-permit work phases (2026-10-03)

The actual pending owner currently takes/validates Permit, commits the initial
image and prepares all GPU resources synchronously in one poll. Use explicit
normal-poll phases AwaitPermit -> AwaitCommit -> AwaitReceiverPreparation ->
AwaitAdmittedReceipt. Commit/receiver preparation each consumes its existing
owned input once. Entering an in-flight phase before the operation prevents
reentry/replay of an unknown outcome. Only a known successful result advances
to the next ready phase; failure or unexpected in-flight reentry fails closed
through the existing custody path. The same absolute deadline is checked before
each normal poll; it is never reset or extended. No explicit sleep/yield/wake
hint or progress-ACK permission is added. Existing typed GPP stages observe
commit and preparation at the phase boundaries. Scheduler publication and
spawn success remain after admitted ACK, and GPU projection still precedes
child dispatch. Kernel receives no new policy/state machine. Evidence root:
out/review/gpu-startup-phases-20261003. Tests cover one-attempt phase ownership,
known advancement and invalid/reentrant transitions; live checks remain
diagnostic and incomplete until actual receiver/retirement terminal evidence.

### GPU prefix custody across normal polls (2026-10-03)

Capture gpu-startup-phases-20261003/capture-01 reached COMMIT Enter then
PREPARED Enter for actual target4103 and failed at the unchanged inflight
deadline (GPX reason3/detail1). Known GPP loss31 means later prefix effects are
unknown, not absent. Replace the synchronous GPU prefix with a move-only
preparation owner progressed by existing pending polls: root acquisition,
one endpoint query per poll, endpoint open, modern-window discovery, domain
create, attach, BAR project, existing RAM preparation, config delivery, stage
delivery. Each ready step becomes in-flight before its existing operation;
only validated known success selects the next step. Error, wrong retained
ProcCap binding or in-flight reentry retains all returned authority and rejects
replay. No new wake, sleep, priority, reset, deadline extension or authority is
added. The committed child stays scheduler-pending until existing admitted ACK.
RAM uses its existing exact supplier and MAP_RUN; this slice does not yet split
its bounded page loops. The existing source tests must exercise the same core
prefix, including failure after any step, one operation per normal poll,
wrong target and replay rejection. GPP stays diagnostic with loss explicit;
missing observations cannot be converted to GPU success. Kernel is unchanged.
Scope: local source and owned
fixed diagnostic GPU guest only; release_proof=false/direct_merge=false.

### Delivery result in the one-slot diagnostic lane (2026-10-03)

The prefix capture reached CONFIG Enter after validated RAM/MAP_RUN; GPX still
reported inflight expiry. The shared response lane admits only one outstanding
message. CONFIG/STAGE_PAGE Enter may therefore occupy the slot until both the
returned result and failure observation are lost. These two bounded delivery
thunks now emit only their actual RETURNED outcome (one attempt, success or
normalized libOS error) before existing failure custody. Omitted Enter means
there is no observed entry event, not no operation. No RETURNED is unknown;
there is no assumption of completion, retry, reset, timeout or dispatch change.
Keep libOS Error classification instead of flattening mapping/unmap errors to
EIO. These are typed normalized errors, not claims about an unavailable raw
Kernel errno. GPP loss/completeness and all diagnostic false flags stay intact.
Existing source/custody tests,
current exact GPU profile and same fixed capture verify this observation slice.

### Retained delivery checkpoint observations (2026-10-03)

A source-only review found no confirmed root/VA/ABI mismatch,
lock recapture or munmap receipt omission; it does not justify Kernel changes.
The timeout cause stays unknown. Add per-operation observation to the existing
config owner: Allocate, Claim, ParentMap, Initialize, ParentUnmap, ChildMap;
each is NotAttempted/InFlight/Returned(value). Keep first callback failure and
resource/target correlation. Existing raw allocation/claim values are raw;
parent/child mapping and unmap are normalized libOS values, initialization is
boolean-normalized. Never replace raw successful return with validation failure.
The existing GPP CONFIG stage uses ordinal1..6 for these operations (ordinal0
remains whole delivery); it stays diagnostic and grants no action authority.

A bounded two-slot coalescing buffer retains only known-unpublished progress. Each native publisher
attempt runs without queue/owner locks. Published and PublicationUnknown are
consumed once; Unknown/drop/overflow are explicit loss, not retried. Retained
points keep their original source time and sequence. New observations replace
older known-unpublished nonfailure points with explicit loss. The first negative
returned result is sticky until its one publication attempt is known published
or unknown; neither outcome is replayed. An in-flight front is never replaced. One normal server poll
may forward one pending observation without waiting, resetting deadline,
changing callback order or granting spawn permission. Queue debt/missing
points stay incomplete; a successful diagnostic body is not GPU success.
Tests cover one-slot backpressure, coalescing and first failure, Unknown/published no replay, bounded capacity,
callback lock release and owner operation states. Existing config custody tests
must exercise the same production callbacks. A real native parent self-map /
init / munmap / child-RO mapping fixture remains required for live closure;
mock source tests do not satisfy it. Evidence:
out/review/gpu-delivery-checkpoint-20261003. Effect scope remains owned local
source/guest diagnostics, acceptance_eligible=false/release_proof=false/direct_merge=false.

The attempted128-point FIFO is retained as a failed diagnostic experiment in
capture-01. It delivered only source samples1..15 before actual inflight expiry,
so it is replaced rather than accepted as an optimization. A successful merge
of known-unpublished observations does not establish a complete history.

### Actual parent process-state observation (2026-10-03)

Delivery capture02 closed known Permit/commit/root/binding/BAR/RAM MAP_RUN
returns, then stopped producing config observations before inflight expiry.
No source-confirmed Kernel defect was found. The current loop waits TIMER0;
cleanup excludes KernelCommittedSchedulerPending, so neither internal-work
sleep nor premature cleanup is established by source alone. Obtain bounded
read-only canonical Kernel proc stats from DisplayOS while the GPU request is
still bound. Record actual parent PID1 state/current core/last-run/total ticks,
query sample tick and lookup outcome through a dedicated diagnostic KLog2
event (not AppEffectObserved, whose event class is Proof). Correlate with the
actual GPU trace/request/image/progress target; expose no CAP/MAC/root pointer.
Missing is reported only for a complete valid snapshot with no matching entry;
truncation, duplicates, invalid metadata or unavailable provider stay unknown.
No process is killed/reaped/woken and no timeout/dispatch/permission is changed.
At most three observations: first bound progress, after5000ms, and failure or
absolute deadline. Tick fields are raw source observations, not proof of a
specific blocked function. Positive, duplicate/truncation/wrong identity and
malformed codec tests precede the same fixed owned guest capture. The event
cannot establish rendering/retirement/acceptance. Evidence:
out/review/gpu-parent-state-20261003. Kernel unchanged; existing proc-stats
mechanism only. ABI/host-tool changes require cold image; hotload unavailability
must be typed rather than used as live proof.

## 2026-10-03: 登録されたtimer wakeの未掲載所有権

GPU親がCONFIGまで到達しないrunとは別に、production sourceで次の欠落を確認した。
waitsetが期限を0にしてREADYを立てた後、wakeのexecution introductionまたは
PID-stateが一時拒否されるとqueue/pendingが残らず、abort後のtickも期限0をskipする。
実ExecutionSetRetirementV1 fence→abortを使うproduction timer coreのredで再現した。
今回GPU停止の実原因との因果関係は未確認である。

- Contract: aarch64の実full PID＋単調wait登録generationに未掲載wake debtを束縛。
  real configuration writer内だけで期限/READY/debtを操作し、writerを解放してから
  actual schedulerへ入る。active-operation pinはpublication結果まで保持する。
- Missing transition: Due→ReadyOwed→Queued/ExistingSource/Deferred。Rejectedでは
  debtを保持し、後のtickも同じ元guardsを再検証する。queue owner wordのみは
  source receiptではなく、実queueまたはpendingの存在を要する。
- Cancellation: known wait完了、明示clear、新登録、drained terminalで旧debtを解除。
  completion/new registrationに新しいBusy gateを設けない。publication中の新登録も
  実writer下でgenerationを進め、旧publicationの結果は旧debtのexact CASだけを扱う。
  旧wakeはREADYをmintせず、新waitのreadiness/blocked selector条件を通過できない。
  terminal/PID再利用は既存active pin drainとexact generationの契約を維持する。
- Review correction: 全writer拒否の試作はREADY消費後のcompletionを失わせたため撤去。
  same-generation cancellationと新generation debtを触らない交差を回帰検査に追加。
  x86のAvailable hintは上書き可能でdurable source receiptではない。今回のproduction
  custodyはaarch64に限定し、既存x86 callerには新しい完了保証を付与しない。
- Kernel boundary: scheduler wakeのresource multiplexing/minimal mechanismのみ。
  libOSは非公開queueの未掲載wakeを修復できない。GPU protocol、policy、root例外、
  nudge、CPU数、deadline、retirement guard、権限を変更しない。
- Tests: fence/abort/no other wake、拒否時保持、重複統合、既存queue/pending照合、
  writer解放/lifetime pin、cancel/publication/new wait交差、世代再利用/枯渇、
  selected sourceの実restore primitive。host fixtureを実adapter/live証明に昇格しない。
  red、試作の失敗、関連回帰、production compile、必要gate、実guestは別記録とする。
- Live expected: 同じGPU workloadのCONFIG→READY→known CPU closeを再観測後、
  ARM/DMA/negative fault/isolation/描画へ接続する。host greenだけでは閉じない。
- Stop/rollback: 新しいhang/corruption/authority逸脱/cleanup不明でflight停止。
  一次回帰がある場合に対象commitをgit revertする。anchor 82798c263。
- Effect class: reversible local source / owned diagnostic guest。
  Authorization mode: explicit user goal。Memory/trust/preference mutation: none。
  release_proof=false、direct_merge=false、acceptance_eligible=falseを維持する。

## 2026-10-03: canonical event waitの拒否を別操作へ変換しない

wait_for_with_traceのblocking pid0経路はSYS_EXO_WAITSET_WAITの失敗後に
SYS_EXO_WAITへ自動fallbackしていた。後者のpid0は別の協調requeue契約であり、
登録されたevent waitの拒否を完了にできない。production helperのredで、最初の
EAGAIN/traceを捨てて第二primitiveへ進むことを確認した。

- Contract/state: blocking pid0 event wait→canonical waitset一回→元のtyped status。
  拒否でもerrno/flags/traceを保ち、別operationを呼ばない。明示target waitpidと
  明示nohang協調callersはそれぞれの現行契約を維持する。
- Scope: kagiroi_rtのlibOS error propagation。Kernel/権限/CPU数/待機期限/
  scheduler policyに変更なし。新しいretry/nudge/fallbackを追加しない。
- actual helper red、
  EBUSY/EPERM/ENOSYS/EFAULTの第二call拒否、success、target/nohangの関連回帰。
  GPU停止との因果は未確認。新しい同source再実行は行わず、変更済profileの
  structured GPU progress/READY/closeで確認する。
- Structured event/transport: 既存Status/traceとGPU KLog2 progress/invalidation。
  新しいserial markerを作らない。text診断、host regression、agent報告で受入しない。
- Completeness/invalidation: 元statusが一致し、第二primitiveがないこと。
  status変換、implicit operation、loss、期限切れ、cleanup不明でfail-closed。
- Effect/authorization: reversible local source/owned diagnostic guest、explicit user goal。
  Rollback: 一次回帰を確認した場合だけgit revert。anchor e0b10364a。
  Memory/preference/trust mutationなし。release_proof=false/direct_merge=false。

## 2026-10-03: handoffの診断がpreempt eventをclaimしない

DisplayOSのhandoff成功後QUERYは、ログ条件がfalseや別PIDのeventでもKernel側で
resident consumerのclaimをcommitしていた。callerはapply/ACK/abortを持たず、
Kernelのunclaimed takeと次のevent publicationを妨げ得る。独立source reviewで
確定した契約欠陥であり、今回GPU親PID1の停止原因とはまだ断定しない。

- Contract/state: actual handoff結果→Progressed/backpressure/error。診断が新しい
  ownership operationを始めない。成功後QUERY、専用resumeログ、未使用counterを撤去。
  reentry guard解放、元handoff、元negative分類、real boot apply→ACKは維持する。
- Scope: DisplayOS/service policy側の副作用撤去のみ。Kernel、source優先順、
  permission/claim capability、CPU数、期限、retry/nudgeに変更を加えない。
  既存live claimを合成ACKで掃除せず、変更済imageのfresh owned runで確認する。
- Tests/evidence: actual成功分岐のauthority-call wiring red、元handoff結果とguard解放、
  別の実apply/ACK consumer維持、関連DisplayOS回帰。source guardはmatching PID、
  別PID、log抑制でもQUERYなしを静的に保証し、Kernel動作/live証明にはしない。
- Structured transport/completeness: 既存GPU KLog2 progress/invalidation/READY/closeで
  検証する。serial marker、host tests、agent報告、QUERY拒否だったrunを成功へ昇格しない。
  missing/loss/期限切れ/cleanup不明はincomplete/invalidのまま扱う。
- Deferred design: unclaimed preempt event-only sourceの発見可能性は別contract。
  通常IRQは旧PIDをwakeする。無条件優先は他queueのstarvation反例があるため追加しない。
- Effect/authorization/rollback: reversible owned source/diagnostic guest、explicit goal。
  一次回帰がある場合だけgit revert。anchor 97021369a。memory/preference/trust mutationなし。
  release_proof=false/direct_merge=false/acceptance_eligible=falseを保持する。

## 2026-10-03: fixed GPU CONFIG code-address診断

修正済imageでもMAP_RUN Returned0後のCONFIG入場/停止箇所は未確認である。
通常debuggerと固定captureを混在させず、GPU CPU-close workload専用の
optional gpu_config_probeを新しい診断契約として接続する。

- Contract: fixed initial-export GPUだけでorchestratoros ELF＋gpu_config.rs＋
  実source line＋explicit RX instruction address＋actual ELF shaへ束縛。
  code PCsのみ。variables/registers/source steps/inferior calls/他probe modeは拒否。
  no-build90s guest/80s debugger/180s brokerと既存30s GPU deadlineを維持する。
- State/transport: exact loaded ownerのpause→run-scoped Unix LLDB socket→
  source-bound breakpoint設置→resume。待機中も同owned timed stream workerをdrive。
  元capture/trace/digest/identity/stop/cleanup verifierを維持し、条件を緩和しない。
  hello-hotload mode/固定workload/過去review-only受入は変更・再実行しない。
- Negative corpus: 別source/ELF、raw values、steps、mixed hello-hotload/hello/bootstrap/
  image-copy、wrong budget、net/auth/extra QMP/CPU override、missing debuggerを拒否。
  bound stopのactual frame/sourceが一致して初めて診断を保存。missing/wrong identity/
  timeout/detach/stop/cleanup failureはtyped failureでありsuccessではない。
  code-bound stopはguest PID/loaded code authority、GPU/GTK受入を証明しない。
- Effect/authorization: reversible owned host diagnostic code、explicit user goal。
  Kernel/permission/token/source優先/期限延長なし。任意workloadを追加しない。
  rollbackはこのmodeをpre-exec unavailableへ戻し、legacy fallbackを設けない。
  memory/preference/trust mutationなし。全観測acceptance_eligible=false/
  release_proof=false/direct_merge=false。

## 2026-10-03: 実切替のresume sourceを受動観測する

source-bound GPU診断でCONFIG入口・割当て/claim・親map・初期化関数戻り・
親UNMAP関数入口へ到達した。UNMAP戻りは未観測で、停止原因は未確定。
既存のvoluntary final queue sealが未掲載outgoingを拒否するため、void wakeの
無視だけをsource-loss修正の根拠にしない。新たなswitch/priority/retryは追加しない。

- Contract/state: actual committed predecessor kindを既存bounded scheduler traceへ
  引き継ぎ、current/preempt publicationとresumed source消費の完了後に観測する。
  passive atomic loadsからpreempt sourceのprev/other/none/in-flight/unknownと
  matching query claimの観測booleanだけを添える。QUERY/ACK/take、追加lock、
  token/PC/raw valuesを使わず、元のpublication/consumer順序を維持する。
- Scope: Kernelのresource multiplexing機構にある既存opt-in診断だけ。
  libOS proc statsはsourceの所在を公開しておらず、state=Runnableやcurrent_core=-1
  をeligibility/source証明にできない。新syscall/ABI/capability/permissionなし。
  disabled defaultと既存16384上限を保持し、PID/GPU固有policyを入れない。
- Completeness/invalidation: 複数atomicの非同期point observation。
  observed none/false、serial欠落、上限到達をsource/claim不在の証明にしない。
  primary KLog2のsame-run GPU progress/terminalと切り分け、serial textを
  acceptance/release/Issue closure判定に使わない。
  reviewed sourceと正式collectorのfinite inventory deltaのみ更新し、macro origins/
  source edges/Linux backflow no_growth|3/guard/gateを維持する。
- Effect/authorization: explicit user goalに基づくreversible owned local diagnostic。
  rollbackは一次回帰があればgit revert。helper/broker/固定hello-hotload/surface-captureは変更しない。
  memory/preference/trust mutationなし。acceptance_eligible=false、release_proof=false、
  direct_merge=false。GPU rendering/GTK/goal completionは未達のまま。

## 2026-10-03: 起動イメージのlow-block寿命をVMAと一致させる

fresh initial-image builderはallocator-owned2MiB low_blocksを登録していたが、
VMAを登録していなかった。native munmapは無関係の高位CONFIGページを外す場合も
VMAの無いlow_blocksを回収候補にする。実production metadata/coreでcode・stackが
回収されるredを確認した。GPU停止とのruntime因果はfresh runで別に確認する。

- Contract/state: actual live allocator identityを再検証し、staged cloneに
  descriptorと同じRW/optional XのUserBlockPoolOwned VMAとlow-block receiptを登録。
  失敗ならexact allocationを一回返却し、旧recordを保つ。成功したmetadataだけを
  allocation custodyとともに保持して、既存descriptor/TLBI transactionへ渡す。
- Unmap: 実LowUserBlock spansを4KiB leaf計画から分離する。全blockは既存の
  exact block preflight→descriptor/TLBI→exact freeへ進む。split未対応の部分指定は
  metadata変更前にEINVAL。metadata内部の部分range操作をruntime成功に扱わない。
- Scope: Kernelのallocation/mapping/resource lifetime mechanismだけ。
  libOSから隠れた起動recordを修正できないためKernel内で整合を取る。
  ELF/UI/GPU policy、権限、ABI、Root特例、retry/fallback/期限は追加しない。
- Tests/evidence: actual allocator-issued identity＋shared production recordの
  unrelated external unmap red、明示full-block/partial拒否/mixed4K・block・external/
  順不同receiptのproduction plan red。staged clone/旧ownership保持、wrong extent/
  class/overlap拒否、native builder wiring。out/review/initial-image-vma-20261003/。
- Invalidation: descriptor/provenance/identity不一致、allocation失敗、部分block、
  source/run/digest欠落、cleanup不明は成功にしない。source reviewはruntime proofにしない。
  failed EventTx global-slot fixtureの並行再利用検査とisolated resultも失敗履歴として保持。
- Effect/authorization: explicit user goalに基づくreversible local source/owned diagnostic。
  rollbackは一次回帰があればgit revert。helper/brokerと固定hello-hotload/surface-capture受入は変更しない。
  memory/preference/trust mutationなし。acceptance_eligible=false、release_proof=false、
  direct_merge=false。実GPU描画・GTK・desktop goal completionは未達のまま。

## 2026-10-03: child preparation失敗をexact stdoutで保持する

VMA修正後は実PREPAREDへ進むが、child device.prepareのexit4の後にfrontend期限が
失敗理由を隠す。既存exact-image stdout上に128byte GPE1診断frameを追加する。

- Contract: canonical14 PrepareError codes、full PID、spawn trace/seq、image digest、
  flags=7とreserved-zeroを保持。Ready/Control/ARM authorityを返さない。
- State: childは失敗を一回送って元のexit4へ進む。既存retirement拒否を迂回しない。
  frontendは断片を集め、exact inflight identityとcontrol未開始を確認し、既存Control
  invalidationのdetail0x10000|errorで原因を保存する。元のdeadline/reset予算を維持。
- Negative corpus: wrong PID/trace/seq/image、unknown error、partial/malformed/extra
  bytes、失敗後deadlineによる原因上書き、failureをReady/CPU-closeにする経路を拒否。
- codec/actual frontend/driver regression、
  必要gateとfresh fixed GPU診断。hotloadはregistry未登録とshared common impactで
  typed blockedならcold rebuildへ進み、hotload成功やlive proofを捏造しない。
- Effect/authorization: explicit goalによるreversible libOS/app diagnostic。
  新Kernel policy/syscall/permissions/secret/外部effectなし。rollbackは一次回帰ならgit revert。
  memory/preference/trust mutationなし。acceptance_eligible=false、release_proof=false、
  direct_merge=false。failure/retained resource/CPU-close/GPU/GTKの未達を成功にしない。

## 2026-10-04: 2root writerを一つの実CPU claimへ束縛する

- Failure owner: Kernelのexecution user-access機構。実GPU親PREPAREはEBUSYへ進み、
  同じCPUでscalar writerを2回取得するpairが第2CoreSlotBusyになるsource欠陥を確認。
  旧経路をshared production coreでそのまま再現したtestはexit101。
  latest runとの実分岐の因果は新しいsame-run診断で別に検証する。
- Contract/state: canonical順の2root/PID/incarnation/revision、実CPU/topologyを一つの
  move-only pairに保持。全member identity/nonceをprefix確保してからnonwaiting close。
  scalarの重複拒否を維持し、仮CPU・CAS省略・retry・予算緩和を使わない。
- Prefix failure: acquired rootをexact reopenし、未処理memberをclearしてから実CPU Empty。
  Busy/reader/stale/nonce枯渇の元errorを返し、Closingや独立member ownerを外へ出さない。
- Suffix: 全memberのreleaseを準備してからOpenを公開する。root nonceは各metadata清掃まで
  保持し、既知解放後のrootへ再書込みしない。全member後に実CPU Emptyを公開する。
  batch識別はclaimに保持し、次Preparingだけが上書きする。Empty後の清掃は禁止。
- Integration: member snapshotと実CPU epochを照合して両rootのEL0 returnを除外する。
  unregister/offlineもmember/実claimを確認する。one topology guard→one writer pair→
  既存one MappingLease batch→Proc pins→CAP/Runtimeの順序を保つ。NX/foreign MMIO census維持。
- Scope: libOSではprivate execution gate/topology ownerを構成できないためKernelの保護・
  資源多重化機構だけを変更。新ABI/syscall/authority、GPU protocol、scheduler policyなし。
- actual scalar red、shared pair正例、
  second busy/reader/stale/nonce枯渇、prefix unregister、両root return、wrong core、全release準備、
  batch epoch保持、Empty直後再利用、CPU identity drift、owner loss。重要な差分の読み取り専用レビュー、
  both production binary checks、必要gate、fresh fixed GPU run。成功したhostだけでliveを閉じない。
- Effect/authorization: explicit user priority1–3によるreversible local source/owned diagnostic。
  Kernel/shared impactはhotload対象外。feedback/cycleのtyped blockを保存し、work-queue/continuousは
  この局所根本修正では未使用。memory/preference/trust mutationなし。rollbackは一次回帰なら
  git revert。固定hello-hotload/surface-capture/helper/brokerを保全。acceptance_eligible=false、release_proof=false、
  direct_merge=false。GPU/GTK目標は未達のまま、次はsame-run PREPARE/CLOSE/退役を確認する。

## 2026-10-04: PREPAREの内部拒否を有界の診断で区別する

- State/evidence: af00e4faaのfresh capture-01（Kernel82ab26b5...）もControl6/detail3。
  N=2 scalar欠陥の修正だけではCPU-close未達。次の原因は推測しない。
- Contract: compile-time KAGIROI_IOMMU_PROBE_TRACE=1のときだけ、実Errを最大8件記録。
  段階1=pair、2=resource、3=install、100=Kernel NX、200+=censusの私有failure site。
  PID/CAP/PA/PC/secretを出さず、errno/Result・known cancellation・retained unknownを維持する。
- Custody: resource失敗の出力前にRuntime/CAP/pairを解放。censusはresident locksが
  Dropした後の私有errorから出力する。NXの実観測は戻った後だけ記録する。
  Kernel内部の拒否位置はlibOSのstatus-only syscallから読めないため最小診断機構とする。
- Proof: Kernelの新structured exportは追加しない。primary KLog2の失敗とsame-run
  run-meta/actual ELF/source SHAに束縛したlegacy serial fallbackとしてのみ扱う。
  text match、sample、agent説明をsuccess/authority/acceptanceにしない。
- Scope/gates: util AArch64 observer、private probe/fence、有限inventoryと本計画。
  Kernel/sharedはhotload対象外。feedbackと必要gate、両production binary compile、fresh固定
  90s guest/180s broker。deadline/retry/new syscall/permissions/device effectsを変更しない。
- effect_class=reversible local source/
  owned diagnostic guest、authorization_mode=explicit user priority1–3。rollbackは一次回帰時git revert。
  helper/broker、固定hello-hotload/surface-capture、Lean holdを維持。memory/preference/trust mutationなし。
  acceptance_eligible=false、release_proof=false、direct_merge=false。GPU/GTK completion未達。

fresh Kernel a611e743...のcaptureではcensus stage207→install拒否stage3を観測した。
実leaf数とpage_backings＋export数の不一致が拒否した条件であり、欠落mappingは未確認。
同じ任意診断へ[root role1parent/2target, actual leaf数, recorded数, export数]だけを追加する。
PID/PA/CAPやauthority、判定条件は変えず、same-run fallbackで原因を絞る。
GPU/GTK completion未達、false flags維持。

## 2026-10-04: retained protected endpointを実Frame censusへ束縛する

- State/evidence: Kernel8a1cb026...のfixed GPU captureでControl6/detail3が残る。
  same-run任意診断stage207はparent actual11932/recorded11928/export0を示す。
  boot originはProcMem/initial exportと別の実ownerでprotected4leafを保持する。
  sourceからの欠落候補であり、fresh native correspondenceは検証前。固定加算/PID例外は置かない。
- Contract: private resident Mutexの全slotをcanonical非待機借用し、ACTIVE/nonce/
  physical origin/cohort/member/登録bindingを検証。prefix guardはreservation→selector install、
  retirement claim→restore/terminalまで保持。readerは状態を変更せずHRTB内だけで実ownerを借用。
- Coverage: 全retained extentはFrame overlapを拒否する。実scan2rootと一致したprojectionだけが
  pinned contextと既存N=2 MappingLease batchによるactual journal/PTE/permission/allocation確認を
  経てleaf数を供給する。第三rootのPTEやscalar writer再取得は行わない。
  ordinary VMA/LowBlock/initial exportとのVA/PA重複とunexplained leavesを拒否する。
- Tests: 実registry leaseのhidden/visible/poison/terminal、binding drift、独立PTE authority、
  全physical extent/adjacent boundary/overflowを検査。production共通borrow coreで他slot、
  prefixbusy mutationzero、矛盾state、publication drift、stale ACTIVE reader対claim、
  同guard restore、異なるcohort/duplicate bindingを検査する。native接続のsource guardも保持。
- Exokernel: libOSではprivate root/PTE/allocator/RES custodyを観測できないため、Kernelの
  保護・隔離・資源寿命の最小機構のみ。新syscall/権限/GPU protocol/policyは追加しない。
- Verification: 両production binary、finite inventory、feedback/canonical cycle/必要gate、
  重要な所有権境界の読み取り専用レビュー、fresh90s guest/180s brokerを別結果として保存する。
  formatterがsource fenceを変えた78はpassにしない。descendant-containedの既存preexec blockを
  診断classへdowngradeしない。hotloadはKernel/shared変更で不可、work-queue/continuousは
  priority根本修正で未使用。
- Effect/authorization: explicit user priority1–3、owned reversible local source/diagnostic guest。
  helper他担当/固定hello-hotload-surface-capture/GT1unknown/Leanhold維持。rollbackは一次回帰時git revert。
  memory/preference/trust mutationなし。acceptance_eligible=false、release_proof=false、
  direct_merge=false。GPU DMA/描画/parent RAM退役/GTK完遂はこのsource修正だけでは閉じない。

## 2026-10-04: 実parent退役terminalを同runで回収する

0bd01117fのfresh Kernelc2351d73...はPREPARE/READY/CPU-closeまで通過した。
primary captureはout/review/protected-census-20261004/capture-01/、actual RAM cleanupもdone。
GPU描画/DMA/parent RAM退役を証明していない。旧CPU-close windowを親退役へ昇格しない。

新しい観測は既存のactual parent retirement cursor10/PhaseRetired（root RELEASE既知成功後）
から一回だけ既存GPU progress transportへterminal stage19を渡す。全10段階の既知成功を
最終ownerが確認した場合だけstatus0/ordinal9/completed10となる。callbackはowner lock外。
positive terminalもfirst failureと同様にFIFO tail coalescingから保全し、known unpublishedだけ
既存publisherが再試行する。unknown deliveryは再送せず、欠落はwindow期限でinvalidになる。
新opcode/照会によるeffect再試行やKernel state machineは追加しない。

Displayは実successful tracked GPU spawn replyのtrace/seq/fullPIDを最大1件だけ保持し、
そのterminalだけがreply後のbindingを使う。queue commitで消費し、重複/別PID/別run/flags/
欠落responseを拒否する。通常準備progressは元のinflightに限定する。frontendはexit0後も
terminalを待ち、CPU-closeとterminalの両方が同一PID/trace/seq/imageでKLog2へ届くまで
host ACK windowを閉じない。全progress historyのlosslessやrelease proofは主張しない。

Scope: abi progress canonical契約、既存Orchestrator退役/publisher、Display tracker/frontend、
xtask同windowのverifier/tests。本sliceはKernelなし、resource effect/custody順序は維持する。
feedback first、sharedABIのためhotload不可、
focused FSM/transport/codec negatives→必要gate→fresh fixed GPU90s/180sを分離する。
未達/blocked/未実行を保持し、同source全suite反復しない。helper/fixed-hello-hotload-surface-capture/GT1/Lean保全。
explicit user priority1–3によるowned reversible local source/診断のみ。rollback0bd01117fを
anchorに一次回帰時git revert。memory/preference/trust mutationなし。
acceptance_eligible=false/release_proof=false/direct_merge=false。実GPU DMA/合成/GTKは次の未達条件。

## 2026-10-04: 明示ArmClose modeを同actual jobへ接続する

81c1e0f09のfixed CPU runは親cursor10まで観測済み（Kernel7ae2ff91...、31chunk ACK、cleanup done）。
CPU runをARMへ遡及解釈しない。設計レビューは既存5CAP/実Frame/projection/fault windowで
Kernel ARM権限が成立し、host条件は同run workload admission/evidenceであると確認した。

新fixed CpuClose/ArmClose modeをGpuProbeRun→実loaded/admitted owner→one-shot dispatcherへ
不変に保持し、それぞれ唯一のcommandとwindowを選ぶ。二つを同じallowlistへ広げない。
ArmClose専用CLIは他selectorと排他、既存CPU用GDBをARMへ拡張せずpreexec拒否する。
Guestはmodeを依頼dataとしてstrict exact GPU image/一つのargvへ束縛する。generic hello/MMIOの
empty argv制約、実private ConsumerBoundSpawnRequest、ProcCap/保存5CAP/nonceを保つ。
wire mode/READY/host JSONからauthorityを作らず、CPU modeでARMを拒否する。

Parent Fenced→Armingを実effect前に消費し、既存640/ARM後は別OBSERVEのARMEDと
同nonce/backend/projection/guard/no fault payloadを確認する。unknown ARMは再発行しない。
CLOSEにもprivate一回attemptを効果前に消費する。ARM unknownから一回のowned CLOSEを
許すが、CLOSE syscall/OBSERVE/publication unknown後の二度目CLOSEは拒否する。
config V2/child待機page/Kernel syscall/rights/protocolは変更しない。queue投入/notifyはまだない。

Actual ARMED observation128bytesはoriginal spawnとactual ARM controlのtrace/seq/imageへ
束縛して既存response laneで運ぶ。専用publisherはknown unpublishedだけ同payloadを再publicationし、
unknownを保持して再送しない。Displayはactual successful jobとARM tracked request/replyを照合し、
ARMED record＋control responseの両方の後だけCLOSEへ進む。primary KLog2とhost windowは
ARMED→同nonce CLOSED→CPU exit→parent terminal→ACKを要求する。wrong/duplicate後は
sticky poisonでqueued positive値を消し、frontendは毎tick先にpoison/既存deadlineを確認する。

Kernel無しのlibOS/host state contract変更。
feedback first、shared ABIのためhotload対象外、focused実FSM/queue/codec/mode/期限/unknown負例、
production target/必要gate/critical source review→fresh固定ArmClose90s guest/180s brokerを分離する。
helper他担当/fixed-hello-hotload-surface-capture/GT1unknown/Lean holdは保全。rollback81c1e0f09、一次回帰時git revert。
explicit user priority1–3によるowned reversible source/guest diagnosticのみ。
memory/preference/trust mutationなし。acceptance_eligible=false/release_proof=false/direct_merge=false。
ARM source/host greenを実BME、normal DMA、negative fault、GPU合成/GTKの達成にしない。

## 2026-10-04: 実mapped commandの一回完了を同runへ接続する

固定MappedDmaCloseをhost admitted ownerからactual GPU jobまで保持する。
ExecutionDataV3はmodeを含む160bytesのdataのみとし、旧V1/V2は拒否する。
親W/子RのStageV2はWaiting0→actual Armed2→known Closed4をatomicにpublishする。
ArmedにはKernel観測のnonce/projection/guardを束縛し、新しい権限は与えない。
publicationはeffect前に消費し、unknownを再送しない。

子はBME offのprepare段階で実controlq0のGET_DISPLAY_INFO descriptorとavailを用意し、
actual Armed後にnotifyを一度だけ行う。notify単独をDMA開始時刻の証明にしない。
1秒/1000pollの単調期限内にused index1/head0/length408、response0x1101、FENCE1、
元spawn sequenceと同じfence、status/config generation不変を確認してresponse全体をhashする。
child clockとstage callback後clockの逆行・期限超過を拒否し、stable Armedごとにparkする。
response408bytesはVirtio1.2のctrl header24＋scanout16×24に従う。

CompletionV1はself-contained160bytesの診断データである。Displayはactual ARM応答、
ARMED observation、child completionの独立した到着順を許容し、全てのoriginal identity、
image、nonce、projection、mapping generation、fence一致の後だけCLOSEを許す。
final recordも同条件を再検査し、hostはKLog2 completion→same nonce CLOSED→
CPU exit→actual parent terminal→durable ACKを要求する。欠落・duplicate・lossは成功にしない。

現時点ではsource限定レビューaccept、
focused codec/実parent atomic writer/frontend到着順・負例/host windowは通過した。
native mapped DMA実行、normal DMA activation、negative fault/isolation、GPU実描画とGTKは未確認。
Kernel変更なし。Cargo.lockは同じsha2 0.10.8をchildへ追加する一件のみであり、
有限public surfaceとlock digestを更新し、collector/checkerやhelperの制約は変更しない。
shared ABI/config更新のためservice hotloadは対象外。必要gateとproduction build、
fresh fixed90s guest/180s brokerの実行を分ける。rollback74a0fe781、一次回帰時のみgit revert。
effect_class=owned_local_source_and_guest_diagnostic、authorization_mode=explicit_user_goal、
scope=fixed_mapped_gpu_command、evidence_root=上記、rollback_posture=retained_unknown_no_replay。
acceptance_eligible=false、release_proof=false、direct_merge=falseを維持する。

mapped commandのfresh capture-01はexit0。
actual used index1/head0/length408、fence7、nonce1/projection1/mapping26681の
response digest73183b0c9303500e018c7f8951210c51471c694b893031be54229e19d2ce5908を回収した。
同nonce CLOSED、parent terminal19/completed10、35durable chunks/ACK cursor3360、
exact QEMU snapshot identityとowned RAM cleanup doneを確認した。capture/qemu/cleanup errorは全てnull。
progress historyは74件の明示coalescing lossがありcomplete=falseを維持する。
capture digest=d055313318cc20ccd0a74e76c38166d9807836cd0de022266329e0dbddb5ce46。
これは固定mapped commandの実DMA観測であり、normal DMA activation、negative isolation、
GPU合成/GTK、parent RAMのgoverned proofではない。各proof flagはfalseのまま。
cycle-01はresolver基準のstaleによりexit78/LOCAL_GATES_NOT_ACCEPTEDで保全した。
新しいfinite resolver候補とlock digestを照合後、boundary-supplementはpassed。
必須descendant-containedはcontainerization_lifecycle_command_shape_invalidでpreexec78、
child/helper未起動を保持する。host回帰はxtask3169/common318/Kernel1191passed、
両production bin compileとprofile build passed。全suiteの再反復は行わない。

## 2026-10-04: 実2D scanoutと二つのdamageを固定列で観測する

07d78f1eaのmapped command観測を保全し、ScanoutClose code3をactual admitted owner、
exact --scanout-close argv、ExecutionDataV3のmodeへ束縛する。Kernel/権限は変更しない。
physical fenceはmapping/cache/execute変更を排除しFrame/rootをpinし、既存guest RAM RWは保持する。
子のprotocolは実used completion後のみcontrolq bufferを再利用し、一つのinflightを維持する。

GET_DISPLAY_INFO→CREATE_2D→ATTACH_BACKING→SET_SCANOUT→full TRANSFER/FLUSH→
patch TRANSFER/FLUSH→disable scanout→DETACH_BACKING→UNREFの11コマンドを固定する。
各avail/effect前にordinalを消費し、used index/slot/head/length24とunique FENCE応答を待つ。
ring slot8周回を処理し、unknownでは元effectを再送せず全ownerを保持する。
320×240 BGRA backingはactual mapped RAM offset16384内に限定する。80×60のpatchは範囲検査する。
二つの異なるframe digestと全10後続応答のtranscript digest、used final11をScanoutV1に残す。
これは実2Dデバイス出力の途中診断であり、CPU pixelをGPU合成の達成にしない。

childの既存absolute10秒deadlineをcallbackへ渡し、入口でmin(child_deadline,now+8000)を
一度作成する。GETと全後続effectに同deadlineを渡し、各待機はさらに1000msに限定する。
期限が切れた後は新notifyを行わず、callback終了後もclock逆行/期限を検査する。
Display/hostは既存actual ARMEDとmapped completionに加え、Scanout160のsame identity、
nonce/projection/mapping、異なるframe、11完成を要求してからCLOSE/parent terminal/ACKを閉じる。
bufferは各modeの固定最大長をappend前に検査し、旧modeの余剰出力も即sticky拒否する。

現在は実childqueue回帰9件、frontend15件、
host window1件、codec1件、strict admission7件が通過。native scanoutは未実行。
source reviewでは遅いARM時の共通期限不足を識別し、上記absolute deadlineへ修正した。
shared ABI/configのためhotload対象外。first feedbackのNO_FEEDBACK_ELIGIBLE_GATESはgreenにしない。
minimal local tests、両production compile、正規gate、重要source review、fresh90s guest/180s
broker、cleanupとowned commitの順とする。同source全suiteは反復しない。
effect_class=owned_local_source_and_guest_diagnostic、authorization_mode=explicit_user_priority_1_3、
scope=fixed_scanout_close、rollback_posture=07d78f1ea_and_unknown_retained_no_replay。
normal DMA fault/isolation activation、actualGPUcomposition/cursor/GTKinputは未達を維持する。
acceptance_eligible=false、release_proof=false、direct_merge=false。

fresh capture-01（Kernel31d1d3c63b1edb0663159169e6b0f6ae26ecfbe3419bcf0a9e6fc195570e90b1）はexit0。
actual11コマンドのFENCE completion、used11、二つの異なるframe digest、
scanout解除/backing解除/resource破棄、同nonce1/projection1/mapping26691の停止を回収した。
response transcript digest=5e32dea89b6d786d583a84cdfdc13fec600ca0743ee4c1634813d60bd04edd33。
parent terminal19/completed10、29durable chunks/ACK cursor2784、owned RAM cleanup done、
capture/qemu/cleanup error全てnull。capture digest40970f104ee631f5d6aaf1c16e109df1792669ca0a260d1a9c665a686379eff7。
progress coalescing loss74を記録しhistory complete=falseを保持する。
全local12gate passed、xtask3170/common319/Kernel1191passed、両production compile/profile build passed。
cycle全体はexit78/LIVE_REQUIRED_BUT_NOT_ACCEPTED、必須descendant gateはpreexec78で保全する。
actual2D command完了とGPU合成・GTK・formal live/releaseの未達を区別する。

## 2026-10-04: 同じactual ownerのcursor queueを固定列へ接続する

d766fe579の実scanout結果は固定履歴として保持する。新しい列はcontrol16要求とcursor3要求。
actual64×64 resource2のbackingをmapped RAM offset327680内で用意し、CREATE/ATTACH/
TRANSFERのFENCE完了後だけcursorqへUPDATE(20,20)、MOVE(60,40)、UPDATE(resource0非表示)を送る。
cursorの各known used completion後、resource2 DETACH/UNREF、その後scanout解除/resource1終了を行う。
cursorqは一つのrequest56 descriptorとused index/slot/head0/len0を照合し、
unknown/誤head/誤lengthで後続cleanup要求を追加せず元ownerを保持する。reset/retryなし。
既存absolute childdeadline/共通8秒を保持し、cursorも各1000ms内、avail前に時刻を再検査する。

Virtio1.2§5.7.6.10はNODATA応答を記す一方、選択中QEMU11.1系の
virtio_gpu_handle_cursorはupdate_cursor後virtqueue_push(...,0)だけを行う。
このfixed exact-QEMU診断は実used消費のみを観測し、response/FENCE成功を作らない。
QEMUはMOVEでもresource_idを表示条件へ渡すため、MOVEはresource2を保持し最終UPDATEだけ0で非表示にする。
別backendへの互換shimや自動fallbackにはせず、backend切替時に実contractを再確認する。
ScanoutV2は200bytes、control final16/cursor final3とcursor request/used列digestを含む。
旧V1全callerを置換しdual readしない。既存mapped completionのsame identity/nonce/proj/mapping、
停止/親terminal/ACKを全て要求する。CPU画像・cursor消費をGPU合成やphysical input証明へ昇格しない。

child10/frontend15/codec1/window1の局所test passed、
実cursorは未実行。Kernel権限/host admission/broker helper変更なし。shared ABIのhotload対象外、
requiredgate→fresh fixed90s guest/180s broker→cleanup→ownedcommitで閉じる。
加速substrateは最新capability診断でQEMU_VULKAN_TRANSPORT_UNAVAILABLEを再確認した。
UTMframeworkのvirgl/Metalリンクは候補情報のみ。sandboxinherit launcherを起動したり署名/権限を
変更せず、正式なbackend供給条件を確認する。normalDMA/input/GPUcomposition/GTKGPUは未完。
effect_class=owned_local_source_and_guest_diagnostic、authorization_mode=explicit_user_priority_1_3、
scope=fixed_cursor_scanout_close、rollback_posture=d766fe579_and_unknown_retained_no_replay。
acceptance_eligible=false、release_proof=false、direct_merge=false。

fresh cursor capture-01（Kernelc29fc6ee9864e95a101eb0537ab4a976e8fdc6bb9af491551740ebefeeb0aee6）はexit0。
実control16要求とcursor3要求、used16/cursor3、nonce1/projection1/mapping26697、
cursor digest1edc788ca85ed7c802a7f1de6acddd0dbd96b414774d5a805e58c83bd50c9410を回収した。
response transcript=fadb00da1341a9a55fce3edf5d89b0695545e24620c4cc74e4911a7930b6cfbd。
元2damage、両resource終了、same nonce停止、parent terminal19/completed10、29ACK/cursor2784、
ownedRAM cleanup done、capture/qemu/cleanup error全null。
capture digest=fefae1bd839205083bae14446f781ebd1bbc0fef1b7d92583f49993c7a329bc1。
progress loss74/history complete=falseを保持する。local8gate passed、xtask3170/common319passed、
profile build passed。wholecycle exit78/LIVE_REQUIRED_BUT_NOT_ACCEPTED、必須descendant preexec78。
これをcursor物理入力、実GPU合成、GTK GPU表示、通常DMA activationへ読み替えない。

## 2026-10-04: 実negative faultと停止後guard比較の縦接続

12ceaa025の実cursor/scanout結果を保全し、NegativeFaultClose code4をfixed jobへ追加する。
Kernelは既存fault windowのMAPPING reason訂正と局所負例だけを変更する。guardの実claim後に
親だけのRW/NX aliasを作り、全4096bytesを初期化して実読戻しをhashする。
guardはIOMMUの全retained domainで未mapped、actualFrame/root/fault windowを既存Kernelがpinする。
子はARM前までqueueを空に保ち、actualARMED stage後に安全なrequest RAMからguard IOVAへ
response descriptorを向け、一度だけavail/notifyを行う。NegativeAttempt64は要求発行データのみ。
usedやGPU responseは成功条件にしない。StageV2は維持する。

private exact ingressのFAULT_POLL登録はfixed1000ms/32回を保持し、重複登録で更新しない。
既存server normal pollは一回だけKernel OBSERVEし、lock内でPolling状態と回数を消費する。
syscallはowner lock外、suffixで同registration/nonce/未CLOSEを再確認する。前後のfresh Exokernel telemetry clockで
逆行・期限超過・失敗を拒否してownerを保持する。Pendingは再ARMや再notifyへ戻らない。
actualFaultObservedはraw24/digest、reason2(MAPPING)、ADDRESS有効、guard/endpoint/backend、ordinal/head<32を
照合する。QEMUが省略するWRITE bitは要求しない。head==ordinal-1も仮定しない。

同nonceのknown Kernel CLOSE後に全guardを再読・比較し、aliasのknown unmap後だけguardをrevokeする。
unknown CLOSE/unmapは保持して再送しない。fault直後の比較だけでisolationの終端にしない。
既存kind4をcanonical GpuObservationV2のArmed/FaultObserved/IsolationClosedへ置換する。
親の保存済み実観測を直接Displayへ送り、child stdout echoを親観測の代用にしない。
有限3枠queueはknown unpublishedだけ再出版し、unknownを保持する。
必要観測のknown publication完了前にpositive parentterminalを追い越させない。
Displayはactual original job/control inflightまたはsuccessful history、variant順序と原本一致を確認する。
frontendは登録応答＋親の実fault後だけCLOSE、親の停止後guard比較後だけ最終レコードを許す。
KLog2とhost windowは同ARM/fault/isolation/close/parentterminal/ACKを要求する。

host局所testとnative compileを経て実runを行った。
新clock負例、登録/Observed一回、親knownCLOSE→guard比較、frontend登録だけではcloseしない、
host欠落/二重fault/guard変化の負例が通過した。実runの失敗と現sourceの検証は末尾に記録する。
重要source reviewはproducer provenanceとpoll claimを識別し、上記direct kind4/一回claimへ修正した。
この試験は選択guardへの一回拒否であり、全メモリisolation/normal DMA activationの達成ではない。
shared ABIのhotload対象外。実runは必要gate/critical review後のfresh90s guest/180s brokerで行う。
effect_class=owned_local_source_and_guest_diagnostic、authorization_mode=explicit_user_priority_1_3、
scope=fixed_negative_fault_guard_close、rollback_posture=12ceaa025_and_unknown_retained_no_replay。
normalDMA/physicalinput/actualGPUcomposition/GTK window operationsは未完を維持する。
acceptance_eligible=false、release_proof=false、direct_merge=false。

初回capture-01は親のLinux clock syscall誤用で登録EIO、clockをnative Exokernel telemetry531へ
修正したcapture-02は登録成功後frontend deadlineで失敗した。両VMとowned RAM cleanupは完了し、
失敗runを保持する。実fault/isolationは未確認。一次仕様ではDOMAIN=1、MAPPING=2であり、
Kernel private windowが誤って1を要求していた。2だけへ修正し、整合するdomain1負例を追加した。
reserved[3]不正はpositive拒否、reserved1/undefined flagsはrawに保存する。Kernelはこの機構訂正のみ。
red→green Kernel fault12passed、親48/frontend16passed。最初の失敗を保存し、後のtimeoutで上書きしない。
独立Failure416のkind4診断終端は実OBSERVE status/呼出有無/原本snapshot/回数/時計を運ぶ。
未検証出力をfault成功と呼ばず、受信時はpositive closureを禁止する。unknown配送を再送しない。
その後のcapture-03（Kernel
ac10da2b746317851ef878f8fa099e94fe1c960b596b5d354f213750553bdd0d）はexit1。
実parentのOBSERVE status0、reason2、guard=actual address1713381376、ordinal1/head0、
raw24とdigestをFailure416へ保存したが、fault_state=INVALIDATEDであり正のfault閉鎖ではない。
29chunks/ACK cursor2784、VM終了・ownedRAM cleanup done、QEMU/cleanup errorなし。
capture digest=8c9d75af37827e952ca88837428864df29d4b0b675ecb9918a690ad3de553e55。
known CLOSE後のguard比較とparent退役は未到達であり、isolation成功にはしない。

QEMU11.1.1の[descriptor map](https://github.com/qemu/qemu/blob/v11.1.1/hw/virtio/virtio.c)と
[bounce buffer](https://github.com/qemu/qemu/blob/v11.1.1/system/physmem.c)は、
一つのdevice-write descriptorでmapとwritebackの複数translationを起こし得る。
一回のGET response要求を一件faultとする試験の前提を再検討する。実batch件数はまだ未観測。
重複head/ordinal欠落/foreign endpoint/unknown/lossの拒否は緩めない。
未使用cursor writable bufferのmap拒否だけへ変更して実write isolationを達成扱いしない。

現sourceのformat、boundary diagnostic157件＋wiring5件、両arch production binary compile、
Kernel1193pass/8ignored、doc-lint536docs/65edges、native profile buildは成功。
必須descendant gateはpreexec78で停止し、診断gateへのdowngradeで受入にしない。
Contract=GpuObservationV2 direct-parent diagnostic lane、State before=ARMED/FAULT_PENDING、
Missing transition=exact fault windowの正常Observedとknown CLOSE後guard比較、
Structured event=GpuFaultDiagnosticFailure、
Architecture escalation=一要求とfault列の対応を再定義する必要があり、現在の成功条件は維持する。
通常DMA/input/GPUcomposition/GTKWMsは未達である。

## 2026-10-04: 保持済みfault列のread-only audit

失敗診断をaefa39b59へ記録した後、後続faultの拒否を識別するためのAUDIT操作5を追加する。
ABI minor0x0020/aarch64 feature30、既存syscall640のRequestV1を使い、同じ5 CAPと
nonzero original nonceを要求する。CAP reader→Runtimeの既存順で、既に保持したwindow/queueを
2416-byte FaultAuditV1へコピーする。新しいMMIO読取、fault drain、DMA、reset、ARMは行わない。
Kernelは保護資源の保持済み観測だけを提供し、device protocol/policy/通常activationを追加しない。

observed/rejectedの実ordinalを別に運び、実last_used/count、queue invalidation/rejection metadata、
既存上限32の全backend/ordinal/head/raw24/digestを保存する。未使用recordはzero、
順序欠落・重複head・foreign backend・digest不一致を拒否する。
queue rejectionのdigestが未取得なら独立presence bitを0にし、hostはnullを表示する。
保持件数は発生総数ではなく、event queue飽和後の欠落や未記録の最初のinvalidate原因は未確認のまま残す。

親は元failureの実OBSERVE呼出後だけAUDIT試行を消費し、owner lock外で一回呼ぶ。
AUDIT errorは元failureから分離して保持し、再読や正のcloseへ進めない。
Failureの現行canonical wireは2832bytesで、旧416を全callerから置換して拒否する。
ARM144/fault320/isolation400、kind4 producer/job/controlの束縛とKLog2/ACK経路は維持する。
監査の不在・失敗・成功を区別し、成功時は元ARMのnonce/backend/PID/endpointと全rawを検査する。

Contract=FaultAuditV1/GpuObservationV2 failure、State before=retained original failure、
Missing transition=point snapshotだけでは後続rejectionを識別できない、
Structured event=既存GpuFaultDiagnosticFailureの実audit、
Architecture escalation=診断観測の拡張のみ。single-fault成功predicateと全拒否条件は変更しない。
effect_class=owned_local_source_and_guest_diagnostic、authorization_mode=explicit_user_priority_1_3、
rollback_posture=aefa39b59_and_unknown_retained_no_replay。
現時点の実audit回収は未実行、negative fault正常閉鎖とguard isolationは未完。
acceptance_eligible=false、release_proof=false、direct_merge=false。

fresh capture-04（Kernel
81bcf43f29a44e0c9bf5de46b06c728e1c3c8d6e40ddd3167fc3ed7dd656c54a）はexit1。
親の実AUDIT status0で32件の保持済みrawを回収し、ordinal1..32/head0..31と全digestを照合した。
observed ordinal1/rejected ordinal2、queue rejection used2/head1/length24であり、
同guardへの後続faultが一件windowを正当に無効化したと確認できた。
これは保持件数であって発生総数ではない。全recordはreason2/ADDRESS/同endpoint/guard、
digest5da2802506de0854dcdfbdbe7dc7456d6c6987d21ffc0f368b0f2077543bc43c。
一次KLog2のGpuFaultDiagnosticFailure一件（payload2832bytes）を公式trace queryで確認した。
停止直前のACKは28chunks/cursor2688。failure chunkはdurable rawとして保存したが、
失敗でACK前に停止しており、全trace閉鎖やfailure ACKを成功扱いしない。
VM/ownedRAM cleanup done、QEMU/cleanup errorなし。
capture digest=c6d755fd01227aa9ea49f7d56745f0dfc1a07eb09e31df45ffc6bd997467f150。

local cycleはABI rollback負例の旧literal001Fで停止した。そのテスト入力だけを0020へ更新し、
focused一件成功。実判定ルールは変更しない。未実行だったcommon320/Kernel1195、format、
boundary diagnostic157＋wiring5を補完し、両production compile/native profile buildも成功。
cycleのLOCAL_GATES_NOT_ACCEPTEDと必須descendant preexec78は履歴として保持する。
次はsingle effectのfault列を有限化する試験設計を行う。成功predicateを単に緩めたり、
cursor未使用WRITEのmap拒否へ置換してwrite isolation達成にしない。

次の診断は8d09dd973を起点に、guard向けWRITE descriptorを408bytesから1byteへ限定する。
これはユーザーが依頼したKagiroiのOS・デバイスドライバ開発である。所有するQEMUゲスト内の
実virtio-gpu/IOMMUと割当済みguard RAMを使い、DMA保護のnegative case、デバイス停止、
guard不変と資源退役を検証する。実行class・時限・singleflight・承認境界は維持し、
この開発目的の説明を承認レビュー回避や権限拡張に用いない。
意図的に不足するnegative応答バッファであり、有効なGET応答やcompletionではない。
QEMUのmapとwritebackが二回faultになる仮説を実auditで検証する。件数は未確認で、
既存single-fault成功predicate、重複head/loss/unknown拒否、時限と一回notifyは変更しない。
sourceを変えたfresh固定runだけを行い、結果を次の有限fault列契約の根拠にする。

fresh onebyte capture-05（Kernel
83ba943f582d6b3e4d4b326ef804cb1416cdd8eb135bcb11a3f0f6ac6d9e230b）はexit1。
actual AUDIT0/count2/last_used2、ordinal1/head0とordinal2/head1の同guard/reason2/raw24/digestを
回収した。現single-fault windowは2件目を拒否したままで、known CLOSEと停止後guard比較は未到達。
観測時の2件は停止後の最終件数の証明ではない。27chunks/ACK cursor2592はfailure前だけを指す。
VM/ownedRAM cleanup done、QEMU/cleanup errorなし。
capture digest=c69aa578a4d3159050bb4a83791d2a707173c2af3dba7b5ebc08312c9b4c433f。
child11/format/docs/boundary157＋wiring5/native profileは成功、feedbackはNO_FEEDBACK_ELIGIBLE_GATESで78。
実測した全2件とknown quiescence後の終端を要求する次contractを設計し、単純な上限変更で閉じない。

## 2026-10-05 保全したbounded-fault V2移行

State before: 上記single-fault failureと部分的なV2 ABI/WIPを保全。
Missing transition: 部分prefixから全件数到達、実endpoint停止と全UNMAP後のseal、
同じ5CAP/nonce/countに束縛されたclosed auditから親のguard比較への接続。
Request V2は104bytesでexpected_faultsを明示し、PREPAREで固定する。
NoFault(0)とExactFaults(1..31)だけを受け付け、未使用overflow bufferを一つ残す。
件数はKernelがGPU modeから推測しない。固定one-byte/QEMU診断の親が2を選び、
positive jobは0を選ぶ。ARM/OBSERVE/AUDIT/CLOSEで同じ件数と5CAPを照合する。

Observation V2は176bytes。Empty/Partial/PrefixComplete/ClosedSealed/Invalidated、
first ordinal/expected count/prefix count/last raw presenceを明示する。PrefixCompleteは
known CLOSEの代用にならない。FaultAuditV2は2432bytesで全raw/head/ordinal/digestと
frozen countを運ぶ。reserved1とdevice flagsは原本のまま保存し、permissionへ解釈しない。
親のkind4 envelopeはGpuObservationV3へ一括移行し、旧V2/V1 auditをdecodeしない。
fault2768/isolation2848/failure2864bytesは既存lane内で、各recordにauditを一つだけ運ぶ。

Kernelは元の全prefixと5authority identityをClosingへ保全する。
CPU cutover -> 実reset/status0/BME-off/readback -> late drain -> 既存fault監視付き全UNMAP
-> final drain/full-prefix照合/seal -> Runtime解放 -> 実Frame fence退役の順を維持する。
private sealed audit ownerはKnownProbeHardwareTerminal/RetiredProbe/ClosedProbeへmoveし、
後続live queueから再構成しない。Closing failureは読み取り専用auditを保持し、ARM/CLOSEを
復元・再送しない。closed AUDITは元5CAP/nonce/countをfreshに認証し、target/guard退役前だけ読む。

親は全prefix audit -> known Kernel CLOSE -> ClosedSealed audit -> 全記録一致 ->
actual guard reread/hash一致 -> Isolation -> childClosed publicationとする。
Structured event: 同run KLog2のGpuFaultObserved/GpuIsolationClosed/GpuFaultDiagnosticFailure、
kind4 transport、ACK cursor、parent terminal。Completenessは全件数・全raw digest・unique head・
順序・同run identity・durable ACK・known resource retirementで閉じる。
Invalidation: count/nonce/custody drift、partial/missing/extra/duplicate/loss、bad raw/digest、
late unexpected fault、unknown stop/unmap/copyout/publication、final audit drift、guard不一致。
Legacy/fallback excluded: serial、snapshot、host green、PrefixCompleteだけの成功判定。

selected QEMUの同期translation/fault publicationというbackend条件はrun executable/source
bindingと共に診断記録へ残す。任意のphysical hardwareの将来fault不在は主張しない。
ordinary DMAのactivation/正常binding ingress/Input/GTK/GPU accelerationは引き続き未達。
fixed hello-hotload/surface-capture、元のfailed capture-04/05、held negative/Lean条件は再実行・昇格しない。
effect_class=owned_local_source_and_bounded_guest_diagnostic。
authorization_mode=explicit_user_20261005_preserved_iommu_v2_completion。
rollback_anchor=52fc030ec。
hotloadはKernel/ABI/shared runtime/xtask変更で不適格。work-queue/continuousは手動の有限移行。
resident/permission/trust/memory mutationなし。acceptance_eligible=false/release_proof=false/direct_merge=false。

## 有限フレーム更新 FrameCycleClose の契約

- `abi::gpu_arm::Mode::FrameCycleClose`（code 5、child argv `--frame-cycle-close`）は既存 exact GPU image・PCI endpoint・親の5CAP/RAM/fence/ARMを使う一回の固定jobであり、権限や実行classを追加しない。
- 定数は `libraryOS/common/src/virtio/gpu_probe/scanout.rs` を正とする: 320×240 BGRA backingへ `FRAME_CYCLE_COUNT=12` frameを `FRAME_INTERVAL_MS=100` で描く。control要求数は `command_count = 12 + 2×frame_count`（本modeで36）、cursor要求は3。
- 各TRANSFER/FLUSHの実FENCE完了後だけ次frameへ進む。frame 2以降は2枚の80×60 RAM surfaceをguest CPUでalpha合成する（`composition=guest_cpu_alpha_blit`）。GPU合成ではない。初回2frame・cursor3要求・両resource退役はScanoutCloseと共通で、child期限・共通8秒・各要求1000msは拡大しない。期限後のnotify・再送はせず、effect ordinalはavail前に消費しunknownを再送しない。
- recordは `ScanoutV3`（256 bytes、version 3）だけをdecodeする。`canonical()` はmode、`used==command_count`、`frame_count`、cursor_used=3、異なるfirst/second frame、全frame digest列、応答digest、非零nonce/projection/mappingと、本modeでは `last_present_ms - first_present_ms >= 11×100` を要求する。
- 画像観測（`xtask/src/qemu/run_parts/gpu_scanout_visual.rs` の `ScanoutVisuals`）はrunner所有QMPでfixed deviceの `screendump` だけを最大 `MAX_SAMPLES=256` 回、100ms間隔で行い、caller指定のQMP・画像path・deviceを受け付けない。状態は `Capturing -> QuiescedForQuit`（runnerのquit callbackがQMP quit前に一回遷移）または `Invalidated` で、quiesced/invalidated後は観測effectを発行せず、Invalidatedをquiescenceで正常化しない。
- 画像record `kagiroi.gpu_scanout_images_diagnostic.v1` はprimary verdictを変えず、`role=diagnostic_fallback`、`acceptance_eligible=false`、`release_proof=false` とする。serial substring・CPU画面・screenshotをGPU/release proofへ昇格しない。

## ゲスト VirGL clear/readback 命令契約

- 実装は `libraryOS/displayos/src/drivers/virtio/gpu/virgl.rs` の `ClearReadback`（一回のattempt、outstanding commandは常に一つ）。moduleはDMA・queue・IRQ・実行権限を付与せず、既存PCI GPUのcontrolq ownerが全てを供給する。Kernel/ABIは変更しない。
- 前提: `GpuRenderPathV1::VirglClearRequired` のときだけ `VIRTIO_GPU_F_VIRGL` を必須featureにする（既定 `Cpu2d` は不変）。capset 1 / version 1 / 308 bytes（`CAPSET_BYTES`、`virgl_caps_v1`）とBGRAのrender format maskを要求し、不一致は `UnsupportedCapset` / `UnsupportedFormat`。
- 順序（`Phase`）: `CapsetInfo -> Capset -> CreateContext -> CreateResource（8×8 BGRA） -> AttachBacking（単一・4 KiB aligned backing） -> AttachContextResource -> Clear -> Readback -> VerifyPixels -> DetachContextResource -> DetachBacking -> UnrefResource -> DestroyContext -> Closed`。全段を同じlifecycle generationに結ぶ（不一致は `WrongGeneration`）。
- wireはlittle endian。各fenceは非零かつ単調増加（`WrongFence`）。応答はtype・長さ・fence・context idをpending commandと照合し、`0x1200..=0x1205` は `DeviceError`。
- clearはGPUのCLEAR命令で行いCPU fillしない。readback後、既存framebuffer arena先頭 `PIXEL_BYTES`（256 bytes）の全画素をBGRA不透明赤 `[0,0,255,255]` と照合する。counterだけでは描画を証明しない。
- controlq接続（`virgl_runtime.rs`）は実notify/used receipt、head 0、expected used index、fenceを必須とし、12 queue操作と1回の画素検査に限定してretryしない。失敗・誤応答は `Phase::Unknown` とし、pending commandを保持して再発行しない（回復は既存GPU close FSM）。
- 結果 `VirglClearReceiptV1`（generation、context/resource id、clear/readbackのfenceとused index、pixel BGRA digest）は事実記録でありacceptance/releaseを付与しない。native corpus green、host Metal probe、CPU 2Dはguest GTK/GPU accelerationやacceptance/release proofを閉じない。
