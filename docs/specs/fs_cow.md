---
doc_id: SPEC-FS-COW-V1
type: spec
status: active
owner:
  - storageos
version: v1
source_of_truth: docs
applies_to:
  - libraryOS/**
  - kernel/src/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes:
  - docs/fs_cow.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# CowFS (Journal + CoW) — 永続RootFS
最終更新: 2026-02-03 (JST)

## 1. 目的
- RootFS の永続性とクラッシュ一貫性を提供する。
- Exokernel 方針に従い、FS 実装は libOS 側で完結する。

## 2. 位置づけ
- RootFS は CowFS を既定とする。
- Tmpfs は従来の LogFS（RAM）を継続利用。
- `logfs-replay` feature は **CowFS の replay 有効化**として扱う。

## 3. オンディスク構成（最小）
```
[Superblock A][Superblock B][Journal][Checkpoint Slot 0][Checkpoint Slot 1]
```
- Superblock: 2重化。seq の高い方を採用。
- Journal: 直近コミットの seq/slot/checksum を保持。
- Checkpoint: スナップショット（全ファイル）を CoW で書き換え。

## 4. コミット手順
1. 非アクティブ slot に新 checkpoint を書込
2. Journal を更新（commit）
3. Superblock を更新（冗長に A/B 両方）

## 5. リカバリ手順
- Journal → Superblock → Slot scan の順で有効データを選択。
- checkpoint が破損している場合は、他 slot の正常なものを優先。

## 6. 制限事項（v1）
- フラット名前空間（ディレクトリ未対応）
- 権限/リンク/メタデータは未対応
- スナップショットAPIは未公開（内部利用のみ）
