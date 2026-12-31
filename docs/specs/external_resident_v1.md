---
doc_id: SPEC-EXTERNAL-RESIDENT-V1
type: spec
status: active
owner:
  - apps
  - task_runtime
  - security
version: v1
source_of_truth: docs/specs/external_resident_v1.md
applies_to:
  - crates/kagiroi_task_runtime/**
  - apps/codex_app_server/**
  - docs/plans/external-ai-v5.1-implementation-instructions.md
related_tests:
  - crates/kagiroi_task_runtime/src/store_tests.rs
  - apps/codex_app_server/tests/host_api.rs
supersedes: []
validated_at:
  commit: pending-external-ai-v5.1-stage-00
  ci_job: pending-local-validation
replaced_by: null
generated_from: null
---

# 外部住人Task 共通契約 V1

外部AIが所有者の許可したTaskへ参加し、型付きの有限な操作で作業するための契約である。型・状態・誤り・識別子はここだけで定め、同じ意味を別の名前や自由記述で重ねて定義しない。本文の「設計」に続く番号は公開前の設計メモの節で、リポジトリには含まれない。

- 成立範囲: 現行の住人入口はMac上のホスト（`codex_app_server_host`）で動く。guest で動かす部分はまだ実装していない。guest の参加・編集・Dawn 内表示の受入には、同じ Task・boot・run での制御往復と実行記録を要する。
- 模擬クライアント、到達確認（00A）、単独Web体験（04W）、Mac側のみの一周（06A）の成功を、実AI・guest・releaseの成功へ昇格しない（A35）。

## 1. 既存の正本と、この契約が足すもの

| 責務 | 既存の正本 | この契約で足すもの |
|---|---|---|
| Taskの記録 | `FileTaskStore`（`events.log` + `head.json`、イベント1024件・ログ32 MiB・Task 256件の上限） | create v4、外部住人のイベント11種、スナップショットの `external` 投影 |
| 受付と重複防止 | `submit` の request_id 同一性、`append` の sequence CAS | 操作単位の名前空間付き同一性、世代・担当・版の条件付き受付 |
| 実行 | dispatcher と `runner`（RunLease、Seatbelt、tree supervisor） | 外部操作の実行アダプター（読取り・限定編集・保存・`rust_cargo_test`実行・検証） |
| 検証 | `canonical_verify`（KagiroiDevelopmentCycle）と `rust_cargo_test` | 外部候補を固定して既存の検証へ渡す接続 |
| 承認と反映 | `POST /tasks/{id}/approve` と create-only reflection | 所有者本人確認（WebAuthn）を承認・参加許可・権限拡大・接続記憶に要求 |
| 資源 | 容量予約、RAM台帳v4、closeout | 外部実行をTaskのrun/stage/leaseへ結び付ける。親予算を交代でリセットしない |
| ホストの寿命 | `max_wall_time_ms` 1..3,600,000 / `max_requests` 1..100,000 | 世代の識別・残り寿命・次世代での同じrequest_idの再送 |

第二のTaskエンジン、イベントストア、資源台帳、承認サービスは作らない。招待・接続登録・トークンは小さな補助保存へ置いてよいが、Taskの受付・進行・結果の正本にしない（設計4.1）。

## 2. スキーマ名と予約名

| 名前 | 割当 |
|---|---|
| `kagiroi.task.create.v2` | 既存。通常のhost Task（explicit_patch / agent） |
| `kagiroi.task.create.v3` | 既存。固定GuestBuild |
| `kagiroi.task.create.v4` | **この契約で正式割当。** `work.kind = "external_resident"` だけを持つ |
| `kagiroi.task.create.v999999999` | **予約名。将来も正式割当しない。** 「この版のreaderが知らない新しい形式」の試験だけに使う |
| `kagiroi.resident.operation.v1` | 住人の操作要求 |
| `kagiroi.resident.response.v1` | 住人の操作応答 |
| `kagiroi.resident.describe.v1` | `describe` の結果 |
| `kagiroi.owner_presence.v1` | 所有者本人確認の記録 |

v4の正式割当と、既存試験2か所（`apps/codex_app_server/tests/host_api.rs` の `newer_submission`、`crates/kagiroi_task_runtime/src/store_tests.rs` の `newer_request`）の代役を予約名へ移す変更は、同じ移行単位（同じコミット）で行う。番号を飛ばして衝突を避ける方法は採らない。移行後も、未知形式の試験は実際に未知の名前で「保持し、実行・改変・回収しない」ことを確かめる（A18）。

## 3. 識別子

| 識別子 | 形式 | 出所と寿命 |
|---|---|---|
| `installation_id` | `inst-` + 32 hex | 状態ディレクトリの `resident/installation.json` に初回起動時に作る。再起動で変えない |
| `runtime_id` | `mac-host:` + installation_id | Mac上のホスト実行。Web単独起動は別の値（04W、任意）で、同一と扱わない |
| `generation_id` | `gen-` + 起動時刻ms + `-` + 16 hex | ホストサーバーの1回の稼働 |
| `boot_id` | Mac側のみでは `null` | 工程05で起動したguestへの参加は、そのbootに結び付く識別子を要する |
| `task_id` | 既存 `task-` + 64 hex | 既存 |
| `connection_id` | `conn-` + 32 hex | 所有者が許可した接続登録。トークン更新・再接続で変えない |
| `subject_id` | `subj-` + 32 hex | 権限を与える主体。接続登録と1対1。表示名と別に保持する |
| `resident_session_id` | `rsess-` + 32 hex | 1回の参加許可 |
| `grant_epoch` | u64 | Taskごと。参加許可・失効・退出・期限切れ・役割変更・引継ぎ確定で+1 |
| `writer_epoch` | u64 | Taskごと。書き込み担当の変更で+1 |
| `workspace_revision` | u64 | Taskごと。候補の保存（write確定）で+1。0は基準版のみ |
| `operation_id` | `rop-` + 64 hex（op_keyの値） | 受付済み操作 |

表示名と認証で確認した主体は別に保持する。確認できない提供元の名前やマークを本人確認済みの表示に使わない（設計1.1）。

## 4. 外部住人Task（create v4）

```json
{
  "schema": "kagiroi.task.create.v4",
  "request_id": "owner-chosen-id",
  "intent": "目的と完了条件（自由記述。権限の根拠にしない）",
  "service": "sample",
  "source": {"repository": "/abs/path", "commit": "40 or 64 hex"},
  "work": {
    "kind": "external_resident",
    "profile": "rust_cargo_test | kagiroi_development_cycle",
    "path_scope": ["src/lib.rs", "tests"],
    "read_scope": ["src", "tests", "Cargo.toml"],
    "execute_profiles": ["rust_cargo_test"],
    "base_tree_visible_to_execute": true,
    "max_candidates": 3,
    "expires_at_unix_ms": 1795900000000,
    "follows": null
  },
  "budget": {"max_wall_time_ms": 3600000, "max_output_bytes": 8388608, "max_steps": 64, "max_attempts": 1}
}
```

- `profile` は `validate` が使う検証プロファイル。所有者が作成時に固定し、住人は選べない（設計7.1、15.2）。
- `path_scope`（1..32件）は書込み可能な相対パスまたは接頭辞。`read_scope`（1..64件）は読取り可能な範囲で、`path_scope` の各要素を含まなければならない。どちらも `safe_relative_path`、重複なし。
- `execute_profiles` は空、または `["rust_cargo_test"]`。空なら `execute` は能力なしとして返る（設計9.1）。
- `base_tree_visible_to_execute` は必須の真偽値。`execute` は `read_scope` だけでなく、`source.commit` の基底ツリー全体に候補を重ねた複製で動く。所有者はこれを作成時に明示して受け入れる。`execute_profiles` が空でないときちょうど `true`、空なら `false` でなければならず、それ以外の組み合わせは作成時に拒否する。
- `max_candidates` は1..3（設計16.2・23.1）。検証へ固定できる候補の数の上限。
- `expires_at_unix_ms` はTask全体の壁時計の期限。作成時点から30日以内。世代交代で延長しない。
- `follows` は以前のTaskへの参照（`{"task_id": ...}`）またはnull。完了済みTaskを再開せず、参照付き後続Taskとして結ぶ（設計5.2）。
- `budget.max_steps` は、プロファイルの1回の検証に足りること（`rust_cargo_test` 31、`kagiroi_development_cycle` 48 以上。足りなければ作成時に拒否する）。
- `budget.max_wall_time_ms` は、このTaskの `execute` と `validate` の実行時間の合計上限。`budget.max_steps` は検証・反映の1回の実行のstep上限。いずれも住人・試行・接続方式が変わってもリセットしない（設計16.1）。
- v2 Taskを上書きしてv4へ変換しない。

### 4.1 Taskの状態（既存 `TaskState` の上で）

| TaskState | v4での意味 |
|---|---|
| Submitted | 所有者が作成した。dispatcherが受け入れるまで操作不可 |
| Admitted | dispatcherが受け入れた（候補領域の準備） |
| Ready | 稼働中。住人の操作を受け付ける。詳細は `external.status` |
| AwaitingApproval | 所有者がレビューを求めた候補の承認待ち。住人の変更は受け付けない |
| Applying | 承認された候補の反映中 |
| Completed | 承認された候補の反映で終端（目標完了） |
| Cancelled / Failed / Quarantined | 既存の意味。期限切れは `resident_task_expired` の後のCancelled |

`external.status` は `awaiting_input`（入力待ち）、`operating`（操作中）、`verifying`（検証中）、`awaiting_review`、`awaiting_handoff`（引継ぎ中）、`closed` のいずれか。一操作・一候補の検証が終わってもTaskは終端へ進まない。終端は、承認された候補の反映、所有者による取消、期限切れだけで決まる（取消・期限切れでも、結果不明が残る間は所有者の解決を待つ。7.3）。終端後の変更は拒否し、追加の仕事は `follows` を持つ後続Taskへ分ける（A31）。

外部入力待ちの間、子プロセスと重い資源予約を持たない。保存済み成果物への参照だけを残す（設計5.2）。

## 5. 外部住人のイベント（新しいイベント種別）

既存の `kagiroi.task.event.v1` 封筒に、v4 Taskだけで使う次の11種を加える。v2/v3 Taskのイベント・状態遷移・ダイジェストのバイト列は変えない。旧readerはv4 Taskを `request_schema_unsupported` として保持し、実行・改変・回収しない。

| 種別 | 記録するもの |
|---|---|
| `resident_admitted` | 参加許可: resident_session_id, 参加申請ID（admission_request_id）, subject_id, connection_id, 表示名, 提供元, 提供元確認の有無, 役割（writer/reader）, 許可した操作, 期限, 新しいgrant_epoch, 所有者本人確認の記録（9章の binding に結び付いたもの） |
| `resident_grant_changed` | 失効・退出・期限切れ・役割変更: subject_id, 種別, 理由コード, 新しいgrant_epoch |
| `resident_writer_assigned` | 書き込み担当の変更: subject_id または null, 新しいwriter_epoch, 本人確認の記録（担当を与える場合） |
| `resident_operation_accepted` | 操作の永続受付: operation_id, op_key, request_id, subject_id, connection_id, 操作名, 入力の型付き本文またはその成果物参照, input_sha256, 確認したgrant/writer世代と作業版, 予約, 期限, generation_id |
| `resident_operation_started` | 実行所有者が開始を確認した: operation_id, run識別, 予約 |
| `resident_operation_finished` | 結果: operation_id, outcome（succeeded/failed/cancelled/expired/unknown）, effect（none/committed/partial/unknown）, reclaim（pending/done/failed）, 型付きの結果, 結果の成果物参照 |
| `resident_candidate_fixed` | 検証用の候補固定: fix_id, workspace_revision, manifestとdiffのsha256, 検証プロファイル, verifier（判定する側: `kagiroi_development_cycle` は `base_xtask.<commit>`、`rust_cargo_test` は `kagiroi_task_runtime.rust_cargo_test.v1`）, verification_id |
| `resident_verification_finished` | 固定候補の検証結果: verification_id, fix_id, passed, outcome（`completed` / `failed` / `cancelled` / `unknown` / `evaluator_changed` / `boot_check_remaining` / `boot_inconclusive` / `cancelled_generation_end`）, 証拠参照 |
| `resident_boot_check_progressed` | 所有者が許可した、隔離の外での検査の段階: fix_id, verification_id, run（その固定候補の何回目か）, stage（granted/started/stop_requested/stopped）, 理由コード（stopped）, 所有者本人確認の記録（granted） |
| `resident_handoff_progressed` | 引継ぎの段階: handoff_id, from/to subject, stage（closing/old_writer_stopped/candidate_fixed/activated/aborted）, 引継ぎ記録の成果物参照 |
| `resident_review_withdrawn` | 所有者がレビュー依頼を取り下げ、Readyへ戻した |
| `resident_task_expired` | 期限切れ。以後新しい作用を受け付けない |

レビュー依頼・承認・反映は既存の `approval_requested` / `approval_granted` / step記録 / `task_completed` を使う。承認には本人確認の記録（9章）を加える。

スナップショットに `external: Option<ExternalResidentStateV1>` を加える。v2/v3では常にnullで、状態ダイジェストへ含めない（既存のバイト列を維持）。v4では状態ダイジェストへ含める。`external` は記録から再生で復元でき、それ自体を正本として別保存しない。

## 6. 操作

### 6.1 要求

```json
{
  "schema": "kagiroi.resident.operation.v1",
  "request_id": "client-stable-id",
  "installation_id": "inst-...",
  "runtime_id": "mac-host:inst-...",
  "task_id": "task-...",
  "boot_id": null,
  "operation": "write",
  "grant_epoch": 4,
  "writer_epoch": 2,
  "expected_workspace_revision": 12,
  "input": {"workspace": "candidate", "path": "src/lib.rs", "content_utf8": "..."}
}
```

- 主体は本文に書かせない。検証済みの接続（Bearerトークン）からサーバーが確定する。
- 未知フィールド、重複キー、型不正、上限超過は拒否する（作用なし）。
- `grant_epoch` は `describe` 以外で必須。`writer_epoch` は write・execute・validate・handoff で必須。`expected_workspace_revision` は write・validate・handoff で必須。相談と測定報告には両方が必要。

| 操作 | input | 記録 | 制約 |
|---|---|---|---|
| `describe` | `{}` | しない | 公開情報（契約版・実行方式・世代）と、参加後だけの能力を分ける。参加者には、所有者の依頼（`participant.task.intent`、作成時の `intent` のまま）も返す。依頼は権限の根拠にならず、範囲は `path_scope` と許可だけで決まる |
| `observe` | `{"view": "task"\|"operation"\|"events", "operation_id"?, "after"?, "limit"?}` | しない | 主体の参加と出力上限を照合 |
| `read` | `{"workspace": "base"\|"candidate"\|"artifact", "path"?, "artifact"?, "offset": 0, "max_bytes": ≤262144, "list": false}` | しない | `read_scope` 内。省略時は範囲と続きの取得方法を返す |
| `write` | `{"workspace": "candidate", "path", "content_utf8"\|"content_artifact"\|"delete": true}` | する | `path_scope` 内の通常ファイル。本文と成果物参照は排他。現在の書き込み担当・世代・期待版を照合 |
| `execute` | `{"profile": "rust_cargo_test", "max_wall_time_ms"}` | する | `execute_profiles` にあるときだけ。基底ツリー全体に候補を重ねた複製で動く（`base_tree_visible_to_execute`、4章）。隔離・子処理追跡・取消・予約を持つ |
| `validate` | `{}` | する | 期待版の候補を固定し、Taskの `profile` で検証する |
| `interact` | `{"panel": "progress", "action": "message", "text"}` または `{"panel": "next_work", "action": "propose", "text", "path_scope"}` | する | 定義済みの共有パネルだけ。進捗メッセージと、次の仕事の提案（どちらも本文2 KiBまで）。提案は所有者に見せる文で、作成v4の `path_scope` と同じ形の場所（1〜32件）を持つ。Taskは作らず、許可も増やさず、場所の有無も答えない。作るかどうかは所有者が画面で決める |
| `handoff` | `{"to_subject": "subj-...", "summary_utf8", "open_items": [...]}` | する | 同じTaskへの参加許可がある相手だけ。11章の手順 |
| `cancel` | `{"operation_id": "rop-..."}` | する | 自分が取消できる操作。受付と実停止を分ける |
| `leave` | `{}` | する | 自分の参加を終える。新規操作を失効し、残存処理を確認 |

招待の発行、参加許可、権限拡大、反映承認は所有者専用の入口（8章）であり、10操作に含めない。

### ビルド識別子の相談と再開

所有者は招待時に相談先を選ぶ。`consult` は Mac の Claude Agent SDK、`consult_codex` は Mac の Codex CLI にビルド識別子を渡す許可で、既存の招待には追加されない。どちらも既定は未選択で、両方を許可しても Task 全体で受付は一件。要求には `boot_id`、`attempt_id`（各32桁の小文字16進）、`input_sha256`、`expected_build_sha256`、`observed_build_sha256`（表示なしなら null）を指定する。Mac が送るのは固定の診断目的と期待・観測した識別子だけ。端末のログ、リポジトリ、候補の本文は Mac に保持する。

相談先は独立した一セッションで、上限は120秒。返答には仮説、追加測定一つ、期待値、未確定事項、回答セッション ID がある。測定は `read_boot_image_id` と `read_installed_build_id` から選ぶ。担当者は同じ Task の `report_measurement` に元の operation ID・入力ハッシュ、試行・boot・測定・観測ハッシュ・採用理由を返す。Task 詳細では担当者の報告と明示する。QEMU 実測の認定には 別に定める transport と同一実行の witness が要る。

Mac では `python3 -IB -S scripts/kagiroi_storage_budget.py fixed-task create <実験の絶対パス> --limit-bytes <総バイト> --recovery-bytes <復旧バイト>` で固定長の二つのボリュームを作る。`fixed-task attach <実験の絶対パス>` の出力でマウント先を確認し、作業ボリューム内に Task サーバーの state を置く。サーバー起動時の `KAGIROI_FIXED_TASK_STORAGE` に実験の絶対パスを設定する。既存台帳が同時試行を予約し、確定記録と候補の実体を復旧ボリュームに収めてから、明示許可のある宛先を起動する。相談先の起動後、送信許可を渡す直前にも Task・担当・期限を再確認する。送信結果不明は台帳と再開記録で保留する。

`fixed-task resume <実験の絶対パス> <task-id>` は世代とハッシュを再検証した再開記録を返す。確定操作の結果、保留操作、次の測定、候補 manifest と blob 本体を含む。`fixed-task recovery-decision <実験の絶対パス> <task-id>` は標準入力から同一試行の作業進捗・ゲスト応答・QEMU状態・書き手の終了状況と期限を受け取り、監督が取る次の動作を返す。実験終了後は `fixed-task detach <実験の絶対パス>` で取り外す。

### 6.1.1 候補と結果の型

- 候補は「`source.commit` の基底ツリー」と、Taskの成果物として保存する manifest（`kagiroi.resident.candidate_manifest.v1`: task_id, base_commit, revision, parent_revision, 変更したパスごとの put（blob, sha256, bytes, mode `100644`/`100755`）または delete、パス順）の組で表す。永続の作業コピーは持たない。manifest は内容の名前 `cand-r<revision>-<sha256>.json`、本文は内容アドレスの blob `cand-blob-<sha256>` に置き、どちらも別名で書いてから置き換えなしで公開する。公開済みの名前は置き換えも削除もしない。どの記録も参照しない候補の成果物は、書込みの動かない再起動時の回復で回収する（Taskごとに合計256 MiBまで）。
- `write` の受付記録は本文を持たず、保存した blob を `content_blob` で指す。保存の成功は、受付時の版・担当・世代を保ったまま次の版の manifest を名前で指す復元点（`resident_operation_finished` の `saved`）を記録した後にだけ返す。
- `resident_operation_finished.result` は型付きで、`saved {revision, manifest}`（write）、`executed {workspace_revision, run_outcome, exit_code, wall_time_ms, stop, cause}`（execute。run_outcome が準備の段階（`dependencies_unavailable` など）や監督の誤りのとき、cause はその下の誤りの固定コード（`dependency_reference_index_invalid` など）で、誤りの文字列やパスは入れない）、`validated {fix_id, verification_id, workspace_revision, passed, outcome, wall_time_ms}`（validate）、`handed_off {handoff_id, to_subject, writer_epoch}`（handoff）、`message_posted`、`left`、`cancel`、`closed {reason}`（ランタイムが固定コードで閉じた）、`resolved {resolved_by, resolved_at_unix_ms}`（所有者が結果不明を解決した、7.3）のいずれか。`stop` は停止要求（`requested_by`: cancel_requested / task_cancelled / task_expired / grant_expired / resident_left / grant_revoked / writer_changed / handoff_closing / server_shutdown / deadline）と停止確認（`stopped` は5秒以内に子処理の木の終了を確認、`stop_unconfirmed` は確認できず結果は `unknown`）を分けて持つ。
- 実行時間: execute・validate の許容時間は開始時（`resident_operation_started.reservation.wall_time_ms`）に予約し、`external.usage.reserved_ms` に積む。終了時に予約を外し、実際に使った時間を `usage.wall_time_ms` に加える。結果が不明なら許容時間の全額を使ったものとする。受付時には前払いしない。execute の許容時間は要求・残り予算・受付期限・Taskの期限・その主体の付与期限の最小で、付与期限で止まった実行は `grant_expired` で記録する。validate の許容時間はプロファイルの上限・残り予算・受付期限・Taskの期限の最小。
- 受付期限（`resident_operation_accepted` の期限）: dispatcher が実行する操作（execute・validate・相談）は、受付から「待ち時間 3,600,000 ms ＋ その操作の予算（10章。validate はプロファイルの上限）」まで。それ以外の操作は、受付からその操作の予算まで。実行の時間は開始から数えるので、ほかのTaskの実行を待っても、待ち時間の内なら使える時間は減らない。期限までに始まらなかった操作は開始せず、`deadline_passed_before_start` で閉じる。記録済みの期限は、待ち時間を分ける前の記録も含めて、書かれた時刻のまま扱う。
- 開始時の再照合: 受付後に変わっていれば開始しない（`closed` の固定コードで閉じる）条件は、Taskの状態、主体の参加と接続、**その主体自身の**許可の変更（他の住人の参加許可や変更では止まらない）、書き込み担当と writer_epoch（担当に結び付く操作）、期待版（write・validate・handoff）、結果不明の有無、各期限。

### 6.1.2 validate（候補の固定と検証）

- 受付の条件: 書き込み担当で世代が現在のもの、期待版が現在の版、保存済みの変更がある（なければ `invalid_input`）、固定済みの候補と未固定の validate（受付済み・開始済み）の合計が `max_candidates` 未満（`candidate_limit_reached`）、結果不明がない、受付済みで未完了の write がない（`resources_busy`。書き込み中の候補は固定しない、A16）。
- 実行はhostのdispatcherが `rop:<operation_id>` で行う。基底ツリーを私有の実行ディレクトリへ展開して manifest を重ね、エージェント経路の後半（`path_scope` 内の変更の確認、提案diff、検証用コピーまたは正規の候補スナップショット、`rust_cargo_test` のSeatbeltの `cargo test --offline --locked` または基準コミットのxtaskによる `kagiroi_development_cycle`、レビューdiff、検証済みツリー）をそのまま使う。エージェントは動かさない。提案diffができた時点で開始（`resident_operation_started`）と固定（`resident_candidate_fixed`）を記録する。それより前に write や権限の変更が入れば、何も記録せず閉じる。開始から固定までの間、write は待つ。固定した版は以後の write で変わらない。
- 操作の予算（10章の受付条件）は、`rust_cargo_test` が600,000 ms、`kagiroi_development_cycle` が1,800,000 ms（どちらもTaskの残り予算以内）。
- 1回の検証のstep数は `budget.max_steps` を1回ごとに数え（Task全体で累積しない）、時間はTaskの実行予算から差し引く。検証はTaskのものとして動き続け、担当交代・退出・引継ぎでは止まらない。止めるのはTaskの終了・期限、その操作の取消、サーバーの停止だけ。
- 判定は候補の外にある（A25）。`kagiroi_development_cycle` は基準コミットのxtaskで判定する。候補が判定側の入力（`xtask/**`, `crates/autogenesis_core/**`, `crates/kagiroi_controller_checks/**`, `crates/kagiroi_gate_plan_report/**`, `crates/kagiroi_task_runtime/**`, `crates/kagiroi_host_admission/**`, `tools/kagiroi_dev_controller/**`, `tools/kagiroi_broker/**`, 計画器の入力, `docs/reference/traceability/autogenesis-impact-manifest.json`, `scripts/kagiroi_dev_cycle.py`, `Cargo.toml`, `Cargo.lock`, `.cargo/**`, `rust-toolchain*`）に触れたら、エージェント経路と同じく合格させず `evaluator_changed` とし、パスを検証記録に残す。`kagiroi_development_cycle` のサイクルは、候補のコードを実行するgateを隔離レーンでだけ動かす。差分がすべて `docs/` 以下の通常の Markdown ファイルであることを計画と凍結済みの基準・候補ツリーの両方で確認し、索引・規約（`doc-index`・`doc-lint`）を隔離レーンで実行する。影響計画が求めた検査がすべて合格すればレビューを依頼できる。追加の `boundary-policy` を要求する文書では、その検査を同じ検証実行に結合するまで `CANDIDATE_EXECUTION_NOT_ISOLATABLE` で停止する。`rust_cargo_test` で `Cargo.toml`, `Cargo.lock`, `build.rs`, `.cargo/**`, `rust-toolchain*` を変える候補は `cargo test` を動かさず `evaluator_changed`（不合格）とし、パスを記録する。住人のメッセージや本文の「合格」は判定に影響しない。
- 結果は `resident_verification_finished` と `resident_operation_finished`（`validated`）。不合格は誤りではなく、Taskは Ready のまま（A31）。証拠は検証ごとの名前 `vr-<16桁>-proposal.diff`, `vr-<16桁>-review.diff`（合格時）, `vr-<16桁>-verify.stdout|stderr`, `vr-<16桁>-verification.json`（`kagiroi.resident.verification.v1`: verifier、事実（ツリー、変更パス、判定側入力）、各stepの記録）で保存し、Taskの参加者が読める。
- `boot_check_remaining` は `kagiroi_development_cycle` だけの結果で、合格ではない（`passed` は false。レビューは依頼できない）。隔離レーンで動かせるgateがすべて合格し、残りが隔離の外で走らせるもの（OSを起動する検査、隔離レーンで動かせないgate、またはその両方）だけのときに記録する。残したgateは何も動かさず、`left_outside_isolation` として記録する。サーバーが自分からOSを起動することはない（`--no-live`）。動かしたgateが1つでも合格していないとき、動かせるgateが1つもないとき、ほかの段階が止まったとき、木や依存が変わったときは `failed` のまま。エージェント経路のTaskは、これまでどおり止まる。
  - サーバーの検査は、隔離内で走るライブラリ試験、保管場所までの親ディレクトリを開くライブラリ試験（名前に `outside_isolation` を含む）、実際に通信する `host_api` と `resident_http` の3組に分ける。後者2組は開始前から隔離の外に残す。所有者が許可した検査では、元のコマンドで3組すべてを実行する。
  - このMacの隔離環境には NASM がない。x86_64 向け Kernel 本体のビルド検査と、同じアセンブラを使う `cargo check --workspace` は、計画にあるときは開始前から隔離の外に残す。ARM64 向けと Kernel のホスト試験は隔離内で実行する。ブラウザ版の起動記録は隔離内で検証器を試し、Node.js が必要な試験を別に残す。起動記録とプロセス間通信の検証器を試す2つのコマンドは、選択済みの開発環境の Python を使い、初期化に必要な `/dev/urandom` の読み取りだけを文書検査と同じ条件で追加する。所有者の検査はどちらの部分も含めてやり直す。検査用の台帳を候補が変更できるようにはしない。
- 隔離の外での検査（所有者の起動検査）: `boot_check_remaining` の固定候補、または前回のこの検査が不合格または未判定だった固定候補について、所有者だけが `POST /owner/tasks/{id}/boot-check` で1回ずつ許可する。本人確認（9章の `run_boot_check`）を、その固定候補の差分と回数に結び付ける。住人の操作・MCPの道具・作業画面のcookieからは始められない。条件は、TaskがReadyで、固定候補が現在の版であり、Taskで1件だけ。候補が `scripts/` の下を変えるときは、検査を動かす側そのものが変わるので受け付けない。
  - 許可した検査は、hostのdispatcherが `boot:<fix_id>:<run>` として始める。許可時間（40分、Taskの期限まで）と60秒がサーバーの世代の残りに収まらなければ、許可を残して次の世代を待つ（`GET /tasks/{id}` の `boot_check_hold`）。住人の実行予算からは差し引かない。
  - 固定した候補を基準コミットの新しいレーンに重ね、差分が許可した `diff_sha256` と一致することを確かめてから、人が自分の変更に使うのと同じサイクル（`scripts/kagiroi_dev_cycle.py run --base <基準コミット> --ensure-target`）をこのMacの上で動かす。候補のコードはビルドも実行も隔離されず、OSの起動まで行う。判定では、すべてのgateがhostで動いて合格し、残りがなく、結果の再利用もないことを求める。
  - 判定する道具（xtask）は、人のサイクルと同じく、変更を入れたレーンのソースから作る。検証記録の verifier は `lane_xtask.<基準コミット>+<diff_sha256の先頭16桁>` で、基準コミットのxtaskで判定する隔離の検証（`base_xtask.<commit>`）と区別する。検査の材料そのもの（xtask、broker、autogenesis_coreなど）を変える候補は、隔離の検証が先に `evaluator_changed` で終わるので、この検査には進まない。gateは候補のコードをこの利用者の権限で動かすので、合格は、差分を読んだ所有者の判断と合わせて初めて意味を持つ。
  - サイクルが判定まで進めば、同じ `verification_id` の `resident_verification_finished`（合格なら `completed`、不合格なら `failed`）が、その固定候補の結果を置き換える。証拠の名前には検証と通しの回数（`-a<回数>`）が付く。合格すればレビューを依頼できる。
  - Apple Silicon の所有者がこの差分に一度だけ許可した起動検査では、有限の `RLIMIT_CPU` を子に継承させると HVF で最初の命令を実行できない。そこでこの経路だけは、プロセスツリーの監視時に各プロセスのユーザー時間とシステム時間を合算し、従来と同じ秒数に達したらツリーを止める。20 ms ごとの観測であり、短命のプロセスや一部の特権変更後のプロセスを含む強制上限は保証しない。監視結果を `cpu_watch` に記録する。起動元に既存の CPU 制限があれば引き上げずに停止する。40分の期限、親の終了・取消時の停止、メモリ監視、ファイル上限、ほかの経路の CPU 制限を維持する。
  - `boot_inconclusive` は起動未確認のため変更を判定できなかった回を示す。hostで全gateを新たに実行して合格し、同一サイクル・ソース世代の起動検査で、終了記録までのダイジェストと起動対象の記録が一致し、`LIVE_TARGET_START_NOT_ACCEPTED` と同じ起動ID・プロセスに対する停止と後片付けの完了が確認できた場合に限る。仮想マシンを起動する前にビルドで落ちた場合は `failed` のまま。合格にはならず、レビューを依頼できない。起動後の動作検査が失敗した場合は `failed` のまま。
  - サイクルが不合格または起動未確認で終わると、検査名・理由・取得できたテスト名を診断用の `-cycle-failure.json` に保存する。住人は `observe` の `external.fixed[].failure_report` にある最新結果の名前で、権限のある `read`（`workspace=artifact`）から読める。所有者が実行した回の標準エラー末尾と起動失敗時の診断は、所有者用の `-owner-output.json` に保存する。住人には共有しない。シリアル出力やテスト名などの診断情報は合否の判定には使わない。
  - 判定まで進まなかった回（所有者の停止、時間切れ、サーバーの終了や再起動、Taskの終わり、このMacの仮想マシンが使用中、など）は `stopped` と理由だけを記録し、固定候補の結果は変えない。所有者はもう一度許可できる。`POST /owner/tasks/{id}/boot-check/stop` は本人確認なしで止める（待っている回と、動かしていた側がもういない回は、その場で終わる）。
  - 検査中にTaskの期限が来たら、期限だけを先に記録する。検査を動かしている側がそれを読んで、始めたものを止め、`stopped` を記録した後で、Taskを閉じる。
- `kagiroi_development_cycle` の検証は、実行ごとに自分のレーンを使う（名前は `t-<Taskの20桁>-<検証の16桁>`、世代の終わりの後の再実行は末尾に `-a<回数>`）。レーンを作る前に、Taskディレクトリの `resident-lanes/<レーン名>/` に索引 `lane.json`（レーン・実行・検証）を永続化する。サイクルの後、結果にかかわらず、実行の記録のうちレーンの段階（`lane-create` 以降）とそれらが登録したファイルを、そこへ `record.json` として凍結する。リースを解放した実行はその場で、各Taskのレーンと同じ保守（子の前に意図を永続化、ダイジェストで束ねた計画、記録から確定する完了）でレーンを回収する。リースを解放できなかったレーンや回収を保留したレーンは、ホストの保守パスがTaskの状態にかかわらず、各 `resident-lanes/<レーン名>/` から同じ保守で回収する。各段階で `record.pending.json` に進捗を保存する。凍結前に停止した場合は、保守側が実行ロックを取得し、Task・レーンの識別子と参照成果物のダイジェストを照合したうえで凍結を再開する。途中記録のない旧レーンや、終了が不明な段階のあるレーンは運用者の判断まで保留する。
- 正規の検証の証拠には、上に加えて、サイクルの記録 `vr-<16桁>-development-cycle.json`、時間の報告 `vr-<16桁>-gate-timing-report.json`、gateの判定 `vr-<16桁>-gate-<id>.verdict.json`（結果の再利用なら `.reuse.json`）、gateレーンの記録 `vr-<16桁>-isolated-candidate-lane.json`、凍結したレーンの記録 `vr-<16桁>-lane.json` がある。どれも実行ディレクトリを回収する前に、それを登録した参照と照合して保存し（各16 MiB以内、1件の結果の参照は64件以内）、検証の事実（`facts.verification`）とそれを含む所有者のレビューはこれらの名前を指す。保存できなかったものは検証記録の `evidence_unpublished` に理由とともに残す。
- `external` の投影では、各固定候補に `current`（候補がまだその版か）を付け、`current_verification` は現在の版の固定候補の検証だけを示す。古い固定候補の遅れた結果はその履歴だけを更新し、現在の版を検証済みに見せない（A26）。

### 6.2 応答

```json
{
  "schema": "kagiroi.resident.response.v1",
  "status": "accepted | completed | rejected | unknown",
  "request_id": "client-stable-id",
  "operation_id": "rop-...",
  "task_id": "task-...",
  "task_state": "ready",
  "external_status": "awaiting_input",
  "event_sequence": 42,
  "location": "mac_host",
  "scope": "mac_host_only",
  "result": {},
  "result_refs": [],
  "poll_after_ms": 2000,
  "error": null,
  "generation": {"generation_id": "gen-...", "ends_at_unix_ms": 0, "remaining_ms": 0, "requests_remaining": 0}
}
```

- 長い操作（execute・validate・handoff）は `accepted` と `poll_after_ms` を返し、結果は `observe` で取得する。一本の要求を長く保持しない（MCPトンネルの120秒期限、A11）。
- `scope` は今回の成立範囲。この契約の実装では常に `mac_host_only`。
- 人間向けの説明文を状態機械の入力にしない。

### 6.3 誤り

| code | 作用 | retry |
|---|---|---|
| `invalid_input` | なし | `fix_input` |
| `unauthenticated`（不正・期限切れ・別宛先のトークン） | なし、私的結果を返さない | `reauthenticate` |
| `not_found_or_forbidden`（未参加・別Task・失効） | なし。存在を明かさない | `none` |
| `stale_grant` / `stale_writer` / `stale_revision` / `stale_boot` | なし | `observe_first` |
| `request_conflict`（同ID・異内容） | なし | `none` |
| `unknown_result_blocks`（結果不明の競合操作あり） | なし | `observe_first` |
| `budget_exhausted` / `candidate_limit_reached` | なし | `none` |
| `resources_busy` | なし | `after_wait` |
| `persistence_failed` | 受付成功を返さない | `same_request` |
| `capability_unavailable` | なし | `none` |
| `generation_lifetime_insufficient` | なし。何も記録しない | `next_generation_same_request` |
| `task_terminal`（終端・取消要求後・期限切れ） | なし | `none`（後続Taskを作る） |
| `task_not_ready`（終端していないがReadyでない: 受け入れ中・承認待ち・反映中） | なし | `observe_first` |
| `presence_required` / `presence_invalid` | なし | 所有者の入口でだけ使う |

検証の不合格は誤りではなく、正常に取得した結果である。

## 7. 受付・重複防止・実行の所有者

### 7.1 同一性

- `op_key = sha256("kagiroi.resident.op-key.v1\0" + connection_id + "\0" + subject_id + "\0" + task_id + "\0" + request_id)`、`operation_id = "rop-" + op_key`。
- `input_sha256` は、型で読み直した `{"operation", "input", "expected_workspace_revision"}` を固定の順序で直列化したバイト列のsha256。トークン、配送時刻、再試行回数、短期接続IDを混ぜない。
- 同じop_key・同じinput_sha256: 記録済みの操作と結果を返す。異なるinput_sha256: `request_conflict`。
- 新しいIDでも、直前の操作の結果が不明なら、ID変更だけで再実行しない（`unknown_result_blocks`）。
- 終端した操作の記録をTaskの記録から消さない。Taskの記録の保持・回収は既存規則に従う。

### 7.2 受付の順序

1. トークンを検証し、接続・主体を確定する。
2. 入力を型で厳密に読む。
3. 主体がTaskに参加中であることを確認する（失効した相手に保存済み結果を開示しない）。
4. op_keyを照合する（同一なら記録を返す、異内容なら競合）。
5. 新規なら、世代の残り寿命、Task状態、grant/writer世代、期待版、期限、予算、結果不明の操作の有無を確認する。
6. Taskの記録の錠の下で、5の条件を再照合して `resident_operation_accepted` を追記する（sequence CAS）。確認後に失効・引継ぎが入っていれば受付を確定しない（A07）。
7. 必要な予約（容量・RAM）を既存の台帳から取り、実行所有者へ渡す。予約と受付の両方を確認できるまで実作用を始めない。競合で不要になった予約は解放する。
8. 実結果を `resident_operation_finished` に記録してから完了を返す。

同じ候補への write・変更可能な execute・候補へ作用するinteract・validate（固定）・handoff は、Taskの正本の順序で直列化する。変更の開始から保存または回復が終わるまで、次の競合する変更を開始しない。状態照会、失効、取消、回復は待たせない。短期の記録の錠と、実作用を所有するRunLeaseを混同しない（設計10.2）。

### 7.3 結果不明

作用後・結果記録前の停止で実状態を確定できない操作は `unknown` として記録し、その候補への write・execute・validate・handoff を `unknown_result_blocks` で止める。新しいIDや読取りでこの制限を解除しない。解除は、所有者が実状態を照合して記録する回復操作だけで行う。独立した読取りや別Taskは止めない（設計8.4）。

回復操作は所有者の入口 `POST /tasks/{task_id}/operations/{operation_id}/resolve`（本文 `{"outcome", "effect"}`、本人確認は不要: 制限を外すだけで権限を広げない）。所有者が確認した outcome と effect（どちらも `unknown` 不可。write を `committed` とはしない: 復元点のない保存は成立しない）を、`resolved {resolved_by: "owner", resolved_at_unix_ms}` を結果とする `resident_operation_finished` で記録する。その実行ディレクトリを回収し、保持していた予約は記録から台帳が精算する。他に結果不明が残っていなければ候補の制限が外れる。

結果不明が残る間は、Taskの取消・期限切れが記録されてもTaskは終端へ進まない（終端の記録は回復操作を受け付けず、その予約と実行ディレクトリが保持されたままになる）。最後の結果不明を所有者が解決した後に `task_cancelled` を記録する。そのため、Taskの記録のイベント上限までの残りには、記録済みの結果不明と、開いている write・execute・validate が不明で終わった場合の回復操作の分も含めて確保し、それを残せない増加（新しい受付など）は受け付けない（A12）。

### 7.4 Taskをまたぐ並行の実行

一つのhostのdispatcherが、別々のTaskの実行を上限の内で並べて動かす。受付・記録・台帳は増やさない。

- 同じTaskの実行は同時に一つ。Taskの中の順序は7.2のとおりで、並行してよいのは別のTaskの実行だけ。
- 上限: 重い実行の合計は、RAM台帳v4が認める根の数と、台帳の予算に大きいほうの段階が入る数の、小さいほうまで（既定の方針では、メモリ64 GiBのMacで4）。`--max-parallel-runs`（1以上、その上限以下の十進の整数）で下げられるが、上げられない。範囲の外は `invalid_parallel_runs` で起動しない。
- 台帳に載らない実行（execute、`rust_cargo_test` の validate、相談、エージェントや提案diffのTask）は、さらに、台帳の予算を除いた残りのメモリの半分に、その停止線（4 GiB）が入る数まで（64 GiBのMacで2）。`kagiroi_development_cycle` の validate は、重い段階の予約を台帳から取るので合計だけに数える。どちらも最少は1で、台帳での待ちと停止線は、並行していても一つのときと変わらない。
- 所有者のリポジトリへ枝を作る反映は、反映どうしでは同時に一つ。反映と外部住人Taskの受け入れは重い実行に数えず、その上限を待たない。
- 順序: 受け付けた（提出・承認された）時刻が古いものから始める。TaskのIDでは決めない。いま始められないもの（上限、容量、世代の残り、保守が持つ実行ロック）は飛ばして次を見る。始めようとして何も記録せずに戻ったものは、ほかの一つが始まるまで後ろへ回す。
- 所有者とデスクトップの表示は記録だけを写す。待っている操作は `accepted`、動いている操作は `started` と示し、待っているものを動いているとは示さない。`/context` の `limits` に二つの上限を示す。
- サーバーの終わりには、すべての実行に停止を求めてから、すべての終わりを待つ。記録の仕方は一つのときと同じで（10章）、次の世代は終わった実行を繰り返さず、待っていたものを一度ずつ始める。

## 8. 所有者専用の入口

既存のloopbackのhost APIに置き、住人の資格情報では呼べない。Host/Originの確認は維持し、権限を増やす操作には本人確認（9章）を必須にする。

| 入口 | 本人確認 |
|---|---|
| v4 Taskの作成（`POST /tasks` にcreate v4） | 不要（外部へ権限を与えない） |
| 招待の発行（`POST /owner/invitations`。任意で、許可のときの初期値になる名前と提供元の `label` と、Taskの期限までの許可の期限 `grant_expires_at_unix_ms`）と取消（`POST /owner/invitations/{invitation_id}/cancel` `{}`。開いている招待だけ） | 不要（招待だけでは何も許可しない） |
| 参加申請の許可（`resident_admitted`）。OAuth の申請は、所有者が打った確認の値をサーバーが本人確認の前に照合する（12.1） | **必須** |
| 許可した接続を別のTaskにも参加させる申請（`POST /owner/connections/{connection_id}/attach` `{task_id, role, operations, grant_expires_at_unix_ms?}`） | 申請は不要（何も許可しない）。その許可は参加申請の許可と同じで**必須** |
| 書き込み担当の割当、許可操作の拡大 | **必須** |
| 失効・退出させる・書き込み担当の解除・レビュー取り下げ・Task取消 | 不要（権限を減らす） |
| 入口を閉じる（`POST /owner/entrance/close` `{}`）。その起動の間だけ | 不要（権限を減らす） |
| すべて取り消す（`POST /owner/entrance/revoke-all` `{}`） | 不要（権限を減らす） |
| レビュー依頼（固定候補→承認待ち）: `POST /tasks/{task_id}/review` `{"fix_id"}`。その固定候補の検証が合格し、候補がまだその版であること（でなければ `stale_revision`）。承認待ちの間、住人の変更（write・execute・validate・handoff・interact）は `task_not_ready` で拒否する | 不要 |
| レビュー依頼の取り下げ: `POST /tasks/{task_id}/review/withdraw` `{}` | 不要 |
| 結果不明の解決: `POST /tasks/{task_id}/operations/{operation_id}/resolve`（7.3） | 不要 |
| 反映の承認（v4 Task） | **必須** |
| 接続の記憶（覚えた接続の登録） | **必須** |
| 本人確認の資格情報の追加登録 | **必須**（初回登録だけは、登録済みの資格情報がない場合に限り、本人確認の代わりにサーバー起動時の一回限りの登録コードで行う。9章） |

許可で記録する提供元は、所有者が選んだ未確認の名前である。direct の申請には `local_test` か `other` を記録できる。OAuth の戻り先がこのMac（127.0.0.1・localhost・`*.localhost`・[::1]）の申請では、この2種類に加えて `mac_muse`、`mac_claude_code`、`mac_codex` も選べる。これら3種類をそれ以外の申請に指定すると、本人確認の応答を使う前に 409 `provider_requires_loopback` で断る。direct やこのMacへの戻り先にクラウドの提供元を指定したときは従来どおり 409 `provider_not_allowed_for_loopback` で断る。表示名から種類を推測せず、過去の `other` はそのまま残す。Mac の作業画面は選択を区別する。ゲストへの `HostViewProviderV1` は従来の4種類だけを表すため、このMacの3種類を `other` として渡す。

OAuth の申請で `offline_access` が要求されていない場合、作業画面はパスキーの確認前に、鍵の期限が発行から10分（600秒）で、その後の利用には再接続が必要と伝える。すでにある接続に作業を追加しても鍵の期限は延びない。

別のTaskへの参加（attach）は、取り消されていない接続の同じ主体のための参加申請を作るだけで、許可は既存の申請の一覧・binding・本人確認の経路を通る。名前と提供元は接続のもののまま変えない。binding の client と戻り先のホストは、その接続の記録済みの参加（`resident_admitted`）から写し、それを読めないときは申請を作らない。新しい接続もトークンも作らない。許可するときは、参加を記録する前にそのTaskを接続へ加える（以後の接続の取消が届くようにするため）。参加が記録されなかったと分かれば外し、分からない間は残す。許可の間に接続が取り消されていたら、記録した参加をただちに取り消す（`connection_revoked_meanwhile`）。1つの接続のTaskは32件まで。

ランタイムの応答を失った許可は、成功とも失敗とも扱わない。サーバーがTaskの記録を読み、参加が記録されていれば許可、されていなければ申請を待ちに戻す。記録を読めない間は、どちらにもしない（`admission_unanswered`。申請の一覧では許可できず、ロスターでは `approving`）。

入口を閉じる操作に応答した時点で、記録しうる住人側の要求は残っていない。以後その起動の間、住人の操作・申請の送信と問い合わせ・DCR・認可の画面・トークンの要求を 503 で断り、Taskの記録にも補助保存にも何も残さない。公開の記述（`/.well-known/...`）は答え続ける。招待・attach・参加申請の許可も断る（`entrance_closed`。本人確認の応答は使わない）。断る・取り消す・退出させる操作は続けられる。許可証と鍵は残り、次の起動で開く。開き直す経路はない。すべて取り消す操作は、開いている招待の取消、待っている申請の拒否、生きている接続の取消（取消済みでも、参加の残るTaskがある接続を含む）を行い、1件ごとの結果を返す。1件でも終わっていなければ `complete: false` とし、まとめて済んだとは言わない。

所有者の画面が読む入口は、どれも何も許可せず、記録もしない。

- `GET /owner/roster`（`kagiroi.resident.roster.v1`）: 入口の状態、申請、招待、接続、決まった申請（最後の8件）と、入口で起きたことの段階（件数、最初と最後の時刻、中継の証明の有無。登録と認可の画面は戻り先のホストも）。招待コード、トークンとそのダイジェスト、送信元のアドレス、state、確認の値を含めない。確認の値は `GET /owner/admissions` だけが示す。初めて鍵を渡した時刻、初めてと最後の連絡の時刻などは、その起動で見たことだけをメモリーに持ち、保存しない。
- `GET /tasks` の外部住人 Task の行の `proposals`: 住人が `next_work` で出した提案（新しい順に8件まで。番号・操作ID・名前・本文・場所）。所有者の一覧だけに出し、ほかの住人の `observe` には出さない。`from_proposal`: その Task の request ID が `next-<操作ID>-u<任意>` の形なら、その操作ID。表示のための結び付けで、許可や範囲の根拠にはしない。
- `GET /tasks` の `entrance`（`rev` と `waiting`）: ロスターの内容が変わると増える番号と、所有者を待っているもののうち先頭の種類と件数（停止の未確認、結果不明、参加の申請、変更の確認、反映の保留、書き込み担当なしの順）。ロスターを読むための新しい定期の問い合わせを増やさない。
- `GET /tasks/{task_id}` の `observed_at`: その起動で操作を受け付けた時刻（イベントの番号ごと、Taskごとに新しい1024件まで。メモリーだけ）。イベントの形とダイジェストは変えない。
- `POST /verification-preview`（`kagiroi.task.verification_preview.v1`）は依頼前の見積もり。所有者の画面で開発サイクルを選んだとき、重複しない相対パス1〜32件を JSON 配列で渡す。現在の HEAD にあるファイルをフォルダも含めて列挙し、重なりを除く。1件でも既存のファイルに対応しない場合や対象が512件を超える場合は、部分集計せず理由を返す。
  - `base` の影響表とサーバーの検査計画を使い、既存ファイルを一つずつ変更した場合の見込みを数える。`isolated_only` は隔離内だけの計画、`outside` は隔離外も必要、`manual` は検査器に届くなど手動確認が必要、`unknown` は未判定。この4項目の合計が `files`。`live` はそのうち影響表が OS 上の検査を求める件数。
  - 各ファイルの見積もりを `items` に返す。`path`、区分 `route`、理由 `reason`、OS 検査の有無 `live`、計画上の検査 `gates`（`id`、該当時の `package`、隔離内なら `isolated` が真）を含む。未判定のときは検査を空にし、OS 検査の要否も未確定とする。延べ8,192項目を超える場合は対象を絞るよう求める。実際の検査では対象の監査後に複数の検査へ分かれる場合もある。
  - 2〜32件の既存ファイルについてすべての分類が確定する場合、同時に変更する場合の計画を再計算し、`combined` に区分・理由・OS検査の有無・検査一覧を返す。範囲外または計画が未確定なら null を返す。単独の検査を加算すると、共通の検査を重ねて数えたり、文書とコードを混ぜることで追加される検査を見落としたりする。画面は選んだファイルだけを再照会し、単独での延べ項目数とまとめた場合の項目数を示す。反映時には原本・対象・明細・同時計画が一致することを再確認する。この操作では検査や提出を行わない。
  - 画面は対象と集計を明細と照合する。利用者はファイル名、検査名、区分で絞り、最大32件を選べる。選んだファイル名を一覧で確認してから原本と計画を再照合し、依頼の変更範囲だけを置き換える。読む範囲の明示指定、検査方法、参加者、権限は変更しない。元の指定は次の編集まで戻せる。選択中は反映または選択解除まで依頼の作成を止める。検索中の Enter で送信しない。読む範囲は案内形式で空欄なら変更範囲に従い、詳細形式では指定を必要とする。実行結果や起動の許可を作らず、実際の依頼では変更全体の差分から改めて検査を選ぶ。ファイルの追加・削除と複数の同時変更は見積もりの対象外。
- `GET /integration`（`kagiroi.task.integration_view.v1`）: 承認して反映したTaskの枝が、いまのHEADと、互いに合うか。検証できた記録のうち、このリポジトリのものだけから作る。ほかのTaskの名前を含むので、住人の入口にはない。
  - `branches`: 完了の順（コミットの時刻）に、HEADにまだないものを優先して32件まで（`accepted` に全体の数と、示していない数）。状態は一つ: `in_head`（HEADの祖先 `ancestor`、または合わせても何も変わらない `no_change`）、`fits_head`、`conflicts_with_head`（ぶつかるパスを20件までと総数）、`ref_missing`、`ref_moved`、`unchecked`（決まった理由）。調べられなかったものを、合うとは示さない。
  - `together`: `fits_head` のものを、その順にHEADへ一つずつ重ねた結果。合わないものは `left_out` に、パスと、どのTaskを重ねた後から合わなくなったか（`collides_with`）を示す。`collides_with` は一つだけで、ほかにもぶつかる相手がいることがある。
  - `candidate`: 合うものだけの手元の枝を、所有者がHEADから作るための命令の文と、できるはずのtree。サーバーは実行せず、統合もpushもしない。
  - `overlaps`: 開いているTask（取消を求められたものを除く）のうち、書ける範囲が重なる組（同じパスか、`/` の区切りで一方が他方の中）と、その場所。警告だけで、何も止めない。
  - 調べ方: 所有者のリポジトリには、参照・索引・作業ツリー・オブジェクトのどれも書かない。一時の私的な裸のリポジトリから所有者のオブジェクトを借り、書き込みをそこだけに限ったSeatbeltの中で `git merge-tree` を動かし、終わりに消す。属性はHEADのものだけを使い、枝の `.gitattributes` では合わせ方を選べない。所有者の設定は読まないので、自作の merge driver は動かず、その対象は普通の文章として合わせる（所有者の手元の結果と違うことがあり、`candidate` の `verify` で確かめる）。
  - 一度に一つだけ調べ、全体で15秒まで。`status` は `checked`・`incomplete`（調べ残しがある。60秒後の問い合わせから調べ直す）・`checking`（ほかの問い合わせが調べている間）。答えはメモリーだけに持ち、HEAD・記録・枝の先が変わるまで使う。
- `GET /owner/desktop-view`（`kagiroi.desktop.host_view.source.v1`）: 同じMacのデスクトップが写しとして読む16 KiBまでの要約。所有者を待っているものの順に3行までで、ID・ホスト・パス・AIの文章・コード・トークンを含めず、文字は制御・並び替え・幅のない文字を除く。権限を持たず、guest内の参加の証拠にならない（A35）。
  各行の `row_key` は作業と参加者の組を起動内で照合する16桁の16進数で、再起動すると変わる。権限を与えず、表示用の短い `tag` が重なっても行を区別できる。
- `GET /context` の `start_hint`: このサーバーを起動し直す `scripts/kagiroi_workbench.py` の一行（秘密はファイルのパスだけ）。起動する経路はない。

本人確認が実装されるまでの経路は作らない。v4 Taskの承認・参加許可は、本人確認なしでは常に `presence_required` で拒否する。既存v2 Taskの承認の動作は変えない。ただし、外部AIがこのMac上で任意の処理を起こせる接続（dotsの接続済みMac）を有効にする構成では、v2の承認にも本人確認を必須にする設定を有効にしなければならない。この設定で起動したサーバーは、設定前に本人確認なしで記録されたまだ反映していない承認を反映せず保留する（`reflection_hold.reason` = `approval_without_owner_presence`）。所有者はTaskを取り消すか、記録済みの同じ値を本人確認で確かめる（確認は反映の記録の `owner_presence_confirmation` に残し、承認の記録は変えない）。保留は、反映を始める入口の前とランタイムの実行ロックの下の両方で確かめる。確認はTask記録の横の確認ファイル（`kagiroi.owner_presence.confirmation.v1`: 確認した承認・時刻・検証した記録）に置き、記録が付与済みの承認の binding と一致し、その資格情報が登録済みのときだけ有効とする。再起動による回復で完了を記録するときも、反映の記録に確認を含める。保留は設定している間だけ続く: 設定して起動したサーバーは保留した承認に印を残し、設定せずに起動したサーバーはその承認を確認なしで反映し、Task（`presence_warning`）と起動記録でそれを示す。設定しないときの動作は変えない。

## 9. 所有者本人確認（設計6.5）

方式: WebAuthn（パスキー）。`userVerification: "required"`。プラットフォーム認証器（Touch ID、またはmacOSのパスワード入力）と、別端末（iPhone等のハイブリッド接続）の両方を同じ検証で受ける。独自の暗号方式を作らず、ブラウザとOSの機能を使う。

- RP IDは `localhost`。本人確認を伴う所有者画面は `http://localhost:<port>` で開く（WebAuthnはIPアドレスをRP IDにできない）。Hostの確認は `127.0.0.1:<port>` と `localhost:<port>` の両方を受ける。ブラウザは `localhost` を `::1` から試すため、サーバーは `127.0.0.1:<port>` と `[::1]:<port>` の両方で待ち受ける（どちらもloopbackだけ）。`[::1]:<port>` を他のプロセスが持つとき、本人確認を使う構成（資格情報が登録済み、またはすべての承認で必須）では起動しない（`loopback_ipv6_port_held_by_another_process`）。それ以外の構成では起動するが、資格情報の登録を受け付けない。起動時にシステムのリゾルバで `localhost` を引き、サーバーが待ち受けていないアドレス（127.0.0.1以外の127/8、`fe80::1%lo0` のような古いhostsの行、loopback以外）が含まれるとき、または引けないときも同じように扱う（`localhost_resolves_to_an_address_this_server_does_not_hold` / `localhost_unresolved`）。
- 登録: 公開鍵はSPKI（P-256、ES256）で受け、`clientDataJSON` の type・challenge・origin、`authenticatorData` のrpIdHash・UP・UVを確かめて保存する。初回登録は登録済み資格情報がないときだけ、サーバーが起動時に標準エラーへ表示する一回限りの8文字の登録コードで許す。コードは標準エラーが端末のときだけ発行して表示し、ログ・記録・HTTPの応答には出さない。登録要求（challengeの要求と登録の両方）に含め、登録できるのは1件だけ。誤ったコードは1秒に1回・1時間に600回までに制限する（429 `presence_bootstrap_rate_limited`。締め出さない）。状態の応答はコードが発行されているかを示さない。2つ目以降は既存資格情報の本人確認を要する。
- 確認の要求: 所有者の画面が `{purpose, binding}` を送り、サーバーが32バイトの一回限りのchallengeを発行する。有効120秒で、単調時計と実時刻のどちらかで120秒を過ぎたら失効する（スリープ中も失効する）。サーバーは `binding_digest = sha256(固定順序で直列化した {"purpose", "binding"})` を記憶する。未使用のchallengeは登録用（4）と確認用（16）で別の上限を持ち、期限切れを捨ててから上限で拒否する（503 `presence_challenges_busy`）。登録用は登録できるときだけ発行する（資格情報がない間は登録コードを要する）。
- 検証: 所有者の操作と同時に送られたassertionについて、challengeの一致と未使用、purposeとbindingの再計算値の一致、origin、rpIdHash、UPとUV、ES256署名（`authenticatorData || sha256(clientDataJSON)`）、署名カウンタの単調増加（0でない場合）を確かめる。成否にかかわらずchallengeは1回で消費する。検証できたassertionの署名カウンタは、その後に操作が拒否されても保存する。記録を受け取るランタイムも、purposeと操作の値からbindingを再計算し、記録の `purpose` と `binding_sha256` が一致することを確かめる。
- purposeとbinding:

| purpose | binding |
|---|---|
| `approve_reflection` | task_id, approved_sequence, review_diff_sha256, source_commit, target_branch |
| `admit_resident` | task_id, grant_epoch（変更前のTaskの値）, admission_request_id, connection_id, role, operations, expires_at_unix_ms。OAuth の申請ではさらに oauth_client_id と oauth_redirect_host（両方。招待の流れにはなく、digest にも入らない） |
| `assign_writer` | task_id, subject_id, writer_epoch（変更前のTaskの値）, before（変更前の許可）, after（変更後の許可）。許可は `{"role", "operations"}` |
| `expand_grant` | task_id, subject_id, grant_epoch（変更前のTaskの値）, before, after（許可の形は `assign_writer` と同じ） |
| `run_boot_check` | task_id, fix_id, verification_id, diff_sha256（固定候補の提案diff）, source_commit, run（この固定候補で何回目の検査か。1から） |
| `remember_connection` | connection_id, client_id, 表示名 |
| `register_presence_credential` | 追加する資格情報のIDのsha256と、公開鍵（SPKI）のsha256 |

- binding の直列化: `binding_sha256`（= `binding_digest`）は、`{"purpose": purpose, "binding": binding}` を空白なしのJSON（キーは purpose, binding の順、binding のキーは上の表の順、許可のキーは role, operations の順）にしたUTF-8バイト列のsha256を64桁の小文字16進で書いたもの。値は記録と同じ型で書く（role は `writer|reader`、operations は参加許可に記録する順の操作名の配列、期限は整数、admission_request_id は1〜128文字の `A-Z a-z 0-9 . _ - :`）。
- `assign_writer` の許可: role はその主体が書き込み担当かどうか（before は `reader`、after は `writer`）、operations はその主体の参加許可に記録した操作（割当で変わらない）。
- 世代: `admit_resident` と `expand_grant` の binding は変更前のTaskの `grant_epoch` を、`assign_writer` の binding は変更前の `writer_epoch` を含む。ある参加許可・割当のための記録は、失効・退出・解除の後の同じ変更には一致しない（世代が進むため）。参加申請ID（admission_request_id）はTaskごとに1回だけ記録し、同じIDの2回目は受付の関数と記録の再生の両方で拒否する（`invalid_input`）。
- 参加許可は記録自身の欄と変更前の `grant_epoch` から、書き込み担当の割当は記録の subject_id、その主体の参加許可、変更前の `writer_epoch` から binding を計算し直し、一致するときだけ記録する（受付の関数と記録の再生の両方）。
- 記録: 承認・参加許可等の記録に `{"schema": "kagiroi.owner_presence.v1", "kind": "webauthn", "user_verified": true, "credential_id_sha256", "challenge_sha256", "purpose", "binding_sha256", "authenticator_attachment"}` を残す。8つのキーはすべて必須で、ダイジェストは64桁の小文字16進。`authenticator_attachment` はクライアントの申告（`platform`・`cross-platform`・申告なしは null）で、判定に使わない。秘密や生のassertionをログ・作業領域・引継ぎへ保存しない。
- 本人確認として認めないもの: loopbackからの到達、Host/Originの一致、利用者が読めるファイル・環境変数・引数に置いた秘密、作業画面のcookieやトークン、ボタンを押すだけの確認。

残る限界（明記）: 同じ利用者として動くプロセスがKagiroiの状態ディレクトリを直接書き換えられる場合、登録済み公開鍵の差し替えはこの入口では防げない。また、Kagiroiを経由しない操作（例: 直接の `git` 操作）はこの入口の外にある。この本人確認が閉じるのは「承認等の入口を、正しい値をそろえて呼ぶ」経路である（A36）。dotsの接続済みMacの経路は、本人確認の実装後も、この限界を表示して所有者が個別に判断する。

## 10. 世代交代（設計13.4）

- 上限（稼働時間・要求数）は既存の設定のまま維持する。黙って延長・撤廃しない。
- `describe` と各応答に `generation`（generation_id、ends_at_unix_ms、remaining_ms、requests_remaining）を含める。作業画面にも表示する。
- `requests_remaining` は住人の入口の要求予算の残り。住人の入口は所有者の入口の要求数（`--max-requests`）を使わず、同じ数の別の予算を持つ。数えるのは認証（招待コード・申請の秘密・トークン）と毎分の上限（招待ごと・申請ごと・接続ごと）を通った要求だけで、description と、認証か毎分の上限で断った要求は数えない。住人の予算が尽きると住人の入口だけが `generation_lifetime_insufficient` を返し、所有者の入口と世代は続く。所有者の要求は住人の予算を使わない。
- 変更操作の受付条件: `操作の予算 + 60,000 ms ≤ remaining_ms` かつ `requests_remaining ≥ 16`。操作の予算は write・interact・leave・cancel が5,000 ms、execute が要求した `max_wall_time_ms`、validate がプロファイルの上限、handoff が旧担当の停止待ちを含む上限。どの操作も5,000 ms 未満の予算とは数えない（最短の予算を受け付けない世代は、どの変更操作も受け付けない）。満たさない場合は作用の前に `generation_lifetime_insufficient`（retry: `next_generation_same_request`）を返し、**何も記録せず予約も作らない**。同じrequest_idは次の世代で一度だけ通常どおり受け付ける。既に受け付けた同じIDは、通常の再送照合を優先する。
- 予定された終了: 新しい変更受付を閉じる → 実行中の有限の操作を予算内で完了させるか取消して停止を記録する → 固定候補の検証はTaskの方針で完了または取消して未完了と記録する → 終了状態を保存する。
- 次の世代: 13.2の「ホスト再起動」と同じ照合（受付済み未開始の操作、実行所有者、予約、期限、引継ぎ段階）。取消した検証の再投入は同じ fix_id・verification_id へ収束させる。世代の終わりに実行中の validate は、その固定候補の検証結果を `cancelled_generation_end`（不合格で、検証済みとしない）として記録し、操作は開始済みのまま残す。次の世代はその validate を同じ fix_id・verification_id で一度だけ実行し直し（新しい固定も並行の実行も作らない、証拠は `vr-<16桁>-a<回数>-*`）、その結果が `cancelled_generation_end` を置き換える。開始時に予約した時間は、前の実行が使った分を引いて引き継ぐ。受付済みで未開始の execute・validate・相談は、その実行に使える時間と60,000 ms がその世代の残りに収まるときだけ開始し、収まらなければ何も記録せずに十分な時間のある世代を待つ（所有者の Task 詳細の `resident_start_holds` に出る。待てるのは6.1.1の受付期限まで）。Taskの期限と許可の期限は壁時計で再評価し、世代の間に過ぎたものは次の世代の最初の応答より前に記録する。世代の終了を理由に延長しない。新しいTaskを作らない。
- 世代の間は中継・トンネルが利用不可を返す。永続受付のない成功ACKを出さない。
- 次の世代は所有者が既存の起動経路で起動する。自動再起動する常駐の仕組みは、所有者の具体的な承認なしに追加しない。
- 世代の終了をTaskの取消や住人の退出として記録しない。実行中の操作は、その操作だけを停止の要求 `server_shutdown` と停止の確認で記録する。
- 所有者の `/context` と `/health` は `server_generation`（generation_id、ends_at_unix_ms、remaining_ms、requests_remaining、closing）を返す。`requests_remaining` は上と同じ住人の予算の残り、`closing` は、いま届く変更操作を最短の予算でも受け付けないこと。

## 11. 引継ぎ（設計11.2）

1. 引継ぎ先が同じTaskに参加中であることを確認する。
2. `resident_handoff_progressed(closing)`: 旧担当の新しい変更受付を閉じる。
3. 旧担当の実行・配送中・取消中の変更要求を終了または失効させ、停止を確認して `old_writer_stopped` を記録する。停止を確認できなければ先へ進まない。
4. 不変の候補を確定し（その時点の版と manifest のダイジェストを引継ぎ記録に固定する。検証の固定 `resident_candidate_fixed` は validate だけが行い、引継ぎは検証を新しく投入しない）、引継ぎ記録（`kagiroi.resident.handoff_record.v1`、名前 `handoff-<16桁>.json`: 目的、基準、候補の版とダイジェスト、差分、検証結果とその範囲、失敗した試み、未解決事項（引継ぎ元の住人の説明として印を付ける）、結果不明の操作、残予算、許可範囲、各項目の出所・記録上の位置・版）を成果物として保存し `candidate_fixed` を記録する。私有領域や秘密・トークンを含めない。
5. `resident_writer_assigned` と `activated` を記録し、新しい担当とwriter_epochを確定する。
6. 新担当が `observe` で同じ候補と残件を取得できることを確認する。

途中で止まっても保存済みの段階から再開する。検証中のhost処理は住人と別の所有者であり、引継ぎだけで二重に投入しない。

- 段階はhostのdispatcherが記録から1段ずつ進める（実行ロックを取らない。再起動後も最後に記録した段階から続ける）。`closing` 以降、旧担当の新しい変更は `stale_writer` で拒否し、受付済みで未開始の変更は `handoff_closing` で失効させ、実行中の execute は `handoff_closing` で止まる。開始済みの validate は待たない。
- 操作の予算（10秒）の間に旧担当の停止を確認できなければ、引継ぎの操作は `expired`（`closed: old_writer_not_confirmed_stopped`）で終わり、段階は `closing` のまま `activated` にしない（A16）。同じ当事者の新しい handoff が、その段階から続ける。
- `activated` の前に、所有者が書き込み担当の役割で参加を許可した引継ぎ先へ、新しい本人確認なしで `resident_writer_assigned` を記録する（許可は参加許可の時点で本人確認済み）。Taskの取消・期限では `aborted` を記録して閉じる。
- 各段階で当事者を確かめ直す。引継ぎ先が書き込み担当の役割で参加していない（退出・失効・期限）、または旧担当が担当でなくなった（解除・失効）なら `aborted` を記録し、旧担当の役割は戻さない（解除する）。担当は所有者が本人確認つきで割り当て直す。引継ぎの操作は理由（`handoff_target_gone` など）を付けて閉じる。結果が不明のまま終わった旧担当の実行は、停止を確認できていないものとして扱う。
- 所有者は `POST /tasks/{task_id}/handoff/abort` で開いている引継ぎを中止できる（本人確認不要）。
- 期限切れで `closing` に残った引継ぎを同じ当事者の新しい handoff が引き継いだときは、その引継ぎのIDのまま最後まで進め、最後の段階に達したら新しい handoff を終える。

## 12. 外部向けの接続（工程03）

- 住人用の入口は既存のhost APIとは別のloopbackのリスナーに置く。Bearerトークンだけで認証し、cookieやOriginを信頼しない。
- `GET /.well-known/kagiroi-resident`、`GET /.well-known/oauth-protected-resource`、`GET /.well-known/oauth-authorization-server`、`POST /oauth/register`、`GET|POST /oauth/authorize`、`POST /oauth/token`、`POST /resident/v1/admissions`、`GET /resident/v1/admissions/{id}`、`POST /resident/v1/operations`、`GET /resident/v1/operations/{id}`、`GET /resident/v1/events`、`POST /mcp`（Streamable HTTP、6.1 の操作を tools として公開）。
- 認可の判定と鍵はKagiroi側（Mac）に置く。トークンは推測不能な不透明値で、Kagiroi側はハッシュだけを保存する。アクセストークンの有効期間は600秒以内、宛先（resource）をKagiroiの入口に固定する。PKCE（S256）必須。トークンをURLのクエリへ入れない。
- 中継・トンネルは外向きの接続で要求を転送するだけで、資格情報を発行せず、資格情報を作れる鍵を持たず、作業本文や結果を永続保存しない。ただし中継は通る認可コード・code_verifier・アクセストークン・更新トークンを平文で読めるため、所有者が許可した範囲の住人の操作を単独で行え、所有者が接続を取り消すまで更新を続けられる。承認・参加の許可・権限の拡大はできない。止める手段は接続の取消（12.1 の中継の脅威）。
- 初回の接続は招待（有効5分、一回限り、128 bit以上の招待ID、8文字のコード、失敗5回まで。OAuth の認可の画面での誤りは招待ではなく client に数える、12.1）に対する参加申請で始まる。申請は直ちに「確認待ち」を返し、所有者の許可（本人確認つき）までTaskの詳細や能力を開示しない。
- 最初の実アカウント経路は、所有者の決定（2026-11-23）によりOpenAIのSecure MCP Tunnelを先に試す。公開の中継はコードとローカル試験までとし、外部への配置は別途の承認事項とする。

### 12.1 OAuth・MCP・中継の実装

- 公開の基点: 所有者が `--resident-public-url https://host[:port]`（中継やトンネルが外へ示す住人用リスナーの基点。パスなし）を指定する。指定がなければ `http://127.0.0.1:<住人用ポート>`。これが OAuth の issuer で、MCP の resource は `<基点>/mcp`。
- メタデータ: `GET /.well-known/oauth-protected-resource` と `GET /.well-known/oauth-protected-resource/mcp`（RFC 9728: resource、authorization_servers、bearer_methods_supported `header`、scopes_supported `resident`。`offline_access` は載せない）、`GET /.well-known/oauth-authorization-server`（RFC 8414: 認可・トークン・登録の各 endpoint、response_types `code`、grant_types `authorization_code`・`refresh_token`、code_challenge_methods `S256` だけ、token_endpoint_auth_methods `none`、`authorization_response_iss_parameter_supported: true`、`client_id_metadata_document_supported: false`）。
- クライアントの登録: DCR（`POST /oauth/register`、RFC 7591）で公開クライアントだけを受ける。redirect_uris は名前のホストの https か loopback の http（127.0.0.1・localhost・[::1]）を1〜8個とし、認可では完全一致で照合する。client_name は所有者に確かめていない名前として示す。知らないメタデータは無視する。登録は送信元ごとに毎分10件まで。登録は `<state>/resident/oauth_clients.json`（0600）に残り、上限64件で、生きている接続（取り消されておらず、期限内のトークンがある）が使っていない登録だけが席を譲る（コードを一度も使っていない登録は10分後から）。送信元は、server を `--resident-relay-secret-file <中継の秘密のファイル>`（0600 の自分のファイル。`relay_client.py` が名乗りに使うものと同じ）で起動し、Mac 側の中継クライアントが付けた証明（`Kagiroi-Relay-Proof`: `Kagiroi-Relay-Source` の値の HMAC-SHA256。鍵は秘密そのものから作り、中継の公開側が持つ秘密の SHA-256 からは作れない）が合うときだけ、中継の `Kagiroi-Relay-Source`。ほかの要求はすべて loopback 自身（`local`）に数える。中継の公開側も Mac 側も、外から来た同名のヘッダーを捨てる。
- 残る制約: トンネルの後ろでは要求はすべて loopback（`local`）の窓を共有する。認可の画面に届く者は、所有者自身のコード入力や登録を窓の終わり（最長1分）まで 429 にできる（招待は閉じない）。DCR は誰でもでき、登録の席（64件）を埋めれば、新しい登録を最長10分断らせられる。中継を使い server に中継の秘密を渡すと、窓は送信元ごとになる。
- CIMD は実装しない。client_id が HTTPS の文書で、それを取得する TLS クライアントがサーバーにないため。ChatGPT は registration_endpoint があれば DCR を使う（所有者の P11 で確かめる）。
- 招待は流れを決めて出す（`POST /owner/invitations` の `flow`: 既定の `direct` は `POST /resident/v1/admissions` 用、`oauth` は認可の画面に打つコード用）。コードは自分の流れでしか開かない。
- 認可: `GET /oauth/authorize` が client、redirect_uri、PKCE（S256 だけ）、resource（`<基点>/mcp` と一致）、state、scope（`resident` と `offline_access`）を確かめ、招待コードを尋ねる画面を返す（script・画像なし、style は CSP に SHA-256 で名指しした固定の一つだけ、form は同じ origin だけ、`X-Frame-Options: DENY`）。申請が一致して所有者が決めるまでは、どの誤りも画面の「やめる」も画面で答え、redirect_uri へは送らない（RFC 9700 4.11.2）。認可の画面（「Kagiroi につなぐ」）は、自分で開いた画面かどうかを先に尋ね、招待コードを入れる前に「許可したあとの行き先」（戻り先のホスト）を示し、そこがつなごうとしている相手の行き先（ChatGPT なら chatgpt.com）でなければ招待コードを入れないことを書く。名乗った名前は、確かめていないものとして最後に小さく示す。コードの入力は client ごと・送信元ごとに毎分10回まで（誤りも数える）。コードが開いている OAuth の招待と一致すると、client・redirect_uri・code_challenge・resource・state に結び付いた参加申請を作り、待ちの画面へ移る。誤ったコードは打った client に数え、招待の寿命（5分）の間に5回で、その client は窓が終わるまで 429 になる。招待には数えない（画面には招待 ID がなく、招待に数えると画面に届く誰もが開いている招待を閉じられる）。direct の招待の誤りは従来どおりその招待に数える（招待 ID を知る者しか数えられない）。当て推量は 31^8 通り・招待の寿命5分・送信元ごと毎分10回・登録64件までで届かない。
- 確認の値: 待ちの画面（「Macで許可してください」）に、待ちのセッションと PKCE の challenge から作る6文字の確認の値と「許可したあとの行き先」を出し、所有者の申請一覧（`GET /owner/admissions` の `oauth_confirmation`）にも出す。所有者は、待ちの画面の6文字を作業画面に打つ。`POST /owner/admissions/{admission_id}/approve` はその値（`oauth_confirmation`。空白とハイフンは無視し、大文字と小文字を区別しない）を必須とし、本人確認の応答を使う前に、違いの位置によらない時間で照合する。無ければ 409 `oauth_confirmation_required`、違えば 409 `oauth_confirmation_mismatch` で、何も記録せず、申請も本人確認の応答もそのまま残る。確認の値はブラウザと申請を結び付けるだけで、名乗った名前と戻り先は誰かの証明にならない。許可の本人確認（`admit_resident`）は client（oauth_client_id）と戻り先のホスト（oauth_redirect_host）にも結び付き、その値は参加の記録にも残る（9章）。
- 許可・拒否の後: フォームの POST の後の最初の表示はこの origin の画面のままで、その画面が求める再読み込み（`next=1`）だけが redirect_uri へ `code`・`state`・`iss`（拒否・期限切れは `access_denied`）で戻す（`form-action 'self'` が別 origin への転送を止めないように）。コードは60秒・一回限りで、client・redirect_uri・PKCE・resource に結び付く。引き換えが済んだ後の画面は「鍵を渡しました」と示し、相手に届いたとも、つながったとも言わない。client がコードを引き換えている間の再読み込みは「処理中」の画面で待たせ、認可を消さない（使用済みの印が残り、後の同じコードの再提示を見つけて接続を取り消す）。
- トークン: `POST /oauth/token`（form）。`authorization_code` は PKCE を照合し、resource を付けるなら一致を要する。`refresh_token` は同じ client だけが回転でき、回転・再使用の検出・30秒の猶予は招待の流れと同じ。アクセストークンは不透明な600秒のもので、audience は MCP の resource。MCP にだけ使える（招待の流れのトークンは `/mcp` で、OAuth のトークンは `/resident/v1/...` で使えない）。更新トークンは `offline_access` を求めたときだけ出す。コードはトークンを保存できたときに使用済みになり（保存に失敗したら同じコードで再試行できる）、その後の同じコードの再提示は接続を取り消す。誤りは RFC 6749 5.2 の形。
- MCP: `POST /mcp`（Streamable HTTP。応答は JSON だけで、`GET /mcp` は 405、セッション ID はない）。トークンがないか無効なら 401 と `WWW-Authenticate: Bearer resource_metadata="<基点>/.well-known/oauth-protected-resource/mcp"`。`initialize` は `2025-03-26`・`2025-06-18`・`2025-11-25`・`2026-07-28` なら同じ版で、ほかは最新の版で答え、接続ごとに記録して所有者の接続一覧に示す。ほかに `notifications/initialized`、`ping`、`tools/list`、`tools/call`。
- 道具: `kagiroi_describe`・`kagiroi_observe`・`kagiroi_read`・`kagiroi_write`・`kagiroi_execute`・`kagiroi_validate`・`kagiroi_interact`・`kagiroi_handoff`・`kagiroi_cancel`・`kagiroi_leave` の10個。`readOnlyHint: true` は describe・observe・read だけ。所有者だけの操作の道具はない。引数は 6.1 の task_id、request_id（必須）、操作の種類が求める世代と input で、入力の JSON Schema はランタイムの入力型の構文解析器に照らして試験で固定する。`tools/call` は `POST /resident/v1/operations` と同じ処理を通る（同じ主体、接続ごとの窓、住人の予算、request_id による重複防止）。長い操作は `accepted`（operation_id、poll_after_ms）で答え、30秒を超えて要求を保持しない。MCP Tasks 拡張は示さない。
- 中継（ローカルのコードと試験だけ。配置は未承認）: `tools/kagiroi_resident_relay/relay_server.py` は公開側で、Kagiroi の資格情報を作れる鍵を持たず（持つのは Mac との接続の TLS の鍵と、Mac の秘密の SHA-256 だけ）、何も保存も記録もせず、Mac が接続していなければ 503 を返す。公開側は同時接続64・処理中32（本文を読む前に取る）・要求のヘッダーと本文をまとめて10秒の期限・送信元ごとと全体の毎分の上限、Mac 側の受け口は認証前の接続4つまで・4 KiB までの名乗り・TLS の握手と名乗りをまとめて10秒の期限で、一つのインターフェースだけで待つ。期限は、どれほど遅く少しずつ届いても、接続を閉じる。`relay_client.py` は Mac 側で、中継へ外向きに TLS で接続し、所有者が作った中継の証明書だけを受け、所有者が作った秘密で名乗り、住人用リスナーの経路だけを転送し、中継が名乗る送信元に証明（`Kagiroi-Relay-Proof`）を付ける。中継は OAuth にも操作にも自分で答えず、所有者の許可なしに資格情報を作れない（A38）。
- 中継の脅威: 配置先が中継の前で HTTPS を終えるので、中継を動かす者（乗っ取った者を含む）は、通る要求と応答を平文で読み、書き換えられる。Mac が転送する OAuth のやり取り（/oauth/...）も通るので、認可コード・PKCE の code_verifier・アクセストークン・更新トークンを得る。それらで、許可の範囲の住人の操作（読み取り、許可があれば書き込み・実行・検証・引継ぎ）を単独で行え、所有者が接続を取り消すまで更新を続けられる。確認の値は中継に対する守りにならない（中継は認可の画面と待ちの画面も通すので、自分の申請の確認の値を所有者のブラウザに見せられる）。道具の呼び出しの書き換えや、使用済みのコード・更新トークンの再送による接続の取消もできる。止める手段は所有者による接続の取消（`POST /owner/connections/{connection_id}/revoke`）。所有者の入口には届かず、参加の許可・許可の拡大・所有者の許可のない資格情報の発行はできない（どれも Mac での所有者の本人確認が要る）。運営者を信頼できない中継は使わない。

## 13. 受入条件との対応

各受入（A01〜A39）の判定は「合格」「実装不具合」「設定・提供条件により実行不可」「未対応」「未試験」で記録し、未試験を合格へ置き換えない。番号の意味は [外部のAIが Task に参加する仕組み](../plans/external-ai-v5.1-implementation-instructions.md) にある。
