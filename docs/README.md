---
doc_id: DOCS-PORTAL
type: portal
status: active
owner:
  - docs
version: 2026-12
source_of_truth: docs
applies_to:
  - docs/**
  - xtask/src/cmd/doc_governance.rs
  - xtask/src/cmd/autogenesis/**
  - crates/autogenesis_core/**
  - crates/kagiroi_proof/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: not-run
replaced_by: null
generated_from: null
---
# Kagiroi の設計資料

コードと一緒に保守している文書の目次です。はじめて動かす場合は、リポジトリ直下の [README.md](../README.md) と [CONTRIBUTING.md](../CONTRIBUTING.md) から読んでください。どこまで動くかは、同じ場所の [STATUS.md](../STATUS.md) にまとめています。

名前やログに出てくる言葉は[用語集](reference/glossary.md)で調べられます。

文書とコードが食い違うときは、コードと生成された参照表を優先します。違いを見つけたら、コードと同じ変更で文書も直してください。

公開する前に書いた文書には、このリポジトリからたどれないものへの言及が残っています。

- `out/` で始まるパス（`out/review/` など）は、開発者の手元に残した記録です。リポジトリには入っていません。自分で検査を実行すると、同じ場所に自分の記録ができます。
- `#160` や `Issue #195` のような番号は、公開前の非公開の Issue を指します。このリポジトリの Issue とは関係ありません。
- コミットの番号は、公開前の履歴のものです。ただし、QEMU など外部の部品の版を示す番号は、その部品の公開されたリポジトリにあります。

## 動作を追って読む

| 知りたいこと | 読む順番 |
| --- | --- |
| 起動時に誰がサービスを用意するか | [カーネルとサービスの境界](architecture/as-is/architecture.md) → [OrchestratorOS の起動手順と権限の配布](architecture/as-is/orchestrator.md) |
| サービスどうしでデータを渡す方法 | [共有メモリと通知](architecture/as-is/runtime.md) → [通信の例](architecture/as-is/network_ipc.md) → [通知を待つ仕組み](specs/waitset_v1.md) |
| プログラムが起動するまで | [起動要求と実行ファイルの形式](specs/spawn_kex.md) → [資源の使用権限](specs/abi.md) |
| 実際に動いたことを確かめる方法 | [ホストでの検査と実ゲストでの検査](ops/runbooks/workflow-gates.md#gate-matrix) → [ゲストの実行記録](architecture/as-is/observability.md) → [記録をホストに渡す手順](specs/artifact_transport_v1.md) |

## 全体設計（いまの実装）

- [全体像と境界](architecture/as-is/architecture.md): カーネルに置くもの、libOS に置くもの
- [Runtime](architecture/as-is/runtime.md): 非ブロッキング実行、待機、プロセス間通信
- [Orchestrator](architecture/as-is/orchestrator.md): サービスの起動順、資源の配布、復旧
- [画面と入力](architecture/as-is/ui_display.md): DisplayOS、Dawn デスクトップ、Wayland
- [ネットワーク](architecture/as-is/network_ipc.md)
- [ログと観測](architecture/as-is/observability.md)
- [RemoteOps](architecture/as-is/remote_ops.md): 外部からの観測と操作
- [設計の決定記録](architecture/README.md#decision-index)

## ABI と仕様

- [カーネル ABI](specs/abi.md): システムコール、capability、資源 ID。版の番号は [abi/src/version.rs](../abi/src/version.rs) が正本です
- [ABI の参照表](reference/generated/abi-docs.md)（生成物）
- [プロセスの起動と KEX](specs/spawn_kex.md)
- [待機（WaitSet）](specs/waitset_v1.md)
- [画面サービスの通信](specs/gpu_service_protocol.md)、[Wayland の対応範囲](specs/wayland_minimal_ladder.md)
- [CowFS](specs/fs_cow.md)
- [Artifact Transport](specs/artifact_transport_v1.md): ゲストからホストへの構造化した記録の受け渡し
- [テストの方針](specs/test_strategy_v1.md)
- [仕様の一覧](specs/README.md)

## 起動と開発の手順

- [ビルド、起動、失敗時の調べ方](ops/runbooks/build-and-run-runbook.md)
- [変更に応じた検査の一覧](ops/runbooks/workflow-gates.md)
- [macOS 用の QEMU の導入](ops/runbooks/qemu-virgl-metal-cli.md)、[Windows（WSL）の準備](howto/windows_setup.md)
- [起動中のサービスの差し替え](ops/runbooks/dev-hotload.md)
- [Dawn の中で Codex を使う](ops/runbooks/guest-codex-runtime-v1.md)、[Claude agent の運用](ops/runbooks/claude-agent.md)
- [RemoteOps の操作](ops/runbooks/remote-ops-runbook.md)
- [文書の追加と検査](ops/runbooks/documentation.md)
- [GitHub Actions で動かす検査](ops/runbooks/github-actions-posture.md)、[版を出す手順](ops/runbooks/release-publication.md)（保守者向け）
- [手順書の一覧](ops/README.md)

## 将来設計

ここにあるのは到達目標です。実装済みとは限りません。

- [開発方針とロードマップ](plans/exokernel-evolution-2026-09-05/exokernel-roadmap.md)
- [版の区切り方と 1.0 の条件](plans/roadmap.md)、[製品版の番号の付け方](plans/releases/product-versioning-policy.md)
- [v2 の全体設計](architecture/target/architecture_v2.md): Runtime、IPC、capability、Orchestrator、Linux と Windows の互換層
- [個別の設計と計画](plans/README.md)、[リスク](plans/risk/risk_register_v2.md)

## 生成物と検査用の入力

次のファイルは道具が作るか、検査が読みます。読み物としては使いません。

- `docs/reference/generated/`、`docs/reference/traceability/`: 参照表と索引。直接編集せず、生成コマンドで作り直します
- `docs/goal.md`、`docs/goals/`: 長期の構想と作業の条件。`16/16` や `100.00` は作業の条件を満たした数で、製品の完成度ではありません
- `docs/reference/samples/`: サンプル

## 文書を足すとき

- `docs/` の直下には置かず、上の分類に合うフォルダーへ置きます
- 実装済みの説明は `docs/architecture/as-is/`、これからの設計は `docs/architecture/target/` か `docs/plans/` に分けます
- ファイルの先頭に frontmatter（`doc_id`、`applies_to`、`related_tests` など）を書きます。形式とリンクは `xtask check doc-lint` が検査します
