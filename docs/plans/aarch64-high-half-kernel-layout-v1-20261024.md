---
doc_id: PLAN-AARCH64-HIGH-HALF-KERNEL-LAYOUT-V1-20261024
type: design
status: draft
title: aarch64のKernelコード・永続データ・スタック・例外基盤をTTBR1管理領域へ集約し、通常のTTBR0からKernel identityを除去する
version: 2026-10-25.4
owner:
  - kernel
  - proof
  - xtask
source_of_truth: docs
applies_to:
  - kernel/linker-aarch64.ld
  - kernel/src/arch/aarch64/mmu.rs
  - kernel/src/arch/aarch64/paging.rs
  - kernel/src/arch/aarch64/paging/kernel_alias_core.rs
  - kernel/src/arch/aarch64/entry.rs
  - kernel/src/arch/aarch64/exception.rs
  - kernel/src/arch/aarch64/el1_stack_core.rs
  - kernel/src/arch/aarch64/usermode/context.rs
  - kernel/src/arch/aarch64/usermode/copy.rs
  - kernel/src/aarch64_mmu_config_contract.rs
  - crates/kagiroi_artifact_stream_host/src/lib.rs
  - crates/kagiroi_artifact_stream_host/src/initial_export_authority.rs
  - crates/kagiroi_artifact_stream_host/src/stop_verdict.rs
  - xtask/src/qemu/run_parts/prelude_helpers.rs
  - xtask/src/qemu/run_parts/mac_graphics_capture.rs
  - docs/specs/abi.md
related_tests:
  - kernel/src/arch/aarch64/paging.rs
  - kernel/src/aarch64_mmu_config_contract.rs
  - xtask/src/qemu/run_parts/prelude_helpers.rs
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
# aarch64 高位 Kernel layout V1 設計案（改訂 4）

## 0. 要約

aarch64 の Kernel は現在、物理 identity の低位（`0x4008_0000` 起点）で実行し、user の TTBR0 root に Kernel が生存するための mapping を同居させている。本書の目的は、Kernel のコード、永続データ、EL1 スタック、例外基盤を TTBR1 管理領域へ集約し、通常の TTBR0 から Kernel identity mapping を除去して、Kernel の実行をプロセスごとに切り替わる TTBR0 の内容から独立させることである。

VA 領域の分類、CPU の実行特権（EL0 / EL1）、実効アクセス権（AP、UXN、PXN）、実行主体の同一性（PID、root、incarnation、revision）は、それぞれ別の契約として維持する。「VA の半分で EL0 か EL1 かが決まる」とは主張しない。高位に置いただけで EL0 から見えなくなるわけではなく、EL1 から低位 user mapping を読むことも可能である。

本書は設計案であり、実装・受入・release proof を主張しない。`acceptance_eligible=false`、`release_proof=false`、`direct_merge=false` を固定する。改訂 2 と改訂 3 は、初版への読み取りレビュー（§10）を反映したものである。

## 1. 現状（2026-10-24 の code から）

