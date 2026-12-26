---
doc_id: DOCS-REFERENCE-GLOSSARY
type: reference
status: active
owner:
  - docs
version: 2026-12
source_of_truth: docs/reference/glossary.md
applies_to:
  - docs/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: not-run
replaced_by: null
generated_from: null
---
# 用語集

コード、検査の出力、設計資料によく出てくる言葉をまとめます。細かい決まりは、右端の資料にあります。

## OS の作り

| 言葉 | 意味 | 詳しい資料 |
| --- | --- | --- |
| libOS | カーネルの外で、ファイル、画面、Linux の動作などを決めるライブラリやサービス | [全体設計](../architecture/as-is/architecture.md) |
| OrchestratorOS | 最初に動くサービス。ほかのサービスを決まった順番で起動し、資源を配り、止まったサービスの復旧を受け持つ | [起動と復旧](../architecture/as-is/orchestrator.md) |
| StorageOS | 保存のサービス。ディスクを読み書きし、ファイルを管理する | [ソース](../../libraryOS/storageos/src/) |
| NetworkOS | 通信のサービス。ネットワークの装置を動かし、TCP や UDP のやり取りを受け持つ | [通信](../architecture/as-is/network_ipc.md) |
| DiagnosticsOS | 記録のサービス。カーネルとほかのサービスの記録を受け取り、状態を調べられるようにする | [ログと観測](../architecture/as-is/observability.md) |
| DisplayOS | 画面のサービス。Dawn デスクトップとアプリの窓を描き、マウスとキーボードの入力を配る | [画面と入力](../architecture/as-is/ui_display.md) |
| KXPS | サービスに認めることを書く形式（Kagiroi eXokernel Policy Spec）。だれがだれと共有メモリで連絡してよいか、などを `kxps.toml` に書き、`xtask regen` がカーネルとサービスの使う設定を `gen/` に作る | [設定の生成](../specs/spec_codegen.md) |
| personality | ある OS のアプリから見える動作。Linux の personality は `linux_libos` と `linux_compat` が作る | 同上 |
| capability | 「この資源にこの操作をしてよい」ことを表す権限。カーネルが発行し、使うたびに照合する | [ABI](../specs/abi.md) |
| lease | 期限のある貸し出し。期限が来ると、カーネルが資源を取り戻す | [全体設計](../architecture/as-is/architecture.md) |
| KEX | Kagiroi の実行ファイルの形式。読み込みに必要な計算を先に済ませ、署名を付ける | [起動と KEX](../specs/spawn_kex.md) |
| doorbell | 共有メモリに新しいデータを置いたことを相手に知らせる通知。受け手は通知を受けて共有メモリを読む | [Runtime](../architecture/as-is/runtime.md) |
| EventTx、WaitSet | プロセスへの通知と、いくつかの出来事をまとめて待つ仕組み | [待機](../specs/waitset_v1.md) |
| XChan2 | 共有メモリを使った、サービスどうしの通信路 | [通信](../architecture/as-is/network_ipc.md) |
| KLog2 | カーネルとサービスが書き出す、決まった形の記録 | [ログと観測](../architecture/as-is/observability.md) |
| Dawn | Kagiroi のデスクトップ環境。DisplayOS が描く。WebGPU の実装の Dawn とは別のもの | [画面と入力](../architecture/as-is/ui_display.md) |

## コードの名前に出てくる言葉

| 言葉 | 意味 |
| --- | --- |
| custody | 資源を片付けたり渡したりする責任を、いまだれが持っているか。custody を持つ側だけが、解放か引き渡しをできる |
| witness | ある条件が成り立つことを、あとから確かめるための値。受け取った側が自分で照合する |
| receipt | 何をしたかの記録。対象、結果、入力のハッシュなどが入る |
| frontier | 処理がどこまで進んだかの境目 |
| closeout | ひと続きの検査を終えたときのまとめの記録 |
| generation、epoch | 作り直すたびに変わる番号。古いものを取り違えないために使う |
| quarantine | 状態がはっきりしない資源を、使わずに取っておくこと |
| fail-closed | 確かめられないときは、許可せずに止める |

名前の末尾の `V1` や `V2` は、データの形や取り決めの版です。製品の版とは関係ありません。

## 開発と検査

| 言葉 | 意味 | 詳しい資料 |
| --- | --- | --- |
| broker | Cargo や QEMU を起動し、使ったソースと条件を記録する道具 | [ビルドと起動](../ops/runbooks/build-and-run-runbook.md) |
| gate | 変更を取り込む前に通す検査の1つ | [検査の一覧](../ops/runbooks/workflow-gates.md#gate-matrix) |
| boundary-policy | カーネルに余計な機能が入っていないかなど、部品の境目を調べる検査 | [全体設計](../architecture/as-is/architecture.md) |
| live | QEMU で OS を起動して行う検査。開発機だけで済む検査と区別する | [検査の一覧](../ops/runbooks/workflow-gates.md#gate-matrix) |
| hotload | 起動したままサービスを新しい版に替えること | [サービスの差し替え](../ops/runbooks/dev-hotload.md) |
| rootfs | Linux アプリの実行に使うファイルをまとめた書庫。`dist/compat/rootfs.cpio` に作る | [ビルドと起動](../ops/runbooks/build-and-run-runbook.md#materialize-the-external-compat-rootfs) |
| `acceptance_eligible`、`release_proof` | その結果を、受け入れやリリースの判断に使えるか。手元の検査はふつう `false` になる | [実行の種類](../ops/runbooks/agent-contracts.md#execution-custody) |
