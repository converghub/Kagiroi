# Kagiroi Agent Instructions

AI の作業者向けの規則です。人は [CONTRIBUTING.md](CONTRIBUTING.md) を読んでください。

編集前に `git status --short` と対象の差分・局所の AGENTS.md・関連テストを確認する。既存の変更はユーザーの作業として扱う。許可済みで可逆な作業は自律的に進め、破壊的操作・外部公開・費用発生には明示の承認を得る。`git reset --hard` や `git checkout -- <path>` は使わない。

## Development Loop Priority

いま必要な判断に合う行を一つ選ぶ。以下の開発 CLI は `python3 -I -S scripts/kagiroi_dev_cycle.py`。

| 目的 | 使う入口と終了条件 |
| --- | --- |
| 調査・レビュー | 現在の差分・テスト・証跡を読む。再現や判定に不足があるときだけ、該当する検査を選ぶ。 |
| その checkout で検査を始める前 | `doctor` で、検査を止める・待たせる要因（broker 未導入、linked worktree、検査の残っていない RAM 予約、空き容量）を対処つきで確かめられる。読むだけで何も変更しない。 |
| コードを変更中 | 通常は `check` で変更に対応する代表試験を実行する。コミット済みの差分も含めるときは `--base <基準リビジョン>` を付ける。 |
| Autogenesis の初回診断・Kernel の source inventory 変更 | [開発中の検査](docs/ops/runbooks/workflow-gates.md#development-checks)の `check` で目標文書と変更に対応する検査を確認する。 |
| 文書・AGENTS・runbook を編集中 | 途中で確認が必要なら [docs audit](docs/ops/runbooks/documentation.md#fast-docs-audit) でまとめて調べる。一度の編集で仕上がるなら完了時の文書 gate に直接進む。 |
| 変更の完了を判定 | [Gate Matrix](docs/ops/runbooks/workflow-gates.md#gate-matrix) と変更影響計画に従う。正規の開発サイクルは `run`（DevelopmentCycleV1）、タスク固有のより厳しい gate があればそちらで閉じる。文書は doc-index、doc-lint、contained boundary-policy が対象。AGENTS・runbook・指示文書には `out/broker/bin/kagiroi-broker --check-instructions` も必要。 |
| ローカル統合候補を検査・マージ | 検査だけならクリーンな候補で `merge-check`。公開リポジトリでは `main` を含む候補で `--base main` を付け、統合には Pull Request を使う。統合先が master の環境でローカルマージを依頼されたら、クリーンな master から `merge --candidate-checkout <候補checkout>` を使う。どちらも、変更が届く検査と全マージ共通の検査（format、workspace の compile、文書、boundary-policy）を実行し、退役処理に届く変更では故障注入4群も加える。boundary-policy は毎回ホスト上で実行し、固定 VM での contained 実行は、Kernel / ABI の変更、boundary-policy の入力に届く変更（Cargo の解決結果、checker と基準値。文書（`.md`）だけの変更は含めない）、`--exhaustive` で行う。`merge` は同じ候補にこの検査と必要な live を行うため、直前の `merge-check` は不要。変更に関係なく全ローカル検査を流すときは `merge-check --exhaustive` を使う。 |
| デスクトップを人が見る・触る | `desktop` が QEMU の窓でデスクトップを起動する。表示と入力のデバイスを付け、固定の Mac provider があれば GPU、なければ CPU で描く。素の `xtask run` は画面が inactive のまま。動きや見た目の変更は `scripts/kagiroi_dawn_record.py record` で録画し、報告の `blinks` と動画で確かめる。開発診断であり、live / release の合格根拠にしない。[起動の手順](docs/ops/runbooks/qemu-input-runbook.md#デスクトップを人が使う起動) |
| release / tag | [Gate Matrix](docs/ops/runbooks/workflow-gates.md#gate-matrix) の release / tag の行と、[版を出す手順](docs/ops/runbooks/release-publication.md)に従う。 |

- 編集のたびに代表試験と全件検査を重ねない。個別試験は選ばれた検査でカバーできない挙動や回帰に絞り、再編集後は計画が失効させた範囲を検査する。過去の pass の再利用は、同じ lane・source generation・入力を照合する DevelopmentCycleV1 の検証器に任せる。[再利用条件](docs/ops/runbooks/workflow-gates.md#same-lane-gate-pass-reuse)
- Autogenesis / DisplayOS / OrchestratorOS / hello_world / RemoteOps / QEMU では、[Development loop](docs/ops/runbooks/agent-contracts.md#development-loop) を参照する。`docs/goal.md` は検証器の入力として維持し、agent の手動照合対象にしない。
- DisplayOS / OrchestratorOS / hello_world の service-local 変更では、live が必要なら通常の再ビルドより先に dev-service hotload を使う。impact が live を要求しなければ persistent target や QEMU は起動しない。fast path / hotload は release acceptance / strict presentable-surface acceptance の代替にしない。
- 複数モジュール、release、rollback、Wayland live triage、RemoteOps / MCP では、範囲・証跡・停止条件を先に共有する。承認済みの実行枠では必要な gate から live・回収まで依存順に進める。失敗・blocked・結果不明・範囲や実行枠の変更時は該当作業を止め、理由と一次証跡を示す。

## 並列開発の容量管理

- 読み取り調査は既存の checkout で行う。並列でビルドする場合は、空いている自分の独立レーンを優先する。新規作成は `scripts/kagiroi_parallel_workspace.py create` を使い、起動書庫や Cargo 出力が不要なら `--skip-compat-rootfs` や `--cargo-seed none` を選ぶ。
- 通常の `create` は同じ保存先に最大12本。作成中、解放済み、`.released` に移動した分も数える。上限に達したら、別の保存先を増やして回避せず、使用中のレーンを確認し、再利用か[退役の手順](docs/ops/runbooks/workflow-gates.md#storage-lifecycle)を選ぶ。レーン本体の削除にはその都度、利用者の承認を得る。
- 容量の判定では、承認済みの作業上限と実際の空きの両方を確かめる。容量不足なら新規の複製・ビルドを止め、[容量回収の手順](docs/ops/runbooks/workflow-gates.md)に従う。使用中の出力、未統合の変更、配布原本、必要な証跡は保つ。
- 使い終えた通常レーンは、変更の保存とプロセスの終了を確認して作成元から `release` する。使い捨てのビルド出力は同時に `--reclaim-cargo <作成元の out 配下の新規証跡先>` で回収し、解放と回収の結果を別々に確認する。再利用する検査専用レーン、保持指定、Task 専用レーンは各所有者の手順を守る。

## 実行入口

- Cargo / xtask / QEMU の build・test・run と Rust の format は checkout の broker を通す。実行前に [Execution custody](docs/ops/runbooks/agent-contracts.md#execution-custody) の共通規則と該当 class の節を読む。標準形は `out/broker/bin/kagiroi-broker --scope <name> --execution-class <class> --timeout-secs 1800 [targets] -- <command...>`。用途に応じて有限の timeout を指定する。
- broker が未導入、または entry lock の不一致（`broker_entry_*`、exit 78）なら `python3 -I -S scripts/kagiroi_broker_install.py` でこの checkout に導入する。別 binary への fallback は禁止する。
- class は `authority-free-local-diagnostic|descendant-contained|qemu-guest-contained|containerization-guest-contained` の明示指定を必須とする。通常の host 検査は先頭の診断 class、release / strict・RemoteOps authority・host descendant containment には有効な OS 隔離を伴う `descendant-contained` を使う。guest 2種は規定の各 workload 専用。class 間の降格・合流は行わない。
- `cargo build|check|test|run|bench|doc|clippy|fmt|clean` と unknown cargo alias は broker 必須。`cargo --version|-V|--help|help`、bootstrap の `cargo install ...`、QEMU `--version|-version|--help|-help|-h` は broker 不要。format には broker 越しの `cargo fmt --check` または `rustfmt --edition 2024` を使う。
- broker は単独で実行し、後続処理をつなぐ場合は `&&` のみとする。singleflight は broker に任せる。agent 間の並列 build/test は [独立 checkout](scripts/kagiroi_parallel_workspace.py) と各自の broker を使い、dirty source・cache・lease を共有しない。cargo test の手動並列分割は禁止する。
- raw secret/token を argv や ambient env に渡さない。RemoteOps の外部入口は mode `0600` の `KAGIROI_REMOTE_OPS_TOKEN_FILE` のみ。該当時は [RemoteOps authority handoff](docs/ops/runbooks/agent-contracts.md#remoteops-authority-handoff) または [Direct QEMU custody](docs/ops/runbooks/agent-contracts.md#direct-qemu-custody) に従う。

## 設計と証跡の境界

- Kernel の責務は protection / isolation / resource multiplexing / minimal mechanism に限る。高水準の policy、Wayland / DBus の解釈・再試行、UI 状態、RemoteOps / MCP の権限判断は libOS / DisplayOS / service / xtask に置く。Kernel の変更には libOS 側で実現できない一次情報を要する。[Kernel / ABI の検証](docs/ops/runbooks/workflow-gates.md#kernel-native-check) では両 arch の production binary に `--bin kagiroi_kernel --features kernel-build` を指定する。
- Kernel の Linux 互換部分の総行数は規模の観測値とする。保護・隔離・資源多重化の変更には、対象ソースのダイジェスト、Kernel が保持する事実、方針を実行する libOS のファイル、退行を検出するテストを release_budgets.yaml の ownership_reviews に記録する。既存の互換方針を Kernel に追加する理由には使えない。
- 成熟前は単一の正規契約を優先する。現行 caller がなく、置換契約・negative guard・rollback anchor がそろった旧経路は削除する。残す場合は現行 caller、削除条件、診断専用の境界を示す。
- Wayland / DisplayOS / RemoteOps の一次証跡は KLog2 / Contract VM / structured runtime artifact とする。live 判定には同一 run の識別子・digest・schema を照合した witness と fail-closed verifier を使う。presentable surface は `wayland.presentable_surface.v1` の verdict で閉じる。[Runtime and proof](docs/ops/runbooks/agent-contracts.md#runtime-and-proof)・[Wayland 入力検証](docs/ops/runbooks/qemu-input-runbook.md)
- serial.log は source-of-truth ではなく diagnostic fallback とする。任意のログの文字列照合、画面、host の成功、tool 出力、自己申告を live / release の合格根拠にしない。fallback artifact には `role=diagnostic_fallback`、`acceptance_eligible=false`、`release_proof=false` を付ける。
- preference・trust・memory から権限を推定せず、preference / trust / mode / personality を暗黙に変更しない。resident memory には provenance を要する。自律的な effect には `effect_class`、`authorization_mode`、scope、evidence root、rollback posture を明示する。

## 完了報告と参照先

- 日本語で結論を先に書き、変更ファイル、実行コマンドと結果、証跡の場所、残課題を簡潔に示す。ローカル検査・live・release の到達点を区別し、未実行や blocked は理由付きで記す。runtime / contract と Autogenesis の報告項目は該当 runbook に従う。
- 新規の crash・hang・データ破損・timeout 回帰は、原因・恒久修正・再発防止テストまたは監視がそろってから完了とする。rollback は一次情報で回帰を確認後、[手順](docs/ops/runbooks/rollback-runbook.md) に従い `git revert` で記録する。
- 必要に応じて [仕様・ABI・service の参照先](docs/ops/runbooks/agent-contracts.md#reference-map)、[委譲](docs/ops/runbooks/agent-contracts.md#delegation)、[Project memory](docs/ops/runbooks/agent-contracts.md#project-memory) を使う。Obsidian は経緯の参照に限り、権限や検証結果を与えない。review-only / read-only では更新しない。
- The resolved directory must remain under this checkout's `.agents/project_packets/`. `Mobile Documents`, `CloudStorage`, network mounts, and other cloud-backed locations are forbidden. 参照不能・範囲外なら do not follow an external fallback。更新をスキップした旨を報告し、作業を続ける。
- commit には [メッセージ規約](xtask/support/skills/kagiroi-commit-message-skill.md) と [テンプレート](xtask/support/commit_message_template.md) を使う。タイトルは `type(scope[,scope...]): 日本語要約`、type は `feat|fix|refactor|perf|test|docs|chore`。本文に変更・理由・検証を日本語で書き、複数行は `git commit -F <msgfile>` で渡す。`.agents/**` は原則 commit せず、machine-local config と packet path は含めない。