| 項目 | 現状 | 根拠 |
| --- | --- | --- |
| Kernel の link と実行位置 | `KERNEL_PHYS_BASE = 0x40080000`、低位 identity から実行 | `kernel/linker-aarch64.ld`、`paging.rs` の parked root コメント |
| 高位 DRAM 別名 | `KERNEL_PHYS_OFFSET = 0xffff_8000_0000_0000`、L0 index 256。既に `user=false` で生成され、実行は不可 | `paging.rs`、`paging/kernel_alias_core.rs` |
| TTBR と TCR | boot 時に TTBR0 と TTBR1 へ同じ L0。T0SZ = T1SZ = 16（変換領域 2^48）、TG 4 KiB、IPS 40 bit、TBI0 有効 | `mmu.rs`、`aarch64_mmu_config_contract.rs` |
| user root | 各 user root が `L2_KERNEL_DRAM_IDENTITY` を継承。Kernel 専用 MMIO（GIC `0x0800_0000`、PL011 `0x0900_0000`）は継承しない | `paging.rs` |
| libOS への Device mapping | 対象 user VA を検証した後、`userhi12_page_desc_4k(pa, perm, device=true)` で明示的に作る。OrchestratorOS は MMIO の ProjectRequest を発行する | `paging.rs`、`libraryOS/orchestratoros/src/iommu_bootstrap/input_self_mmio.rs` |
| current identity の無い core | Kernel identity だけの `PARKED_TTBR0_TABLE`。core ごとに transition の atomic 4 本 | `paging.rs` |
| Kernel から user memory への access | 2 経路。(a) `with_ttbr0_for_pid` で対象 TTBR0 を設置、(b) `PreparedUserReadAddressSpaceV1` で root を pin して software walk し、PA の高位別名 `phys_to_virt(pa)` から copy（TTBR を変えない） | `usermode/context.rs`、`usermode/copy.rs` |
| user VA の判定 | `untag_user_addr` で tag を除いた後、`addr & 0xFFFF_8000_0000_0000 == 0`。受理されるのは下位 47 bit | `usermode/copy.rs` |
| 既存の address 型 | `PhysAddr`、`KernelVirtAddr`、`kernel_virt_to_phys`、`phys_to_virt` が存在。適用範囲は一部 | `paging.rs`、`entry.rs` |
| 借用状態 | `pid` と `ambient_current_pid`、`installed_raw_ttbr0`、`predecessor`、対象の pin を別 field で保持 | `usermode/context.rs` |
| EL1 stack と vector | Kernel image 内（低位 identity）。VBAR は `__vector_table` の link address | `linker-aarch64.ld`、`exception.rs` |
| 物理 allocator と heap | `__boot_stack_end` の値を物理予約領域の末尾として使用。`heap_phys as *mut u8` を allocator へ渡す | `entry.rs` |
| host の起動前検証 | `physical_address != virtual_address` を拒否。stack symbol を `0x4000_0000..0x8000_0000` の低位物理範囲として検査。`__boot_stack_end` を loader の物理配置に使用 | `xtask/src/qemu/run_parts/prelude_helpers.rs` |
| host の RAM 読取 | symbol VA から `RAM_BASE 0x4000_0000` を直接減算。RAM base 定数は host に 6 定義 | `kagiroi_artifact_stream_host`、`mac_graphics_capture.rs`、`gio_probe_observer_reader.rs` |
| 停止 verdict | lock owner の読取は optional で、`coverage` は core 分類だけから計算される | `crates/kagiroi_artifact_stream_host/src/stop_verdict.rs` |
| x86_64 | Kernel は `0xffffffff80000000` の高位、user は低位 | `kernel/linker.ld`、`docs/specs/abi.md` |

## 2. 区別すべき 4 つの概念

1. **VA 領域の分類**: TTBR0 の変換領域か TTBR1 の変換領域か。TCR の T0SZ と T1SZ が決める。
2. **CPU の実行特権**: EL0 か EL1 か。例外 vector と SPSR が決める。
3. **実効アクセス権**: page entry の AP、UXN、PXN と PAN の有無が決める。高位化しても必要。
4. **実行主体の同一性**: どの PID のどの root、incarnation、revision のために処理しているか。

現行 layout のややこしさは、1 と 2 を同一視できず、3 が root の切替ではなく entry bit に依存し、4 が複数の台帳に分かれていることにある。高位化で整理できるのは 1 と、「Kernel の生存が TTBR0 の内容に依存する」という構造である。2 と 3 と 4 の契約は高位化後も残す。

### 2.1 47 bit と 48 bit

T0SZ = 16 なので TTBR0 の変換領域は 2^48 byte である。一方、現行 mask は下位 47 bit だけを受理する。`0x0000_8000_0000_0000` から `0x0000_ffff_ffff_ffff` は TTBR0 の変換領域内だが mask は拒否する。したがって「mask と TTBR0 の範囲が一致する」とは言えない。

本書では **user ABI の VA 範囲を下位 47 bit に据え置く**。「48 bit の hardware 変換領域のうち、Kagiroi の user ABI は下位 47 bit を使用する」と `abi.md` に明文化する。TCR と user ABI の範囲は高位化と同時に変更しない。

### 2.2 TBI0

TBI0 が有効なため、tag の除去（`untag_user_addr`）と、除去後の範囲検査を分けて仕様に固定する。新しい `UserVa` はこの 2 段を継承する。

## 3. 目標 layout

