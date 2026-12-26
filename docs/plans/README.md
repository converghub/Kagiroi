---
doc_id: DOCS-PLANS-CATEGORY
type: category
status: active
owner:
  - docs
  - architecture
version: 2026-12
source_of_truth: docs
applies_to:
  - docs/plans/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: not-run
replaced_by: null
generated_from: null
---
# Plans

これからの設計と、実装中の計画を置く場所です。各文書の状態は frontmatter の `status` を見てください。製品全体の状態はリポジトリ直下の [STATUS.md](../../STATUS.md) にまとめています。

日付の付いた節や結果の一覧は、書いた時点の記録です。いまの動作を示すものではありません。`out/` のパスと `#番号` の読み方は[文書の目次](../README.md)に書いています。

## 全体

- [開発方針とロードマップ](exokernel-evolution-2026-09-05/exokernel-roadmap.md): Kagiroi が目指す姿と、そこへ至る段階
- [版の区切り方と 1.0 の条件](roadmap.md)
- [製品版の番号の付け方](releases/product-versioning-policy.md)
- [リスク](risk/risk_register_v2.md)

## カーネルと資源

- [アドレス空間の変更](address-space-mapping-transaction-v1.md)、[実行集合の回収](execution-set-retirement-v1-2026-07-12.md)、[利用者メモリへのアクセスの管理](execution-user-access-gate-v1.md)
- [プロセス終了の完了通知](process-exit-completion-v1.md)、[待ち行列](producer-isolated-spsc-transport-v1.md)、[プロセス起動の転送](spawn-producer-isolated-transport-v3.md)
- [IOMMU の端点とドメイン](iommu-endpoint-domain-authority-v2.md)、[DMA 領域の登録](dma-registration-lifecycle-v1.md)
- [aarch64 の時計](aarch64-global-counter-time.md)、[aarch64 の高位カーネル配置](aarch64-high-half-kernel-layout-v1-20261024.md)、[x86 の実行状態の公開](x86-current-execution-publication-v1-2026-07-14.md)

## サービスとアプリ

- [virtio-gpu の実行](virtio-gpu-endpoint-execution-v1.md)、[画面の読み取り貸出し](surfv2-owner-bound-read-lease-v1.md)、[入力経路の統一](input-path-unification-v1-20261110.md)
- [ネットワークの割り込み](networkos-irq-binding-lease-v1.md)、[ネットワークサービスの端点](network-service-endpoint-xchan2-v2.md)
- [StorageOS の資源](storageos-exokernel-resource-cutover-v1.md)
- [Linux プロセスのライフサイクル](linux-process-lifecycle-transport-v1.md)
- [パッケージ管理の形式](package-manager-p0-format-v1-20261208.md)
- [起動したままの部分更新](live-swap-v1-20261208.md)
- [ゲスト内でのセルフビルド](guest-native-self-build-s0.md)
- [RemoteOps のゲスト側の資源](remoteops-guest-opaque-resource-v1.md)、[RemoteOps の秘密ファイル](remoteops-secret-file-authority-v1.md)

## 開発の道具

- [build broker](build-broker-rust-redesign-v1-20261024.md)
- [外部の AI が Task に参加する仕組み](external-ai-v5.1-implementation-instructions.md)
- [観測の時系列](observation-timeline-v1-20261024.md)、[停止の記録](unified-stop-record-v1-20261024.md)、[共通部品の棚卸し](unified-primitives-inventory-v1-20261024.md)

## `releases/`

`0.3.0`〜`0.8.2` は、当時の版で決めた境界と制約の記録です。`xtask check boundary-policy` がいまも読みます。製品版の番号ではありません。番号の種類は[製品版の番号の付け方](releases/product-versioning-policy.md)で説明しています。
