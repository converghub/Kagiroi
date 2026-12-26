---
doc_id: SPEC-GPU-SERVICE-PROTOCOL-V1
type: spec
status: active
owner:
  - displayos
version: v1
source_of_truth: docs
applies_to:
  - libraryOS/displayos/src/**
  - abi/src/gsp.rs
  - abi/src/gsp_v1.rs
related_tests: []
supersedes:
  - docs/gpu_service_protocol.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# GPU Service Protocol (GSP) v0/v1
最終更新: 2026-05-07 (JST)

## 0. 目的と適用範囲
- DisplayOS ↔ GPU service の **ABI/プロトコル**を規範として固定する。
- 目標: **低遅延・高FPS・回帰しない**（MAILBOX既定、queue制御、観測可能性を前提）。
- 本仕様は **SURF v2 (App ↔ DisplayOS)** とは別経路であり、両者は同時に共存する。

## 1. 優先順位（UI既定）
1) 低遅延（入力→フォトン p95/p99）
2) スムーズさ（jank、missed vblank率）
3) スループット（平均FPS）
4) 省電力
5) 移植性（tier/capsで吸収）

## 2. 不変条件（ABIの固定点）
- Endianness: **little-endian 固定**。
- Layout: `repr(C)` 相当、**構造体サイズ/オフセット固定**。
- Alignment:
  - ring entry: **64B整列**
  - payload: **8B整列**
- Reserved フィールドは **送信側=0固定 / 受信側=0以外は ERROR**。
- Ringは **SPSC (single-producer / single-consumer)** のみ。
- entry_size=64B、entry_countは **power-of-two**。

## 3. バージョニング & セッション
### 3.1 Versioning
- `major.minor` を持つ。
- **major不一致は拒否**（互換なし）。
- **minorは後方互換**（未知featureは無視可能、required featureは拒否）。

### 3.2 Session / Epoch
- GPU service は起動ごとに `session_epoch (u64)` を更新する。
- ring header と HELLO_ACK で `session_epoch` を提示。
- DisplayOS は **epoch不一致時に全再宣言**（surface/buffer/output/timeline の再attach）。

### 3.3 v0 / v1 Cutover Policy
- 移行期間は **v0/v1 二重対応**を前提にする。
- DisplayOS はビルド時設定 `KAGIROI_GSP_VERSION=0|1` で wire 版を選択し、未指定は `v1` を既定とする。
- 互換期間中も `MAILBOX + max_present_queue=1 + max_gpu_submitted=1` を既定維持し、性能比較は相対評価で判定する。

## 4. オブジェクトモデル & 寿命
- IDは **接続ローカル（conn-local）** を原則。
  - `surface_id`, `buffer_id`, `timeline_id`: conn-local
  - `output_id`: conn-local（再列挙可能）
- 破棄権限: **作成者（DisplayOS）**。
- GPU service は **deferred destroy** を許可（GPU参照中は解放しない）。
- 旧epoch IDの参照は `ERROR_EPOCH_MISMATCH` で拒否。

## 5. メモリモデル（release/acquire）
- **doorbellは通知のみ**で可視化を保証しない。
- 可視化は以下の release/acquire で担保する。
  - producer:
    1) payloadを書き込む
    2) ring entryを書き込む
    3) `prod` を **release store**
    4) doorbell（任意）
  - consumer:
    1) `prod` を **acquire load**
    2) ring entry / payload を読む
    3) `cons` を release store
- timeline fence も **release store / acquire load** を必須とする。

### 5.1 実装同期注記（2026-02-28）
- wire header (`abi::gsp*::Gsp*RingHdr`) の `prod/cons` は `u32` フィールドで定義される。
- 現行 DisplayOS 実装は内部 `AtomicU32`（shadow）を同期面として使い、`hdr.prod/cons` へミラー書き戻しする構成。
- 本仕様の最終目標は「wire header 自体を同期面にする」こと。shared-mem 跨ぎの本運用前に収束させる。

## 6. Buffer / Coherency / Cache
### 6.1 Buffer 属性（必須）
- `cpu_cache`: WB / WC / UC
- `coherency`: COHERENT / EXPLICIT_CPU_FLUSH / EXPLICIT_CPU_INV / EXPLICIT_BIDIR
- `usage_flags`: TEXTURE / RENDER / SCANOUT / LINEAR_REQ
- `device_id`: IOMMU/GPUドメイン

### 6.2 map/unmap の契約
- **attach時に pin + IOMMU map** を完了（map once）。
- フレーム単位の map/unmap は **禁止**。
- detach/destroy で unmap/unpin。
- ECK-B1 以降、GPU 可視 buffer の DMA submit は current ABI `abi::iommu::DmaTxV2` と `DmaWitnessV2` を evidence として持つ。GSP/GPU service は `device_kind=GPU`、GSP session の `device_id`、IOMMU domain、buffer bounds、alias epoch、lease expiry、timeline fence を `Digest256` witness に bind し、`accepted=0` の submit は protocol success と扱わない。

### 6.3 exo_cache_maint
- `exo_cache_maint(buf_cap, offset, len, op)` を提供。
- `op`: FLUSH / INVALIDATE / FLUSH_INVALIDATE
- 失敗: `-EINVAL/-EPERM/-EIO/-ENOTSUP`
- 責務:
  - CPU→GPU: 書いた側が FLUSH → release fence → commit
  - GPU→CPU: GPU service が release fence → 読む側が INVALIDATE

### 6.4 Zero-copy / GPU合成の前提（Phase later）
- **GPU可視バッファ**: pin + IOMMU map 済みのバッファを維持（frameごとの map/unmap は禁止）。
- **同期**: timeline fence で CPU/GPU の read/write を明確化（release/acquire）。
- **format/stride/tiling**: scanout と合成の双方で受理される形式に限定。
- **scanout条件**: direct scanout 可否（scale/rotate/colorspace/HDR）を判定可能にする。
- **フォールバック**: zero-copy 不成立時は copy path へ安全に退避し、表示破綻を避ける。

## 7. Wire Format（cmd/evt ring + payload arena）
### 7.1 共有メモリ構成
- `cmd_ring`: DisplayOS → GPU service
- `evt_ring`: GPU service → DisplayOS
- `payload_arena`: DisplayOS が可変長 payload を格納

### 7.2 Ring Header（v0/v1）
- v0: `magic='GSP0'`（`abi::gsp::GSP_MAGIC`）
- v1: `magic='GSP1'`（`abi::gsp_v1::GSP_V1_MAGIC`）
- `ver_major`, `ver_minor`
- `entry_size` (=64), `entry_count` (pow2)
- `prod: u32`, `cons: u32`（wire）
- `session_epoch`
- `doorbell_id`
- v1 は `flags` フィールドを持つ（v0 は `reserved0`）。

### 7.3 Command Entry（64B 固定）
- `type`, `flags`, `seq`, `a0..a4`, `reserved`
- `a0..a4` はコマンド型ごとに解釈。

#### 主要コマンド（MVP）
- `HELLO`: version/feature 交渉
  - `a0`: `(ver_major << 16) | ver_minor`
  - `a1`: reserved (=0)
- `OUTPUT_DECL`: output列挙/更新
- `SURFACE_DECL`: surface宣言（UI/VIDEO/HDRクラス指定）
- `BUFFER_ATTACH`: DMA import + texture化（lifetimeで保持）
- `BUFFER_DETACH`: 参照解除
- `COMMIT`: FrameDesc payload を指す
  - `a0`: `payload_offset`
  - `a1`: `payload_len`（8B整列）
- `TIMELINE_SIGNAL`（v1）: timeline fence 更新

### 7.4 Event Entry（64B 固定）
- `HELLO_ACK`: 合意version + session_epoch
  - `a0`: `(ver_major << 16) | ver_minor`
  - `a1`: `session_epoch`
- `CAPS`: tier/plane/caps
  - `a0`: `tier` (T0..T3)
  - `a1`: caps bitmask（例: `supports_partial_update`, `supports_damage_rects`）
  - `a2`: `tile_w`
  - `a3`: `tile_h`
  - `a4`: `max_present_queue` | (`max_gpu_submitted` << 32)
- `BUFFER_STATUS`: import結果（ZERO_COPY / IMPLICIT_COPY 等）
- `PRESENT_FB`: present feedback
  - `a0`: `frame_id`
  - `a1`: `status` (PRESENTED/DROPPED)
  - `a2`: `timestamp_ns`
  - `a3`: `vblank_seq`
  - `a4`: `path` | (`drop_reason` << 8)
  - `drop_reason` (MVP):
    - `0`: NONE
    - `1`: MAILBOX_REPLACED
    - `2`: QUEUE_FULL
    - `3`: BACKEND_FAIL
    - `4`: PAYLOAD_INVALID
    - `5`: EPOCH_MISMATCH（v1）
- `ERROR`: 理由コード
- `COUNTERS`: 累積カウンタ
- `PAYLOAD_FREE`: arena解放通知（任意）
  - `a0`: `payload_offset`
  - `a1`: `payload_len`
- `TIMELINE_DONE`（v1）: timeline 完了通知

### 7.5 Payload Arena 規約
- DisplayOSが連続領域で確保。
- 末尾不足時は **PADレコード**でwrap。
- 解放は `PRESENT_FB` または `PAYLOAD_FREE` 受領時点。
- GPU service は **境界/整合性を必ず検証**。

### 7.6 FrameDesc / RenderItem / Damage
- `FrameDesc` は wire version に応じて使い分ける。
  - v0 (`abi::gsp::GspFrameDescHdr`, 32 bytes):
    - `frame_id`, `output_id`, `present_mode`
    - `render_item_count`, `damage_kind`, `damage_bytes`, `flags`
  - v1 (`abi::gsp_v1::GspV1FrameDescHdr`, 72 bytes):
    - v0 相当項目に加え `colorspace`, `hdr_eotf`
    - `acquire_timeline_id`, `acquire_fence_value`
    - `release_timeline_id`, `release_fence_value`
- `RenderItem` も version で異なる。
  - v0 (`abi::gsp::GspRenderItem`): `surface_id`, `buffer_id`, `dst_*`, `z`, `transform`, `alpha_mode`
  - v1 (`abi::gsp_v1::GspV1RenderItem`): v0 相当に加えて `src_*` と `opacity_u8`
- `Damage`:
  - MVP: **tile bitset**（tile_w/h は caps で通知）
  - `Rects` 拡張: `GspDamageRect` / `GspV1DamageRect`（`{ x: i32, y: i32, w: u32, h: u32 }`）の配列
    - `damage_bytes = rect_count * sizeof(GspDamageRect)`

### 7.7 RenderGraph v2 / RenderTaskWitness
- ECK-A4 以降、DisplayOS は `kagiroi.render_graph.v2` plan と `kagiroi.render_task_witness.v1` を同一 run の証跡として扱う。
- RenderGraph v2 は `prepare_order` と `commit_order` を入力順固定にし、`execute_order` だけを GPU backend が reorder できる。`execute_order` は task set 内で一意でなければならない。
- GSP `COMMIT` が ring に publish された後、DisplayOS は `gsp_frame_id` を witness に bind する。`gsp_frame_id=0`、`surface_id != buffer_id`、`surf_epoch != run_id`、欠落 task は fail-closed blocker とする。
- `accepted=true` は、prepare in-order / execute unique / commit in-order / same-run GSP+SURF binding がすべて成立した task に限る。legacy serial marker は診断ログであり、RenderGraph v2 acceptance の primary truth ではない。

## 8. Present Semantics
### 8.1 Present Mode
- `MAILBOX`: 最新優先。古いPENDINGは破棄。
- `FIFO`: 順序保証。キュー溢れは reject か drop を固定。
- `IMMEDIATE`: tear許容。最短でflip。

### 8.2 Queue 制約（必須）
- `max_gpu_submitted`: GPU投入上限
- `max_present_queue`: scanout待ち上限
- UI既定: **MAILBOX + max_gpu_submitted=1 + max_present_queue=1**

### 8.3 MAILBOX 擬似コード（規範）
- 新commit到着時:
  - 既存PENDINGがあれば **置換してDROPPED**
  - SUBMITTEDは置換不可
  - READYは vblank/atomic制約に従い最新優先で選択

## 9. Damage Semantics & Buffer Age
- DisplayOSは **output-space 統合damage** を送る。
- GPU service は output swapchain の **buffer age** を保持。
- 描画領域 D*:
  - `age=0` → **FULL redraw**
  - `age=1` → `D0`
  - `age>=2` → `D0 ∪ D1 ∪ ... ∪ D(age-1)`

## 10. Direct Scanout / Plane Assignment
### 10.1 成立条件（最小）
- 可視surfaceが1枚（cursorは別plane可）
- dstが出力を覆う（またはplane scalerで一致）
- format/modifier/colorspace/alpha/transform/scale が plane対応
- stride/alignment が要件内
- acquire fence が vblank deadline に間に合う

### 10.2 Reason Codes（必須）
- `FAIL_FORMAT`, `FAIL_MODIFIER`, `FAIL_COLORSPACE`, `FAIL_ALPHA`
- `FAIL_TRANSFORM`, `FAIL_SCALE`, `FAIL_STRIDE_ALIGN`
- `FAIL_PLANE_EXHAUST`, `FAIL_DEADLINE`, `FAIL_BACKEND`

### 10.3 State Machine（規範）
- 状態:
  - `COMPOSED_ACTIVE`
  - `DIRECT_PENDING`
  - `DIRECT_ACTIVE`
  - `COMPOSED_PENDING`
- 遷移:
  - DIRECTへ: **direct commit成功**まで合成を継続
  - DIRECT離脱: **full redraw (age=0)** を1回行ってから戻る

## 11. Backend Tiers & Caps
- `T0 Native Scanout`, `T1 Native Compose`, `T2 Copy-Heavy`, `T3 Fallback`
- caps 例:
  - `supports_partial_update`
  - `supports_atomic_u64`
  - `tile_w/tile_h`
  - `max_present_queue`, `max_gpu_submitted`
  - `supports_fast_blit_copy`

## 12. Feedback / Counters
### 12.1 Present Feedback（最小）
- `frame_id`, `status`, `timestamp_ns`, `vblank_seq`
- `path` (DIRECT/COMPOSED/OVERLAY)
- `drop_reason`

### 12.2 Counters（最小）
- `presented`, `dropped`, `missed_vblank`, `mailbox_replaced`
- `direct_frames`, `composed_frames`, `overlay_frames`
- `full_redraw_frames`, `partial_redraw_frames`
- `import_zero_copy`, `import_copy`, `import_fail`
- `host_transfer_bytes` (virtio系)
  - `COUNTERS` event wire (MVP):
    - `a0`: `presented`
    - `a1`: `dropped`
    - `a2`: `mailbox_replaced`
    - `a3`: `present_failed`

## 13. エラー処理 & 復旧
- `ERROR_INVALID_PAYLOAD`, `ERROR_UNKNOWN_ID`, `ERROR_EPOCH_MISMATCH`
- epoch不一致時は再接続・再宣言を要求。
- GPU service 再起動時は **全再宣言** を規範とする。

## 14. セキュリティ
- cap権限は **compose/scanout/cache_maint** で分離。
- 異なるドメインへ渡る前のバッファは **zeroing必須**。

## 参照
- `docs/specs/abi.md`
- `docs/architecture/as-is/ui_display.md`
- `abi/src/gsp.rs`
- `abi/src/gsp_v1.rs`