- **TTBR1**: Kernel の text、rodata、data、bss、EL1 stack、vector、DRAM の linear map（`KERNEL_PHYS_OFFSET + PA`）、Kernel 専用 MMIO。Kernel は boot の trampoline を除き TTBR1 管理領域からだけ実行する。
- **TTBR0**: プロセスごとの許可された mapping のみ。Kernel identity と Kernel 専用 MMIO の暗黙継承は禁止する。capability と endpoint の契約によって明示許可された libOS の Device mapping は維持する。
- **低位 identity は boot 専用**: MMU 有効化のための identity は、各 CPU が高位へ移った後に外す。共有 bootstrap table の破棄は、全 CPU の完了を確認してから別に行う。
- **idle core の TTBR0 は空 root**: parked identity table は不要になる。`EPD0 = 1` は TLB miss 時の walk を禁止するだけで既存 TLB entry を失効させないため、初期移行では採用せず、空 root と既存の TLBI・barrier・完了確認の契約を保つ。

高位領域の属性:

| 高位領域 | EL0 | EL1 読書き | EL1 実行 |
| --- | --- | --- | --- |
| text、vector | 不可 | RO | 可 |
| rodata | 不可 | RO | 不可 |
| data、heap、stack | 不可 | RW | 不可 |
| DRAM linear map | 不可 | 用途に従う | 原則不可 |
| Kernel 専用 MMIO | 不可 | Device 属性、必要権限 | 不可 |

同じ PA を指す別名も含めて W^X を検査する。2 MiB block 内に text と書込み可能 data が同居する場合は、section 境界の整列か 4 KiB 単位の mapping を選ぶ。

成立させる不変条件:

1. handoff 後、EL1 の code は TTBR1 管理領域からだけ実行される。
2. user root は Kernel identity を含まず、EL1 専用の AP bit を持つ entry を含まない。許可済み Device mapping は含みうる。
3. Kernel から user memory への access は、既存の 2 方式（TTBR0 設置、pin した walk と高位別名）のどちらでも、同じ前段の許可契約（§4）を通る。
4. `UserVa` は tag 除去と下位 47 bit の範囲と加算 overflow を保証する。mapping、権限、memory 属性、世代と寿命の有効性は別に検査する。

## 4. 契約

- **address 型**: 既存の `PhysAddr`、`KernelVirtAddr`、`kernel_virt_to_phys`、`phys_to_virt` を正とし、適用範囲を広げる。`addr_of!(STATIC) as u64` や `heap_phys as *mut u8` のように VA と PA を直接混ぜる箇所はすべてこの型と変換を通す。
- **`UserVa`**: tag 除去後の値が下位 47 bit に収まり、長さとの加算が overflow しないことだけを保証する newtype。copy、query output、waitset memcpy、entry resume の個別判定をこれに置き換える。
- **copy の許可契約**: コピー可能 = 範囲が有効 ∧ mapping と権限が有効 ∧ 許可された memory 属性（通常の memcpy は RAM のみ、Device mapping は拒否） ∧ 対象の世代と寿命が有効。現行 code が区別している検査を維持し、実アクセス方式は 2 つのまま、前段の契約を共通化する。
- **借用状態**: current PID（誰の実行として処理しているか）、installed root（今 CPU に設置した address space）、predecessor（借用終了後に戻す先）、raw TTBR0（register 値の同一性）、pin と revision と incarnation（対象が解放・再利用・置換されていないか）、transition と失敗状態（切替中か、復元失敗で続行不能か）を別の値として保存し続ける。「実行主体 A、設置中 B」は高位化後も発生する。台帳の保存先と遷移 API の整理は本書の範囲外の別変更とし、異なる意味の状態を 1 つの値へ潰さない。
- **host の address 変換**: `PA = p_paddr + (VA − p_vaddr)` を対象範囲を含む PT_LOAD ごとに適用し、`RAM backing 内の位置 = PA − RAM base` を共通 backend 1 つで行う。全 PT_LOAD の offset が一致すると検証できた場合だけ単一 offset へ簡約する。BSS と NOLOAD stack は file 上の byte 数では検証できないため `p_memsz` で扱う。PT_LOAD で変換できるのは ELF 内の symbol と静的 stack だけである。heap など ELF 範囲外の Kernel VA（たとえば `Arc<Mutex<_>>` で動的生成される `UnixStreamPair` の lock）は、同 run に束縛した linear-map 契約（`VA − KERNEL_PHYS_OFFSET`）と RAM 範囲検査、または TTBR1 の page-table walk で PA へ変換する。共通の読取 API はこの 2 種を内部で区別し、どちらにも当てはまらない address は `unmapped` として保存する。PC と LR の symbolization は高位 VA のまま高位 ELF の symbol と照合し、RAM から frame を読むための変換と分ける。
- **停止 verdict**: lock address や stack などの実行時 pointer も VA として記録されるため、同じ読取 API を通す。lock は静的（ELF 内）にも動的（heap 上）にもあるため、ELF 範囲外の address は linear-map 契約か page-table walk で解決する。待機 lock が記録されているのに owner を読めない場合は `coverage=complete` にしない。

## 5. 影響範囲

| 領域 | 変更 |
| --- | --- |
| linker | VMA を `KERNEL_PHYS_OFFSET + 0x40080000` に、`AT()` で物理 LMA を指定。EL1 stack と vector も高位。低位 trampoline は別 section |
| boot（`entry.rs`、`mmu.rs`） | MMU 有効化前の処理は bootstrap 用 PA で完結。TTBR1 に高位 root、TTBR0 に boot identity を設置して同期。assembly の戻らない handoff で高位 PC と高位 SP へ移る。高位 VBAR、通常 stack、緊急 stack を成立させる。CPU ごとに低位依存の終了を確認して通常 root か空 root へ。secondary も同じ契約 |
| 物理 allocator、heap、stack geometry | `__boot_stack_end` の VA と予約 PA を分離。heap を永続的な Kernel VA で初期化。stack の CPU 用 VA 範囲と物理保護範囲を区別 |
| 例外（`exception.rs`） | VBAR を高位に。EL0 と EL1 の区別は従来どおり |
| paging（`paging.rs`） | L0 を TTBR1 用と user 用で分離。`L2_KERNEL_DRAM_IDENTITY` の継承と `kernel_alias_core` の低位別名を削除。高位 text と vector に実行可能 mapping を明示。user entry の nG と ASID の見直しは別変更 |
| usermode（`context.rs`、`copy.rs`） | 2 つの access 方式を残し、前段の許可契約を共通化。`UserVa` を導入 |
| 停止記録と witness | `KAGIROI_*` static と実行時 pointer は高位 VA。host は ELF 内の address を PT_LOAD ごとの変換で、heap など ELF 範囲外の address を linear-map 契約か TTBR1 walk で PA に変換する |
| host（`prelude_helpers.rs`、`initial_export_authority.rs`、reader） | `physical_address == virtual_address` の要求を高位 VMA と物理 LMA の契約へ変更。stack の低位範囲検査と `__boot_stack_end` の物理配置を分離。RAM base の 6 定義を 1 つの backend に |
| DMA と IOMMU | PA と DMA 側の契約は不変。CPU 側の pointer と予約領域計算に残る VA = PA 前提を Phase 1 で監査 |
| x86_64 | 不変。`abi.md` の aarch64 表に layout と 47 bit ABI を追記 |

## 6. 段階と確認

各 phase は native test、format-check、両 production bin（`--bin kagiroi_kernel --features kernel-build`、両 arch）、inventory と docs を通し、live は既存 fixed GTK 導線で新 source 1 run / retry 0 とする。

| 段階 | 実施内容 | 次へ進むための確認 |
| --- | --- | --- |
| 0 契約の修正 | VA と特権の区別、47 bit ABI、tag、許可済み MMIO、copy の 2 方式を `abi.md` と本書に明文化 | 現行 ABI、権限、寿命契約との対応が説明できる |
| 1 PA / VA 境界の準備 | 既存 address 型を拡張。allocator、heap、stack、loader、host 読取を整理。VA = PA 前提箇所を inventory rule で数え baseline を固定 | 高位 VA を PA 用途へ直接渡す経路を特定・処理できる |
| 2 高位実行 | linker、戻らない handoff、高位 SP と VBAR、実行属性、raw image 検証を変更 | 全対象 CPU が高位で実行し、例外、割込み、緊急 stack が成立する |
| 3 通常 root の分離 | user root から Kernel identity を外し、idle は空 root へ。TLBI 契約は維持 | 正常な user mapping と許可済み MMIO が動き、旧 TLB による access が残らない |
| 4 低位依存の撤去 | CPU ごとの完了を確認し、不要な低位 mapping と table、`PARKED_TTBR0_*` を撤去。切替の所有権、復元検証、TLBI 完了、失敗後の続行禁止は後継機構ができるまで残す | heap、copy、診断を含め低位 identity に依存しない |
| 別変更 台帳整理 | 実行主体、設置 root、借用前状態、pin、失敗状態を保存したまま保存先と遷移 API を整理 | A 実行中 / B 借用中、exec と終了の競合、復元失敗の契約を維持する |

移行を確かめる検証:

- 境界値: 47 bit と 48 bit の境界、tag 付き VA、範囲加算 overflow。
- 保護: EL0 から Kernel 高位領域へ access できない。EL1 が user page を命令として実行できない。
- 古い変換: user VA を一度 access して TLB に載せた後、idle 移行で利用できなくなる。
- 全 CPU: PC、SP、VBAR は高位。page table descriptor と物理予約範囲は PA として正しい。
- 正当な機能: 許可済み MMIO、2 つの copy 方式、heap、通常と緊急の stack が維持される。
- host と診断: 高位 ELF と低位 trampoline を正しく load と検証でき、停止 record、lock owner、待機関係を読み出せる。
- 性能: 既存 baseline に対して起動時間、初回入力、TTBR 書換と TLBI の回数を比較する。

## 7. 範囲・境界・停止条件

- effect_class=`aarch64_kernel_high_half_layout_design`、authorization_mode=`design_proposal_pending_user_approval`、rollback anchor=`8983190d5`。
- Exokernel 境界: 変えるのは address space の構成という最小機構であり、policy、retry、fallback を追加しない。libOS の user VA 契約（service heap window、mailbox、ring、許可済み MMIO）は不変。
- Pre-Maturity policy: 低位実行と高位実行の dual path を残さない。trampoline は boot 専用で、CPU ごとの handoff 後に外す。
- 高位化と同時に変更しないもの: TCR の T0SZ と T1SZ、user ABI の 47 bit 範囲、nG と ASID の運用、EPD0 の採用、台帳の統合。
- 停止条件: 両 production bin の compile 失敗、fixed GTK live の退行、停止 verdict の `UNEXPLAINED_STOP`、inventory baseline の増加が出た場合は当該 phase を止め、一次 artifact と理由を共有する。

## 8. リスクと未決

- handoff: 現行 primary は Rust 関数の途中で `init_mmu()` を呼び処理を続ける。高位 jump だけを足すと保存済み LR、FP、stack 上の pointer に低位 address が残る。戻らない assembly handoff で高位 PC と SP へ移る形を固定する。
- 実行属性: 高位 mapping をまとめて実行可能にせず、§3 の属性表に従う。
- TLB: user root から Kernel entry を外すと、現在 global 扱いの entry に nG と ASID が必要になる可能性がある。shootdown sequence（`INNER_SHAREABLE_TLB_SHOOTDOWN_SEQUENCE_V1`）を再検証する。空 root へ替えた場合も旧変換が残らないことを確認する。
- host: 高位 segment と低位 trampoline の offset が異なりうるため、PT_LOAD ごとの変換を基本形にする。
- 停止診断: lock address を VA として記録して PA として読む現行経路は高位化で RAM 範囲外になりうる。heap 上の lock は PT_LOAD では解決できないため、linear-map 契約か page-table walk の経路を host に用意する。coverage 計算に owner 読取の成否を含める。
- 性能: 定常時の TTBR 操作回数を増やさないことを目標とし、実際の影響は TLBI 範囲、mapping 粒度、copy 経路を確定した後に既存の起動と入力 baseline と比較して判断する。GTK 起動や初回入力の高速化効果は現時点では確定していない。
- 本書の影響件数は Phase 1 の inventory で確定する。現時点の数値は grep の概算である。

## 9. 完了条件と rollback

- 完了: §3 の不変条件 4 つが inventory rule として fail-closed に検査され baseline 0、Kernel が TTBR1 管理領域からだけ実行し、user root に Kernel identity が無く、parked root と低位別名が削除され、host が PT_LOAD ごとの変換を通し、fixed GTK live と停止 verdict が従来と同等に閉じ、§6 の検証がすべて通った時点。
- rollback: 一次情報で回帰を確認した場合だけ、`docs/ops/runbooks/rollback-runbook.md` に従い phase 単位で `git revert` する。低位実行への復帰は revert によってのみ行い、並存はさせない。

## 10. 改訂履歴

- 2026-10-24 初版: 「VA の半分で EL0 / EL1 が決まる」を目的に置いていた。
- 2026-10-24 改訂 2: 読み取りレビュー（code 変更、build、QEMU 実行なし）を反映。目的を「Kernel の実行を TTBR0 の内容から独立させる」に置き直し、VA 分類・実行特権・実効アクセス権・実行主体を別契約として明記。47 bit と 48 bit の不一致、TBI0 の 2 段処理、libOS の明示 Device mapping の維持、copy の 2 方式、借用状態の保存、host の `p_vaddr == p_paddr` 要求と PT_LOAD ごとの変換、停止 verdict の lock owner 条件、EPD0 の扱い、性能主張の弱め、phase の順序（PA / VA 境界の準備を高位実行の前へ、台帳整理を別変更へ）を修正。レビューの根拠は §1 の各行で code 上の位置を再確認した。
- 2026-10-24 改訂 3: 追加レビューを反映。heap 上に動的生成される lock（`kernel/src/compat/linux/prelude_state.rs` の `Arc<Mutex<_>>`、`UnixStreamPair`）の実行時 VA は ELF の PT_LOAD では変換できないため、§4 の host 契約を「ELF 内は PT_LOAD、ELF 範囲外は同 run 束縛の linear-map 契約か TTBR1 walk」に補い、§5 と §8 を追従させた。
- 2026-10-25 改訂 4: §12 に進捗節を追加し、§6 の段ごとに状態と、code で確認した未着手の根拠を記した。本文の設計は変えていない。

## 11. 関連文書

- `docs/plans/unified-primitives-inventory-v1-20261024.md`（`ExactAddressIdentityV1`、inventory rule、観測経路）
- `docs/plans/unified-stop-record-v1-20261024.md`（verdict の coverage 条件、host symbolization）
- `docs/specs/abi.md`（x86_64 の address space 契約。aarch64 表と 47 bit ABI の追記先）
- `docs/architecture/as-is/architecture.md`（as-is の Kernel 構成）

## 12. 進捗（2026-10-25 時点）

未着手。着手は A5（`docs/plans/execution-set-retirement-v1-2026-07-12.md` の A5。別セッションの clone / exit_group 作業）と Kernel 作業の落ち着き待ちである。

2026-10-25 時点の開発ブランチの code で確認できた事実だけを書く。commit ID は公開前の履歴のもので、このリポジトリには無い。状態は `完了`、`進行中`、`未着手`、`待ち`（依存が解けるまで着手しない）の 4 値とする。本書の改訂 3（`d8fb39641`）以降、`kernel/linker-aarch64.ld`、`kernel/src/arch/aarch64/paging.rs`、`kernel/src/arch/aarch64/mmu.rs` を変更した commit は無い。

| 項目 | 状態 | commit | 証跡 / 残作業 | 依存 |
| --- | --- | --- | --- | --- |
| 段 0 契約の修正 | 待ち | ― | `docs/specs/abi.md` に下位 47 bit の user ABI の記述が無い | A5 と Kernel 作業の落ち着き |
| 段 1 PA / VA 境界の準備 | 未着手 | ― | `UserVa` は code に無い | 段 0 |
| 段 2 高位実行 | 未着手 | ― | `kernel/linker-aarch64.ld` は `KERNEL_PHYS_BASE = 0x40080000` のまま | 段 1 |
| 段 3 通常 root の分離 | 未着手 | ― | `paging.rs` に `L2_KERNEL_DRAM_IDENTITY` が残る | 段 2 |
| 段 4 低位依存の撤去 | 未着手 | ― | `paging.rs` に `PARKED_TTBR0_TABLE` が残る | 段 3 |
| 別変更 台帳整理 | 未着手 | ― | §6 の「別変更」の行 | ― |
