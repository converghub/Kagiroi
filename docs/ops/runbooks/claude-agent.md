---
doc_id: OPS-RUNBOOK-CLAUDE-AGENT
type: runbook
status: active
owner:
  - apps
  - docs
version: 2026-11-claude-agent-v1
source_of_truth: docs
applies_to:
  - crates/kagiroi_task_runtime/claude_sidecar/**
  - crates/kagiroi_task_runtime/src/claude.rs
  - apps/codex_app_server/src/host.rs
  - apps/codex_app_server/src/host_main.rs
  - apps/codex_app_server/src/resident_http.rs
  - scripts/kagiroi_workbench.py
  - tools/kagiroi_resident_client/resident_client.py
  - tools/kagiroi_resident_client/local_ai_setup.py
  - tools/kagiroi_resident_client/guest_team.py
  - tools/kagiroi_resident_client/guest_learning.py
  - tools/kagiroi_resident_client/guest_worker.py
  - tools/kagiroi_resident_client/guest_lab.py
  - tools/kagiroi_resident_client/lab_checks.py
  - tools/kagiroi_resident_client/lab_codec.py
  - tools/kagiroi_resident_client/lab_example.json
  - tools/kagiroi_resident_client/lab_guest.py
  - tools/kagiroi_resident_client/lab_infer.c
  - tools/kagiroi_resident_client/lab_pack.py
  - tools/kagiroi_resident_client/lab_runtime.py
  - tools/kagiroi_resident_client/lab_session.py
  - tools/kagiroi_resident_client/lab_weights.py
related_tests:
  - tools/kagiroi_resident_client/tests/guest_lab_test.py
  - tools/kagiroi_resident_client/tests/lab_checks_test.py
  - tools/kagiroi_resident_client/tests/lab_codec_test.py
  - tools/kagiroi_resident_client/tests/lab_infer_test.py
  - tools/kagiroi_resident_client/tests/lab_pack_test.py
  - tools/kagiroi_resident_client/tests/lab_session_test.py
  - tools/kagiroi_resident_client/tests/guest_team_test.py
  - tools/kagiroi_resident_client/tests/guest_learning_test.py
  - crates/kagiroi_task_runtime/claude_sidecar/install_test.py
  - crates/kagiroi_task_runtime/claude_sidecar/sidecar_check.mjs
  - crates/kagiroi_task_runtime/src/claude_tests.rs
  - crates/kagiroi_task_runtime/tests/agent_task.rs
  - apps/codex_app_server/tests/resident_http.rs
  - tools/kagiroi_resident_client/tests/resident_client_test.py
  - tools/kagiroi_resident_client/tests/local_ai_setup_test.py
  - tools/kagiroi_resident_client/tests/hermes_shape_test.py
  - apps/codex_app_server/tests/task_view_check.js
  - scripts/tests/kagiroi_development_commands_test.py
supersedes: []
validated_at:
  commit: pending
  ci_job: local-claude-agent-runbook-drill-2026-11-12
replaced_by: null
generated_from: null
release_proof: false
acceptance_eligible: false
direct_merge: false
---

# Claude agent 運用 runbook

Kagiroi の作業サーバー（Task server、`codex_app_server_host`）から、自分の Claude Code に作業を頼むための手順。
Claude adapter（`claude_agent_sdk`）の導入、照合、起動、停止、復旧、更新、rollback を扱う。

- 既定では使えない。使う人が自分の Claude API キーのファイルを指定して server を起動したときだけ動く。
- 動くのは、使う人が自分で入れた Claude Code そのものである。Kagiroi は Claude Agent SDK を通して起動し、
  Claude Code を書き換えない。同梱も配布もしない。
- 料金は、その API キーの持ち主に請求される。
- Kagiroi は Anthropic が作ったものでも、承認したものでもない。

対話、追加の指示、session の再開は対象外。

## 境界

- 使う認証は、server を起動する人が自分で用意した Claude API キーだけ。claude.ai（Pro、Max など）のログインは
  使わない。Anthropic の決まりでは、承認を受けていない第三者の製品は claude.ai のログインや利用枠を
  提供できず、API キーを使うことになっている（下の「API キーの扱い」の一次資料）。別 provider、別 model への
  自動切替もない。
- この文書・Task の依頼文・log・issue に、API キーや Claude Code の `auth status` の出力を貼らない。
- ここで作る記録（install の report、deployment manifest、server log、broker の terminal）は
  すべて host 診断であり、`acceptance_eligible=false`、`release_proof=false` のまま。manifest は
  「どの binary がどの source とどの sidecar で動くか」の照合記録であって、受入や release proof ではない。

## 何が固定されているか

正本は `crates/kagiroi_task_runtime/claude_sidecar/pins.json`。値は install の report と
deployment manifest に毎回記録される。

| 構成要素 | 固定の仕方 |
| --- | --- |
| server binary | clean な checkout の1 commit から broker で build し、placement へコピーして manifest で sha256 を記録 |
| sidecar | sidecar.mjs・pins.json・package-lock.json・package.json の4 file から決まる id（32桁 hex）の directory に導入。server binary はこの4 file を compile 時に取り込み、別の id や1 byte でも違う導入を拒否する |
| SDK と依存 | package-lock.json の integrity と、node_modules の tree digest（pins の node_modules_tree_sha256） |
| Claude Code | pins の版（現在 2.1.319）を Claude Code 自身の versions directory から、その sha256 で使う |
| 固定の Node | pins の Homebrew Cellar 上の node と libnode を、その sha256 で使う |

導入先は `~/.local/share/kagiroi/claude-sidecar/<id>/`。runtime は Task を実行するたびに、導入済みの
4 file の bytes、node_modules の digest、Node・libnode・Claude Code の sha256 を照合する。

## API キーの扱い

キーが通る場所は次のとおりで、これ以外には渡さない。

| 場所 | 渡るもの |
| --- | --- |
| server の引数、画面の起動コマンド | ファイルの path だけ。server は所有者と mode を見て、中身を読まない |
| Task の依頼ファイル（agent-request.json、mode 0600）と sidecar の引数 | ファイルの path だけ |
| sidecar | Claude Code を起動する直前にファイルを読む。自分の出力からはキーの文字列を取り除く |
| Claude Code | 環境変数 `ANTHROPIC_API_KEY` として受け取る。HOME と設定の directory は毎回新しい空の場所で、終わると消える。そのため、この Mac の claude.ai のログインや Claude Code の設定は見つからない |

Claude が使えるのは6つの Task tool だけで、コマンドを実行できない。そのため、依頼文や読んだ file の内容から
キーのファイルや環境変数を読むことはできない。検証の `cargo test` や Task lane の process にもキーは渡らない。
ただし、キーのファイルは同じ user の process から読める。この Mac で動かす他の program からは守れない。

sidecar は、自分の環境に `ANTHROPIC_API_KEY` などの変数があると起動を拒否する。キーは必ずファイルで渡す。

一次資料（2026-12-25 に確認）:

- Agent SDK の認証と、第三者の製品での決まり: https://code.claude.com/docs/en/agent-sdk/overview
- 認証情報の使い方の決まり: https://code.claude.com/docs/en/legal-and-compliance
- 商用利用規約: https://www.anthropic.com/legal/commercial-terms
- API キーの種類、範囲、期限: https://platform.claude.com/docs/en/manage-claude/api-keys

利用にはこれらの規約が適用される。

## 0. 準備

すべての command は、導入する commit の clean な Kagiroi checkout（以下 checkout）の root で実行する。
checkout ごとに標準入口の broker を install しておく。

```bash
python3 -I -S scripts/kagiroi_broker_install.py
```

Claude Code の会話 session の中から実行すると、broker は環境にある session token 変数を理由に起動を拒否する。
通常の terminal から実行するか、その command だけ当該変数を外す。

この文書の command は次の変数を使う。値は環境に合わせて決め、同じ terminal で設定しておく。

```bash
REPOSITORY=/absolute/path/to/the/clean/repository/that/tasks/change
STATE="$HOME/.local/share/kagiroi/task-state"
LANES="$HOME/GitHub/kagiroi-task-lanes"
SERVER_ROOT="$HOME/.local/share/kagiroi/task-server"
PORT=19351
LOGS=out/review/claude-agent
```

- REPOSITORY: Task が変更する repository。絶対 path、HEAD が clean であること（Task ごとに再確認される）。
- STATE: server の state directory。自分が所有し、group と others が書けないこと。
- LANES: 正規 cycle（`kagiroi_development_cycle`）の Task lane を作る directory。symlink を含まない絶対 path、
  自分が所有し、group と others が書けないこと。
- SERVER_ROOT: server binary の placement を置く場所。build の出力先（`out/cargo`）とは別にする。
- PORT: loopback の port。LOGS: この checkout の中の log 置き場（`out/` は git の追跡外）。

```bash
mkdir -m 0700 -p "$STATE" "$LANES" "$SERVER_ROOT"
mkdir -p "$LOGS"
```

この文書の broker command は、毎回その直前に新しい RUN directory を作り、`--artifact-dir "$RUN"` を付け、log をその中に書く。
broker は、同じ source generation で同じ command（argv と broker の option）が以前に成功していると、
実行せずにその結果を返す。sidecar の導入・照合や server の結果は source の外（導入先、Claude Code、Node、state）
に依存するので、毎回新しい `--artifact-dir` で新しい flight にする。log に report（JSON）や server の起動行
（kagiroi.task.host_server.v1）が無く `evidence=` の行だけなら、以前の flight の結果が返されている。
新しい RUN でやり直す。

前提として、Claude Code（pins の版）が導入済みであること。ログインは要らない。Kagiroi は Claude Code を導入・更新しない。

Claude を使う場合は、API キーのファイルを用意する。使わない場合、この節の残りと手順2は要らない。

1. Claude Console の [API keys](https://platform.claude.com/keys/api-keys) で、この Mac で使う専用のキーを作る。
   範囲は1つの workspace に絞り、期限を付ける。組織全体のキーは workspace を指定する header が別に要るため、ここでは使えない。
2. 料金はそのキーの持ち主に請求される。Console で利用の上限を決めておく。
3. 次の command を自分の terminal で実行し、キーを貼って Enter を押す。入力は画面に出ず、shell の履歴にも残らない。

```bash
CLAUDE_KEY_FILE="$HOME/.config/kagiroi/claude-api-key"
mkdir -p "$HOME/.config/kagiroi"
( umask 077; rm -f "$CLAUDE_KEY_FILE"; IFS= read -rs KEY && printf '%s\n' "$KEY" > "$CLAUDE_KEY_FILE" )
ls -l "$CLAUDE_KEY_FILE"
```

`-rw-------` で、自分が所有する通常の file なら使える。symlink、group や others が読める file、1行でない file は拒否する。
repository の中には置かない。キーを替えるときは同じ command でファイルを作り直す。次の Task から新しいキーになる。
使うのをやめるときは、ファイルを消し、Console でキーを無効にする。

## 1. server を source 固定で build する

```bash
git status --short
git rev-parse HEAD
RUN="$LOGS/$(date +%Y%m%dT%H%M%S)-build"
mkdir "$RUN"
out/broker/bin/kagiroi-broker --scope claude-agent-build --execution-class authority-free-local-diagnostic --timeout-secs 1800 --artifact-dir "$RUN" -- cargo build --locked --package codex_app_server --features host-runtime --bin codex_app_server_host > "$RUN/build.log" 2>&1
```

- `git status --short` が何も出さないこと。未 commit の変更がある checkout の binary には manifest を作れない（手順3）。
- 出力は checkout の `out/cargo/debug/codex_app_server_host`。次の build で上書きされるので、そこから server を起動せず、
  手順3で placement へコピーしたものを起動する。

## 2. sidecar を導入し、照合する

既定の導入は network を使わない（npm の cache から、lock の integrity を検査して `npm ci --offline`）。
同じ id の導入が既にあれば、上書きせずに照合だけを行う。

```bash
RUN="$LOGS/$(date +%Y%m%dT%H%M%S)-sidecar-install"
mkdir "$RUN"
out/broker/bin/kagiroi-broker --scope claude-sidecar-install --execution-class authority-free-local-diagnostic --timeout-secs 900 --artifact-dir "$RUN" -- python3 -I -S crates/kagiroi_task_runtime/claude_sidecar/install.py > "$RUN/sidecar-install.log" 2>&1
RUN="$LOGS/$(date +%Y%m%dT%H%M%S)-sidecar-check"
mkdir "$RUN"
out/broker/bin/kagiroi-broker --scope claude-sidecar-check --execution-class authority-free-local-diagnostic --timeout-secs 300 --artifact-dir "$RUN" -- python3 -I -S crates/kagiroi_task_runtime/claude_sidecar/install.py --check > "$RUN/sidecar-check.log" 2>&1
```

`--check` は何も変更しない。合格は exit 0、report の `"outcome": "verified"` と `"problems": []`。
導入側の outcome は `installed`、照合だけの場合は `verified`。

npm の cache に pinned の2 package が無い場合、導入は `"outcome": "dependencies_unavailable"` で止まる。
そのときだけ、network を使う別操作として `--fetch` を付けて導入する（npm registry から pinned の版を取得し、
lock の integrity で検査する）。network を使うかは operator が決める。その後に `--check` を行う。

```bash
RUN="$LOGS/$(date +%Y%m%dT%H%M%S)-sidecar-fetch"
mkdir "$RUN"
out/broker/bin/kagiroi-broker --scope claude-sidecar-fetch --execution-class authority-free-local-diagnostic --timeout-secs 900 --artifact-dir "$RUN" -- python3 -I -S crates/kagiroi_task_runtime/claude_sidecar/install.py --fetch > "$RUN/sidecar-fetch.log" 2>&1
```

report の problems の意味:

| problem | 意味 |
| --- | --- |
| source_missing:（file 名） | この id の導入が無い（未導入、移動、別 commit 用の id） |
| source_differs:（file 名） | 導入済みの file が書き換えられている |
| dependency_tree_missing / dependency_tree_differs | node_modules が無い / pinned の digest と違う |
| host_node_（outcome）、host_node_library_（outcome） | pinned の Node / libnode が missing、sha256_mismatch、identity_invalid（所有者・書込み権限） |
| host_claude_code_（outcome） | pinned 版の Claude Code が同じく missing、sha256_mismatch、identity_invalid |

## 3. placement と deployment manifest

placement は1 commit の server binary と manifest を置く directory で、作った後は中身を置き換えない。
既にある placement の path を再利用しない（`mkdir` が失敗したら、その commit は配置済み）。

```bash
COMMIT=$(git rev-parse HEAD)
PLACEMENT="$SERVER_ROOT/$COMMIT"
mkdir -m 0755 "$PLACEMENT"
cp out/cargo/debug/codex_app_server_host "$PLACEMENT/codex_app_server_host"
chmod 0555 "$PLACEMENT/codex_app_server_host"
RUN="$LOGS/$(date +%Y%m%dT%H%M%S)-manifest"
mkdir "$RUN"
out/broker/bin/kagiroi-broker --scope claude-agent-manifest --execution-class authority-free-local-diagnostic --timeout-secs 300 --artifact-dir "$RUN" -- python3 -I -S crates/kagiroi_task_runtime/claude_sidecar/install.py --manifest-out "$PLACEMENT/manifest.json" --server-binary "$PLACEMENT/codex_app_server_host" > "$RUN/manifest.log" 2>&1
```

manifest は `--check` と同じ照合に加えて次を照合し、全部合格したときだけ新しい file として書かれる
（既存の file は置き換えない）。合格は report の `"outcome": "manifest_written"`。

| manifest の field | 内容 |
| --- | --- |
| schema | kagiroi.claude_agent.deployment_manifest.v1 |
| source（commit、tree_clean） | checkout の commit と、tree が commit そのものか |
| server | placement の binary の path、sha256、bytes |
| web_assets | web_assets.rs が include_str! で取り込み、host.rs が配信する画面資産ごとの path と sha256。各 file が binary の中に byte 単位で含まれること |
| sidecar | id、導入 path、4 file の sha256（binary の中に含まれること）、node_modules の tree digest と file 数、SDK と zod の版と integrity |
| host_programs | Node、libnode、Claude Code の版、path、pinned sha256、照合結果 |

binary と source の結び付きは、上の file が binary に含まれることと、手順1の build 手順による。
それ以外の source を binary から逆に照合するものではない。

manifest だけの problems:

| problem | 意味と対処 |
| --- | --- |
| source_tree_dirty / source_commit_unknown / source_checkout_unknown | checkout が commit そのものではない。commit するか退避し、手順1から |
| web_asset_not_embedded:（path）/ sidecar_source_not_embedded:（file 名） | binary がこの checkout から build されていない。手順1から |
| server_binary_missing / _not_regular / _not_executable / _identity_invalid | placement の binary が無い、symlink、実行権限が無い、他者が書ける |
| manifest_exists | その placement には manifest がある。新しい placement を作る |

同じ `source.commit` と `server.sha256` の placement が既に照合済みなら、それは同じ配置であり、
理由なく受入を繰り返さない。

## 4. server を起動する

server は placement の binary を broker で起動する。terminal を1つ占有するので、専用の terminal で実行する。
PLACEMENT は手順3で作った directory（`$SERVER_ROOT/<commit>`）を設定しておく。

外部AIの入口を使うときと、はじめてパスキーを登録するときは、checkout の root で次の一行を打つ（手順書の検査の都合で
`text` のブロックに書く）。この一行が、下の起動コマンドに外部AIの入口（`--resident-listen`）を付けたものを、この terminal で動かす。

```text
/usr/bin/python3 -I -S scripts/kagiroi_workbench.py --repository <REPOSITORY>
```

- terminal には、作業画面の住所、外部AIの入口、残り時間と、パスキーが未登録なら登録コードだけが出る。server の記録（JSON）は
  `out/review/claude-agent/<日時>-workbench/server.jsonl`（mode 0600）に入る。登録コードはこの terminal にだけ出る。
  出力をファイルへ向けて起動すると、登録コードは出ない。
- 作業画面は、表示された `http://localhost:<port>/#/ai` で開く。`127.0.0.1` のページではパスキーを使えない。
- 既定は作業画面が 12081 番、入口が 12082 番、60分、STATE と LANES は手順0の場所（LANES は directory があるときだけ）。
  placement は `--placement` で指定したもの、無ければこの checkout の commit のもの、それも無ければいちばん新しいもの。
  `--port`・`--resident-port`・`--minutes`・`--max-parallel-runs`・`--state-dir`・`--task-lanes-root` で変えられる。何も build せず、導入せず、
  終わった後に何も動かさない。
- 終えるときは Ctrl+C を1回押す。server に終了を頼み、新しい受付を止め、実行中の処理の停止を待ってから終わる
  （手順6の計画した停止と同じ順序で、broker の flight は exit 0）。待ちきれないときだけもう一度押す（broker ごと止める。
  手順6の broker への停止と同じ）。
- Claude を使うときだけ `--claude-api-key-file "$CLAUDE_KEY_FILE"` を足す（絶対 path）。付けなければ Claude は使えず、
  外部の住人からの Claude への相談も断る。ファイルが条件に合わないと、server は `claude_api_key_file_invalid` で起動しない。
- `--public-url` と `--relay-secret-file` は、承認ずみの公開の入口を使うときだけ付ける。server へそのまま渡すだけで、
  公開の入口も秘密も作らない。

同じことを手で行う起動コマンド（外部AIの入口なし）は次のとおり。Claude を使わないときは
`--claude-api-key-file` とその値を除く。どちらで起動しても、承認には所有者のパスキーが要る。まだ登録していなければ、
先に上の一行で起動して登録する。

```bash
RUN="$LOGS/$(date +%Y%m%dT%H%M%S)-server"
mkdir "$RUN"
out/broker/bin/kagiroi-broker --scope claude-agent-server --execution-class authority-free-local-diagnostic --timeout-secs 3700 --artifact-dir "$RUN" -- "$PLACEMENT/codex_app_server_host" --repository "$REPOSITORY" --state-dir "$STATE" --task-lanes-root "$LANES" --listen "127.0.0.1:$PORT" --max-requests 100000 --max-wall-time-ms 3600000 --claude-api-key-file "$CLAUDE_KEY_FILE" > "$RUN/server.log" 2>&1
```

- server の寿命は `--max-wall-time-ms`（上限 3600000）と `--max-requests`（上限 100000）で決まる。
  上限を超える値は `server_budget_invalid` で起動しない。broker の `--timeout-secs` は寿命より長くする。
- 1つの checkout では broker の flight は同時に1つだけ。server を動かしている間にこの checkout で
  別の broker command（install や `--check` を含む）を実行すると、server の flight が終わるまで待たされ、
  待ち時間（既定 900 秒）を過ぎると `broker_queue_timeout`（exit 75）で終わり、実行されない。server を止めてから行う。
- Claude adapter の状態は起動時に1回読まれる。sidecar・Node・Claude Code を直したら server を起動し直す。
- server を動かしている間は、この checkout の file を編集しない。source generation が変わると、server の終了時に
  broker の flight が `source_generation_changed_before_publish`（exit 78）で終わる（server 自体の動作は変わらない）。

別の terminal で確認する（変数は同じ値を設定する）。

```bash
curl -s "http://127.0.0.1:$PORT/health"
curl -s "http://127.0.0.1:$PORT/context"
```

起動の合格条件:

- health の応答が `"ok": true` で、`unverifiable_records` が 0。
- Claude を使わない起動では、`capabilities.agent_adapters` のうち adapter が claude_agent_sdk の要素の
  `status.available` が false、`status.reason` が `task_rejected: claude_agent_not_enabled`。次の2項目は使う起動の条件。
- context の応答の `capabilities.agent_adapters` のうち adapter が claude_agent_sdk の要素で、
  `status.available` が true、`status.sidecar_id` が manifest の `sidecar.id` と同じ、
  `status.auth_method_required` が api_key、`status.provider_fallback` が none。
- 同じ要素の `models.available` が true で、`models.initial_choice` に model id と effort がある。
  model 一覧は sidecar 経由で Claude Code に問い合わせる（最大 20 秒）。直後に読むと
  `agent_models_refreshing` が返ることがあるので、数秒おいて読み直す。
- `capabilities.verification_profiles` の kagiroi_development_cycle が available。

## 5. Task を実行し、停止する

画面からは `http://localhost:$PORT/` を開き、agent に Claude Code を選び、変更範囲と依頼文を入れて送る。
送る時点の model と effort が依頼に固定される。実行中の Task は Task 画面の「停止」で止める。

API から行う場合は、まず原本の HEAD が clean であることと、model の初期値を確認する。

```bash
curl -s "http://127.0.0.1:$PORT/source"
curl -s "http://127.0.0.1:$PORT/context"
```

次の内容を `$LOGS/request.json` として保存し、`<...>` を埋める。checkout の直下（作業 tree）には置かない。
REPOSITORY がこの checkout と同じ場合、作業 tree の untracked file は Task の source を dirty にし
（`source_working_tree_dirty`）、server を包む broker flight の source generation も変える。`$LOGS`（`out/` 配下）は
git の ignore 対象なので、どちらも変えない。repository は context の応答の `repository`、
commit は source の応答の `head.commit`、model は claude_agent_sdk の `models.initial_choice` の `id` と `reasoning_effort`。
request_id は依頼ごとに新しい値にする（同じ request_id の再送は同じ Task を返し、内容が違えば拒否される）。

```json
{
  "schema": "kagiroi.task.create.v2",
  "request_id": "<new unique id>",
  "intent": "<request text>",
  "service": "<repository directory name>",
  "source": {"repository": "<repository>", "commit": "<head commit>"},
  "work": {
    "kind": "agent",
    "adapter": "claude_agent_sdk",
    "profile": "kagiroi_development_cycle",
    "path_scope": ["<path the agent may change>"],
    "model": {"id": "<model id>", "reasoning_effort": "<effort>", "origin": "picked"}
  },
  "budget": {"max_wall_time_ms": 3600000, "max_output_bytes": 8388608, "max_steps": 64, "max_attempts": 1}
}
```

```bash
curl -s -X POST -H 'Content-Type: application/json' --data-binary "@$LOGS/request.json" "http://127.0.0.1:$PORT/tasks"
```

返った `task.task_id` を TASK に設定して状態を読む。`active_step` が agent の間、/live には sidecar の frame
（表示用で、証跡ではない）が出る。

```bash
TASK=PASTE_THE_TASK_ID
curl -s "http://127.0.0.1:$PORT/tasks/$TASK"
curl -s "http://127.0.0.1:$PORT/live/$TASK"
```

停止:

```bash
curl -s -X POST -H 'Content-Type: application/json' -d '{}' "http://127.0.0.1:$PORT/tasks/$TASK/cancel"
curl -s "http://127.0.0.1:$PORT/tasks/$TASK"
ps -axo pid,command | grep '[s]idecar.mjs run'
```

停止を要求した直後の応答は `cancel_requested` が true で、まだ実行中の状態を返す。Task を読み直し、
`state` が cancelled、`terminal_reason` が cancel_requested になり、sidecar の process が残っていないこと
（最後の command が何も出さない）を確認する。停止は原本に何も反映しない（source の応答の `head` が変わらない）。

### 承認の本人確認（パスキー）

承認は Task 画面の「承認」から行う。server は記録番号・review.diff・基点 commit・branch 名の4項目を照合する。
承認には所有者本人の確認（WebAuthn のパスキー、利用者確認必須）を付けられる。

- 画面を `http://localhost:$PORT/` で開く。WebAuthn は IP アドレスを RP ID にできないため、
  `http://127.0.0.1:$PORT/` のページではパスキーを使えない（画面は localhost の同じページへのリンクを示す）。
  server は両方の名前を受け付ける。ブラウザは `localhost` を `::1` から試すため、server は `127.0.0.1:$PORT` と
  `[::1]:$PORT` の両方で受ける。`[::1]:$PORT` を別のプロセスが使っていると、パスキーを使う構成（登録済み、
  または承認に確認を必須にした既定の起動）では `loopback_ipv6_port_held_by_another_process` で起動しない。
  それ以外では起動するが、パスキーの登録を止める。その port を使うプロセスを止めるか、別の port で起動する。
- server は起動時に `localhost` をシステムのリゾルバで引く。待ち受けていないアドレス（127.0.0.1 以外の 127/8、
  古い hosts の `fe80::1%lo0 localhost` の行、loopback 以外）が含まれると、パスキーを使う構成では
  `localhost_resolves_to_an_address_this_server_does_not_hold`（引けなければ `localhost_unresolved`）で起動しない。
  それ以外では起動するが、パスキーの登録を止める。起動記録の `localhost.not_held` に出たアドレスの行を
  `/etc/hosts` から消してから起動し直す。
- 最初のパスキーの登録には、server が起動時に表示する一回限りの登録コード（8文字）が要る。server は標準エラーが
  端末のときだけ、その端末に `登録コード    XXXX-XXXX（はじめてのパスキー用。この端末にだけ出ます）` の1行を出す
  （このとき JSON の記録は標準出力へ出し、端末には文だけを出す）。log・記録・HTTP の応答には出さない。
  手順4のはじめの一行を使えば、その端末に出る。手で打つ起動コマンドのように標準エラーを
  `server.log` へ送る起動では表示せず、その起動では登録できない（起動記録の `first_passkey_code` が
  `not_shown_standard_error_is_not_a_terminal`）。手で起動するなら、最初の登録をするときだけ末尾の `2>&1` を除く。
- 設定 → 本人確認 → 登録コードを入れて「このMacのパスキーを登録」。Touch ID か macOS のパスワード、または
  iPhone などの別端末で作る。コードで登録できるのは1件だけ。まちがえた入力は1秒に1回・1時間に600回までに
  制限する（締め出しはしない）。応答や状態はコードが発行されているかを示さない。
  2件目以降は登録済みのパスキーでの確認が必要で、その確認は追加するパスキーの ID と公開鍵の両方に結び付く。
- 承認でパスキーを求めるかは server の起動オプションで決まり、設定 → 本人確認 の「承認での確認」に表示される。
  - 「すべての承認で必須」（既定）: 確認のない承認は 409 `presence_required` で、何も変えない。curl からの承認も
    受け付けない。`--require-presence-for-all-approvals` は同じ意味で、付けても付けなくてもよい。
  - 「必須にしていない（起動オプションで外している）」（`--allow-approvals-without-presence` を付けて起動）: 画面は
    パスキーが登録されていれば承認に確認を付けるが、server は確認のない承認も受け付ける。同じ Mac の他のプロセス
    （curl など）は、確認なしで承認できる。住人の入口（`--resident-listen`）とは一緒に使えない（SPEC-EXTERNAL-RESIDENT-V1 §8）。
  確認は承認する4項目と Task に結び付いた一回限りのもので、承認の記録に `owner_presence`
  （`kagiroi.owner_presence.v1`）として残る。秘密や生の assertion は保存しない。
- 必須にしていない間に確認なしで承認し、まだ反映していない Task は、必須にして起動すると反映を保留する
  （Task の `reflection_hold.reason` が `approval_without_owner_presence`）。Task 画面で停止するか、
  「パスキーで承認し直す」で記録済みの同じ4項目をパスキーで確かめる。画面は確かめる前に記録された承認の内容
  （Task・記録番号・review.diff・基点 commit・作成する branch）を示す。確かめると反映が進み、反映の記録に
  `owner_presence_confirmation` が残る（承認の記録そのものは変えない）。
- 保留は必須にしている間だけ続く。必須で起動した server は保留した承認に印（Task 記録の横の
  `owner-presence-hold.json`）を残す。必須なしで起動し直すと保留は続かず、確認なしで反映する。そのとき Task 画面に
  「パスキーの確認なしで反映します／反映しました」（`presence_warning`）を示し、起動記録の
  `presence_holds.reflected_without_confirmation` にも Task を出す。保留を続けるには必須で起動する。
- 登録済みの公開鍵は状態ディレクトリの `owner-presence/credentials.json`（mode 0600）にある。
  `curl -s "http://127.0.0.1:$PORT/owner/presence"` で、ID の sha256・名前・署名回数だけを読める。
- 限界: 同じ利用者として動くプロセスは状態ディレクトリ（登録済みの公開鍵を含む）を書き換えられる。
  Kagiroi を経由しない操作（直接の `git` など）はこの確認の外にある。

### 外部住人の入口

外部の AI（住人）が、所有者の許可した外部住人 Task（v4）に参加して型付きの操作を送るための入口。既定では開かない。
手順4の起動コマンドに `--resident-listen "127.0.0.1:$RESIDENT_PORT"` を足したときだけ、server はその port でも受ける。

- `RESIDENT_PORT` は `--listen` と別の port にする。loopback の IPv4 以外か同じ port は `resident_listen_invalid` で起動しない。
- `--resident-listen` は `--allow-approvals-without-presence` と一緒には使えない。付けると `resident_listen_requires_presence_for_all_approvals` で起動しない（外部 AI がこの Mac で処理を起こせる入口を開く間は、v2 を含むすべての承認に本人確認を求める）。
- 住人用の port は住人の入口（`GET /.well-known/kagiroi-resident` と `/resident/v1/...`）にだけ答え、作業画面・所有者の入口・
  `/tasks` には答えない。認証は `Authorization: Bearer` のトークンだけで、Origin や cookie は使わない。
  入口の一覧と上限は `curl -s "http://127.0.0.1:$RESIDENT_PORT/.well-known/kagiroi-resident"` で読める。
- 住人用の port は server の寿命（`--max-wall-time-ms`）を共有するが、要求数は別に数える。住人の要求は所有者の `--max-requests`
  を使わず、住人用の予算（同じ数）を使う。数えるのは認証と毎分の上限（接続ごと・申請ごと・招待ごと）を通った要求だけで、
  住人の予算が尽きると住人用の port だけが 503 `generation_lifetime_insufficient` を返す（server は止まらない）。
  記録する操作は、残り時間が操作の予算と60秒の和以上、住人の残り要求数が16以上のときだけ受け付ける。足りなければ何も記録しない
  （SPEC-EXTERNAL-RESIDENT-V1 §10）。同じ要求は次の起動で送り直す。
- 参加: 所有者が `POST /owner/invitations`（`task_id`・`role`・`operations`、`flow` は既定の `direct`。OAuth の認可の画面に打つコードは `oauth`）で招待 ID と8文字のコードを得る（有効5分、1回、誤り5回まで。OAuth の認可の画面での誤りは招待ではなく client に数え、5回でその client が5分待つ）。
  住人が申請すると `GET /owner/admissions` に並び、その `owner_presence_request` で challenge を求めて、パスキー付きで
  `POST /owner/admissions/{admission_id}/approve`（`display_name`・`provider`・`owner_presence`。OAuth の申請では、待ちの画面の
  6文字を `oauth_confirmation` に入れる）を送る。本人確認のない許可は 409 `presence_required`、6文字がないか違えば 409
  `oauth_confirmation_required`・`oauth_confirmation_mismatch` で、何も許可せず、パスキーの確認も使わない。
  direct の申請には `local_test` か `other` を選べる。OAuth の戻り先がこのMacなら、さらに
  `mac_muse`、`mac_claude_code`、`mac_codex` を選べる。これらは所有者が選んだ未確認の種類である。
  自動更新を求めていない OAuth の申請では、鍵の発行から10分後に再接続が必要になる。
  申請者の名前（`client_name_as_typed`）は確かめていない文字列として示す。
- 招待は `POST /owner/invitations/{invitation_id}/cancel` `{}` で取り消せる（本人確認なし）。いま有効な招待・申請・接続と、
  この起動で入口に届いたことは `GET /owner/roster` で読める（コード・トークン・確認の値を含まない）。
- 許可されると、住人は承認から5分の間、接続のトークンを初めて使うまで、同じ資格情報を何度でも受け取れる。短期のトークンの
  600秒は最初に受け取った時から数える。更新トークンは1回だけ使え、応答を失ったときに限り、直前のものを30秒以内に一度だけ使い直せる。
  それ以外の再使用は接続全体を取り消す。
- 同じ Kagiroi と話しているかは、所有者側の `/context` の `resident_entrance.target_nonce` と、住人側の description の
  `target_nonce` が同じであることで確かめる（起動ごとに変わる）。
- 接続の一覧は `curl -s "http://127.0.0.1:$PORT/owner/connections"` で読める（トークンもそのダイジェストも含まない）。
  取消は本人確認なしでできる。`POST /owner/tasks/{task_id}/residents/{subject_id}/revoke` はその Task の参加を、
  `POST /owner/connections/{connection_id}/revoke` はその接続のトークン全部と全 Task の参加を、ただちに取り消す。
  Task ごとの結果（`revoked`・`not_active`・失敗の理由）を必ず見る。
- まとめて止めるときは、`POST /owner/entrance/close` `{}`（この起動の間、住人の側から何も受け付けない。許可は残り、次の起動で
  開く）か、`POST /owner/entrance/revoke-all` `{}`（招待・申請・接続をすべて終わらせる）。どちらも本人確認なしでできる。
  後者は1件ごとの結果を返し、`complete` が false なら終わっていないものがある。もう一度送ると残りを取り消す。
- 許可した接続を別の Task にも参加させるには `POST /owner/connections/{connection_id}/attach`（`task_id`・`role`・`operations`）
  で申請を作り、ほかの申請と同じようにパスキーで許可する。相手の側で登録し直す必要はない。
- 状態ディレクトリの `resident/installation.json` は installation_id（初回起動で作り、作り直さない）、
  `resident/credentials.json`（mode 0600）は発行したトークンの sha256 だけを持つ。招待と申請は起動中のメモリだけに置く。
- 同じ port で OAuth と MCP（`/mcp`）も答える。中継やトンネルの後ろで使うときは `--resident-public-url "https://<公開の名前>"`
  を足す（OAuth の issuer と MCP の URL の基点）。中継を使うときは、中継の秘密のファイル（0600）を `--resident-relay-secret-file` でも渡す
  （中継が名乗る送信元は、Mac 側の中継クライアントの証明があるときだけ送信元ごとの窓に数える）。
  ChatGPT からの接続の手順は [到達確認の手順書](external-ai-reachability-probe.md) の12。
  `resident/oauth_clients.json`（mode 0600）は DCR で登録された公開クライアントを持つ（秘密は含まない）。

動作確認用の試験クライアント（開発用で、製品の入口ではない）は Python の標準ライブラリだけで動く。
手順書の検査（`--check-instructions`）は Python の起動行と build の起動行を区別できないため、起動行は `text` のブロックに書く。
`--dir` には自分だけが読めるディレクトリを指定する（無ければ 0700 で作り、資格情報を mode 0600 の file に置く。同じディレクトリの
コマンドは1つずつ動き、2つ目はロックで待つ）。入口は `http://127.0.0.1:<port>` で指定する（`localhost` は `::1` を先に試すため受け付けない）。
`apply` は招待 ID とコードを端末で尋ねる（コードは表示しない）。端末でなければ標準入力の2行から読む。

```text
/usr/bin/python3 -I -S tools/kagiroi_resident_client/resident_client.py --dir <ディレクトリ> --url http://127.0.0.1:<RESIDENT_PORT> describe
/usr/bin/python3 -I -S tools/kagiroi_resident_client/resident_client.py --dir <ディレクトリ> apply
/usr/bin/python3 -I -S tools/kagiroi_resident_client/resident_client.py --dir <ディレクトリ> poll
/usr/bin/python3 -I -S tools/kagiroi_resident_client/resident_client.py --dir <ディレクトリ> op observe --input '{"view": "task"}'
```

### 1件の依頼をこのMacの2人に任せる

このMacの作業サーバーと常駐クライアントで、Muse が書き、Qwen が同じ候補を確認する。
推論は Mac 側で行う。クラウド接続、Hermes、API キーは使わない。

1. このMacで自分が管理する `~/Models/Muse-Glimmer-1.5-30B/serve.sh` と `~/Models/Qwen4-35B-A3B/serve.sh` を用意する。
   常駐クライアントが一度に片方だけを起動し、応答ごとに終了する。使用中のモデルを引き継いだり、止めたりしない。
2. 外部AIの依頼で、読み取りと書き込みの範囲を同じ既存の UTF-8 ファイル1つに絞る（32 KiB まで）。
   検査には Kagiroi の開発サイクルを選ぶ。参加前の版0で、詳細の「外部AI」から「このMacで2人に頼む」を開く。
3. 表示された起動コマンドをターミナルで実行する。`tools/kagiroi_resident_client/team.py` に渡すのはこのMacの入口と照合用の値だけ。
   「2人を招待する」で発行した招待をコピーして、入力待ちのクライアントにだけ貼り付ける。5分間有効で、他人に渡さない。
4. 2人の申請と権限を照合して、それぞれパスキーで許可する。Muse だけに書き込みを任せる。
   受付は10分まで。2人の接続と鍵は別々で、鍵はクライアントのメモリにだけ置く。モデルには渡さない。
5. 「AIの共同作業」で経過を見る。2人に渡るのは依頼、対象の内容、修正に必要な査読コメント。
   手直しを含めて最大3版。読み手が検査を勧めた版だけを照合して隔離検査に出す。
   検査できる候補を2件以上にしてあれば、隔離検査で不合格のテスト名を特定できた場合に限り、
   その版の公開用の診断記録を照合し、残りの版の範囲で1回だけ修正と再検査を行う。最初の不合格は残る。
   結果不明、残り時間の不足、途中の権限変更では進まない。起動検査が残れば所有者が判断する。

常駐クライアントの対象は1件。開始から55分を処理期限とし、途中で止めるにはターミナルで Ctrl-C を使う。
終了時に参加した本人の権限を順番に手放す。実行中や結果不明の操作が残るとき、通信が切れたときは
作業画面で許可と操作の状態を確認し、不要な許可を取り消す。変更の承認、統合、OS への反映は行わない。

### 2つの言語モデルを Kagiroi に常駐させる

オフラインの試験用デスクトップで、依頼の受付から修正、検査、保存までを動かす。
SmolLM2 が初稿を書き、検査に失敗すると Qwen2.5-Coder が前の関数と反例を読んで直す。
別プロセスの検査係が、今の依頼と前に通った依頼の全例を毎回調べる。
同じ2人を起動したまま、次の依頼へ進む。作業サーバーへの接続や自動反映は行わない。

#### 準備と実行

Apple Silicon の独立した検査用コピーで、共有の仮想マシン枠、broker、ARM64 の起動環境、
Python 3.11 以上、Homebrew の LLVM と lld を使う。先に開発 CLI の `doctor` を確認する。
元のモデルは手元にある SmolLM2-135M-Instruct と Qwen2.5-Coder-0.5B-Instruct を使う。
`lab_pack.py` の `MODELS` に版と4ファイルのハッシュがある。重みをダウンロードする処理はない。
準備時だけ NumPy が要る。照合時も同じコンパイラとソースが必要になる。
試験用 CLI は `tools/kagiroi_resident_client/guest_lab.py`。各操作の引数は CLI のヘルプで確認する。
作業場所の直下で Python の隔離モードとバイトコードを書かない設定を使い、準備以外では site も読み込まない。

| 操作 | 引数と入力 |
| --- | --- |
| `prepare` | `--smol` と `--qwen` に元データの各ディレクトリ、`--models` に新しい保存先を指定する。 |
| `run` | `--models` に準備済みの保存先、`--plan` に同じツールの `lab_example.json` か自分の依頼、`--out` に `out/review` 配下の新しい場所を指定する。 |
| `verify` | `--out` に同じ実行記録の場所を指定する。 |

試験機のビルドと起動は既存の画面記録ツールとこの checkout の broker が行う。
broker が未導入の場合や、共有の仮想マシン枠が使えない場合は先に環境を整える。

`run` は新しい専用ディスクと、ネットワークカードを持たない試験機1台を使う。
Mac が入力するのは起動コマンドだけ。その後は終了の記録を待ち、試験機を止めて検算する。
`record/video.mp4` は画面、`session.json` は各版の結果と協働の内訳、
`events.json` は推論と検査の記録、`changes.diff` は合格した分の差分。
ソースと回答を含むため手元で保管する。ゲスト内の記録とディスクの入力が一致することを
`verify` で再検査できる。これは実験記録で、配布、正式な live 合格、本人の承認には使えない。
記録を取り直すときは新しいディレクトリを使う。

#### 依頼と検査の範囲

`lab_example.json` を参考に、`files` にファイル名とソース、`queue` に最大8件の依頼を置く。
各依頼には固有の `id`、書き換える関数を指定した `edits`、固定した `cases` が必要。
説明は短い英語を推奨する。各関数に1例以上を用意し、境界や複数ファイルをつなぐ例も入れる。
同梱例の最後の依頼では、中央値と失敗数を別ファイルで直し、2つを組み合わせた出力も調べる。
1件に最大4関数、全体で最大8ファイル、各8 KiB、合計64例。署名は1行に収める。
入力と出力の合計が1回1,024トークンを超えると止まる。

検査係は Python の構文木から純粋な計算だけを解釈する。四則演算、文字列、リスト、
条件分岐、有界の反復、同じ依頼の別ファイルからの関数呼び出しなどが対象。
生成物を Python のプログラムとして起動せず、外部ファイルや外部モジュールにはアクセスさせない。
結果の上限は1例2,048バイト。初稿を含め、生成は関数ごとに最大4回。
複数関数の依頼で全体が通らないときは、同じ依頼で得た各版の関数を組み合わせ、最大12通りを追加で調べる。
同じ検査すべてに合格した組だけを保存する。通らなければ直前の合格分を保って停止する。
初めから通る依頼では推論を省く。初稿で通ると修正役は呼ばれない。
`collaboration` の `repaired` は初稿が検査に落ち、別のモデルの修正で同じ検査に通った場合だけ真になる。

#### 端末で次の依頼を渡す

記録用の原本は保存し、同じ試験用パッケージを載せた別のオフライン試験機の端末で
`run python3.11 -I -S -B -u /opt/kagiroi/pkg/trial/guest.py serve` を実行する。
`ask 質問` で両者に尋ね、`run` で同梱した依頼を実行する。
追加したい依頼1件の JSON をゲスト内の `/home/.kagiroi/guest-lab/names.json` に置くと
`next names` で前の合格分を引き継ぐ。`show labels.py` で現在の関数を表示できる。
1セッション最大8回まで処理を受け付け、`quit` で3つの子プロセスを回収する。
対話中も検査例は累積する。デスクトップ起動時の自動開始や再起動後の自動再開は行わない。

### Kagiroi 内で2人が例から条件を学ぶ

Mac の作業画面で「このMacで2人に頼む」を開き「Kagiroi内で学習」を選ぶ。
このモードでは、試験用の ARM64 ゲスト1台で Nagi と Sora が別々のプロセスとして動く。
Mac で行うのは依頼と権限の管理、ゲストの起動と記録、提案の照合、隔離検査。
ゲストにネットワークカードを付けず、招待や鍵を渡さない。外部モデルも使わない。

対象は、読み書きとも同じ Rust ファイル1件、32 KiB 以下、Kagiroi の開発サイクルで検査できるもの。
検査できる候補数を2以上にする。依頼には関数名、入力例、期待する件数を書く。
今扱えるのは、2つの u64 の引数を受け取り、定数配列を `into_iter().map(...)` で返す公開関数。
ファイルの末尾には既存の `tests` モジュールが必要になる。

1. 作業サーバーとは別に、同じ版の検査用コピーを用意する。共有の仮想マシン枠、broker、
   ARM64 の起動環境と Python 3.11 以上を使う。検査用コピーで開発 CLI の `doctor` を確認する。
2. 検査用コピーの `out/review/examples.json` に例を書く。各組は第2引数と期待する件数を表す。
   第1引数は 0。件数は 0 か配列の全長で、2〜8例に両方を含め、切り替わる箇所は隣り合う値を入れる。
   たとえば更新の記録先なら、次のように書く。

   ```json
   {"function":"places","argument":"part","examples":[[0,10],[1,10],[2,0],[3,0],[18446744073709551615,0]]}
   ```

3. 検査用コピーの直下で画面に示されたコマンドを実行し、起動した端末だけに招待を貼り付ける。
   2人の参加申請と権限を確認し、Sora を書き込み担当にする。
4. Nagi は例から決定木を学習し、境界を含むテストを作る。Sora が版1にテストだけを追加する。
   新しいテストだけが隔離検査で落ちた場合、検査番号・版・失敗の記録を照合して同じ2人に結果を返す。
   Sora は全例に合う比較式を探す。Nagi が決定木との一致を照合し、テストを保った版2を再検査する。
   例にない範囲で意図した仕様を満たすか、比較に使う定数が適切かは、所有者が差分で確かめる。

ゲストの常駐期間は1件の依頼が終わるまで。結果不明や別の失敗では修正を進めない。
ゲスト終了時に専用ディスクを読み戻す。`out/review` の実行先には原本、候補、試験ディスク、
画面録画が残るので非公開で扱う。検査の合否は作業画面の各版で確認する。
この実行にはレビュー依頼、承認、統合、稼働中の OS への反映を含めない。

### このMacで動くAIを、何人か同時に迎える

Muse（Hermes で動かす）、Claude Code、Codex など、このMacで動くAIは、住人用の port だけでつながる。公開の名前、トンネル、中継は要らない。
要るのは、相手がクラウドで動くときだけである。作業画面の「外部AI」に、相手ごとの手順が実際のURLつきで出る。

- `--resident-public-url`（`scripts/kagiroi_workbench.py` では `--public-url`）を付けた起動は、公開の名前だけを名乗る。
  このMacのAIをつなぐときは、付けずに起動する。
- このMacのAIの提供元は、どれも `other` と記録する（SPEC-EXTERNAL-RESIDENT-V1 §8）。名前は所有者が決めたもので、Kagiroi は本物の Muse かを確かめない。
- Kagiroi が見えて止められるのは、この入口を通る操作だけである。このMacで動くAIは、自分の道具でほかのファイルにも触れる。
  `local_ai_setup.py` は、作った Hermes のプロファイルの端末の道具を、この入口だけに設定する（`hermes -p <プロファイル> tools list` で確かめる）。
  Claude Code と Codex では、それぞれの許可の設定で絞る。

手順は、AIの人数だけ繰り返す。

1. AIごとに Task を1つ作る。1つの Task に書き込めるのは、同時に1人だけである。ほかの人の Task には、読む役で参加させられる。
   別々の Task の実行と検証は、受け付けた順に、このMacのメモリに応じた上限まで並んで走る（64 GiB で合計4つ、うち
   `cargo test` や execute は2つまで。SPEC-EXTERNAL-RESIDENT-V1 §7.4）。減らすときは `scripts/kagiroi_workbench.py` に `--max-parallel-runs 1` のように付ける。
2. `path_scope`（変えてよい場所）を、Task の間で重ならないように分ける。重なっていても server は断らない。
   作る画面が、まだ終わっていない Task と重なる場所をその場で示すので、確かめてから用意する。`read_scope` は重なってよい。
3. 相手をつなぐ。1人に1つの接続を使い、鍵を分け合わない。同じ更新の鍵を2つのプログラムが使うと、接続全体が取り消される。
   同じ種類のAIを2人迎えるときは、Hermes のプロファイル、Claude Code のフォルダ、Codex のサーバー名を分ける（画面は `-2` を付けた行を出す）。
4. 招待コードを1人に1つ作る。ブラウザの許可の画面にコードを入れ、出た6文字を作業画面に打って、パスキーで許可する。
   2人分を並べると取り違えるので、1人が終わってから次に進む。登録と申請には毎分の上限がある。
5. 書くことも頼むなら、参加のあとに書き込み担当を任せる。

Muse をつなぐ行（`--apply` を付けるまで、内容を表示するだけで何も変えない）:

```text
/usr/bin/python3 -I -S tools/kagiroi_resident_client/local_ai_setup.py hermes --url http://127.0.0.1:<RESIDENT_PORT>/mcp --profile kagiroi-muse --profile kagiroi-muse-2
/usr/bin/python3 -I -S tools/kagiroi_resident_client/local_ai_setup.py hermes --url http://127.0.0.1:<RESIDENT_PORT>/mcp --profile kagiroi-muse --profile kagiroi-muse-2 --apply
hermes -p kagiroi-muse mcp login kagiroi
```

この道具は、`kagiroi-` で始まる自分が作ったプロファイルだけを作り、変える。普段のプロファイルからは、モデルの名前と場所だけを読む
（`--model` と `--model-url` で渡せば、それも読まない）。モデルもこのMacの中のものだけを受け付ける。
プロファイルを作るとき、Hermes は自分の標準の plugin をそろえるために通信することがある。
Hermes は、自分で入れた plugin の道具を自動で有効にする。この道具は一覧を読み、入口のほかに有効なものを無効にして、
もう一度確かめる。残っていれば、ログインに進まずに止まる。

Muse を動かすモデルの server は、次の2つを満たすように起動する。

- 一度に読める長さを 64,000 トークン以上にする（llama.cpp なら `--ctx-size 65536`）。足りないと、Hermes は最初の一言から
  「会話が長すぎる」と答えて止まる。長さを変えて起動し直したあとも、Hermes は前の長さを5分ほど覚えている。
- 同時に迎える人数だけ枠を作る（llama.cpp なら、2人で `-np 2 --ctx-size 131072`）。枠が1つだと、交代のたびに会話を最初から読み直す。

所有者がすること:

| すること | パスキー |
| --- | --- |
| 参加を許可する（AIごとに1回） | 要る |
| 書き込み担当を任せる、許可を増やす | 要る |
| できた変更を承認する（Task ごと。新しいブランチができるだけで、合わせるのは所有者） | 要る |
| 止める、取り消す、入口を閉じる | 要らない |

承認した変更どうしが合うかは、作業画面の「Task」の上に出る「変更どうしは合うか」で見る。待っている変更も重なりもなければ出ない。
手元でまとめる行も出るが、画面と server は実行しない。「ぶつからない」は文章として合わせられることだけを示すので、まとめた先で検証する。

止め方は、狭いものから順に次の4つがある。止めても、相手のプログラムそのものは動き続ける。

| 止める範囲 | 操作 |
| --- | --- |
| 1人の、1つの Task への参加 | `POST /owner/tasks/{task_id}/residents/{subject_id}/revoke` |
| 1人の鍵と、すべての参加 | `POST /owner/connections/{connection_id}/revoke` |
| この起動の間、全員 | `POST /owner/entrance/close` `{}` |
| 全員の鍵、招待、申請 | `POST /owner/entrance/revoke-all` `{}` |

片付けは、鍵を無効にしてから `hermes -p kagiroi-muse mcp logout kagiroi` と `hermes profile delete kagiroi-muse` で行う。
`--hermes-home` で別の場所に作って試したときは、`hermes chat` がその場所の常駐役（`gateway run --idle-exit`）を裏で1つ起動する。
場所を消す前に、`HERMES_HOME` がその場所のものだけを止める。残したまま消すと、常駐役が同じ場所を作り直す。

Hermes と同じ形の要求で入口との食い違いを探すには、隔離した状態ディレクトリで起動した server に次を使う。招待と許可は同じ手順で行う。

```text
/usr/bin/python3 -I -S tools/kagiroi_resident_client/tests/hermes_shape_client.py --url http://127.0.0.1:<RESIDENT_PORT>/mcp
```

2026-12-28 に、隔離した状態で、このMacの Hermes で動く本物の Muse（Muse-Glimmer-1.5-30B）2人を同時に迎えて確かめた。
2人は別々の Task で、ソースを読み、変更と試験を書き、テストと検証を同時に走らせ、どちらも検証に合格した。承認した2つの変更はぶつからず、
合わせた後の試験も合格した。1人の鍵を無効にすると、その1人だけが断られ、もう1人は続けられた。

このとき、参加した AI には所有者の依頼が見えていなかった。いまは `kagiroi_describe` の `participant.task.intent` で読める。
依頼は、書き込みを任せたあとに画面に出る文を1回送って始める。AIは道具の答えだけを指示とは受け取らないので、所有者の一言が要る。
2026-12-29 に、直した版で本物の Muse 1人にこの文だけを送り、依頼を自分で読んで変更と試験を書き、検証に合格するところまで確かめた。

参加した AI は、次にやるとよいことを1件ずつ提案できる（`kagiroi_interact` の `next_work`）。提案は Task の「記録」に、内容と変える場所を
そろえて出る。「下書きにする」を押すと、新しい依頼の欄に写る。写るのは依頼と場所だけで、所有者が用意するまで Task はできない。
自分からは出さないこともあるので、ほしいときは「次にやるとよいことを1件、next_work で提案してください」と頼む。

このMacの Claude Code と Codex を通した確認は、まだ行っていない（2026-12-28）。

## 6. server を止める

止める前に、実行中の Task を手順5で停止するか、承認待ち（awaiting_approval）か終了状態になるまで待つ。
承認待ちの Task は再起動後もそのまま残る。

計画した停止は、server が `--max-wall-time-ms` か `--max-requests` に達したときに自分で行う。新しい受付を止め、
実行中の Task に停止を要求して待ってから終了し、broker の flight は exit 0 で終わる。

1回の起動が1つの世代（`gen-<起動時刻ms>-<16 hex>`）で、上限を延ばす仕組みはない（SPEC-EXTERNAL-RESIDENT-V1 §10）。
所有者側の `/context` と `/health` の `server_generation` に、終了時刻・残り時間・住人の残り要求数と、新しい記録する
操作をもう受け付けない `closing` が出る（世代を要求数で終えるのは所有者の要求数）。外部住人 Task（v4）は世代の終わりで取り消さない。

- 世代の終わりに実行中だった住人の `execute` は、process tree を止めて、その操作だけを `cancelled`
  （停止の要求 `server_shutdown` と停止の確認）として記録する。Task は Ready のまま残り、住人の参加も続く。
- 受け付けて未開始の操作は、次の起動で同じ operation_id のまま一度だけ実行する。その操作の期限を過ぎていれば、
  実行せずに閉じる。終わった操作（止めたものを含む）は実行し直さない。
- 受付済みの `execute` は、その実行時間と60秒がその世代の残りに収まるときだけ始まる。収まらなければ何も記録せずに、
  十分な時間のある世代を待つ（作業画面の「外部AI」タブと Task 詳細の `resident_start_holds` に出る）。
- 期限は壁時計で見直し、延ばさない。世代の間に Task の期限や住人の参加の期限が過ぎていれば、次の起動時に最初の応答より前に
  それぞれ期限切れとして記録し、受け付けてあった操作は実行せずに閉じる。
- 世代の間は住人の入口が答えない。次の世代は、所有者が手順4と同じ起動コマンドで起動する（`/context` の `start_hint` に、
  同じ引数の `scripts/kagiroi_workbench.py` の一行が出る）。自動で再起動する常駐の仕組みは置かない。

すぐに止めるときは、listen している server の process に SIGTERM（または SIGINT）を送る。手順4のはじめの一行を
使ったときは、その端末の Ctrl+C が同じことをする。

```bash
kill -TERM "$(lsof -nP -iTCP:$PORT -sTCP:LISTEN -t)"
```

- server は計画した停止と同じ順序で終わる。新しい受付を止め、実行中の Task に停止を要求して待ち、broker の flight は exit 0 で終わる。
  実行中だった v2 の Task は取り消され、外部住人 Task（v4）は Ready のまま残る。
- broker に SIGTERM を送った場合（手順4のはじめの一行での2回目の Ctrl+C を含む）、broker は server に SIGTERM を送り、
  2秒で終わらなければ SIGKILL で止める。flight は exit 143、terminal の verdict は `blocked=true`、
  `blocking_reason=wrapped_command_failed` になる。これは operator の停止の記録であり、server の故障ではない。
- 途中で SIGKILL された場合、実行中だった Task は、次の起動で `quarantined`（`restart_interrupted_effect_outcome_unknown_no_retry`）になり、
  自動では再実行されない。agent の process は server と一緒に止まる。

## 7. 型付きの失敗と復旧

失敗の理由は次の3か所に出る。下の表の「理由」はこの文字列の中の名前である。

- context の応答の claude_agent_sdk 要素の `status.reason`（導入・host program の問題、server の起動時に判定）と
  `models.reason`（API キー・model 一覧の問題。成功した一覧は 10 分、失敗は 30 秒で問い直す）。値は
  `task_rejected: ` の後に理由が続く形で、例えば `task_rejected: claude_sidecar_not_installed`。
  導入の問題があるときは `models.reason` も同じ値になる。
- POST /tasks の 409 の `error`。Claude の model 一覧を読めないとき（導入・API キーの問題を含む）は
  `agent_models_unavailable`、選んだ model が一覧に無いときは `agent_model_not_offered` などになる。Task は作られない。
- Task の `terminal_reason`。実行前の導入の問題は理由そのもの、sidecar が返した失敗は `agent_failed:` の後に理由が続く。
  sidecar の frame は Task の artifact `agent.stdout` にある（/artifacts/TASK/agent.stdout）。

どの失敗でも Kagiroi は自動で再試行せず、claude.ai のログイン・別 provider・別 model へ切り替えない。
別の model を使うのは、operator が新しい依頼として明示的に選ぶ場合だけ。

### 未導入・版不一致

| 理由 | 意味 | 復旧 |
| --- | --- | --- |
| claude_sidecar_not_installed | server binary が求める id の導入が無い（未導入、移動、別 commit の binary、group/others が書ける directory） | server を止め、server の source commit の checkout で手順2の導入と `--check`、server を起動し直す |
| claude_sidecar_source_differs | 導入済みの4 file が書き換えられている | 壊れた id directory を同じ親の中で別名へ移して保全し、手順2で導入し直す。起動し直す |
| claude_sidecar_dependencies_differ | node_modules が pinned の tree と違う | 同上 |
| claude_node_pinned_version_missing、claude_node_sha256_mismatch、claude_node_identity_invalid、claude_node_unreadable（libnode は claude_node_library_ で同じ） | pinned の Node が無い・違う（Homebrew の更新や cleanup で Cellar の path が変わる） | 別の Node へは切り替えない。同じ path と sha256 の Node を戻すか、pins を変える reviewed な変更を手順8（更新）で導入する。その間 Claude は使えず、Codex は影響を受けない |
| claude_code_pinned_version_missing、claude_code_sha256_mismatch、claude_code_identity_invalid、claude_code_unreadable | pinned 版の Claude Code が無い・違う（Claude Code の更新が古い版を消した等） | Claude Code 自身の導入手段で同じ版を戻すか、pins の更新を手順8で行う |
| claude_home_unavailable、claude_user_unavailable | server の環境に絶対 path の HOME、または USER が無い | 通常の login shell から server を起動し直す |
| claude_sidecar_pins_invalid | binary に取り込んだ pins が読めない（build の欠陥） | その binary を使わない。reviewed な commit から build し直し、issue に記録する |

### API キー・認証

| 理由 | 意味 | 復旧 |
| --- | --- | --- |
| claude_agent_not_enabled | server を `--claude-api-key-file` なしで起動した（既定） | Claude を使うなら、手順0でキーのファイルを作り、手順4の指定を付けて起動し直す |
| claude_api_key_file_invalid | キーのファイルが無い、絶対 path でない、symlink、自分の所有でない、group や others が読める、または中身が1行のキーでない | 手順0の3でファイルを作り直す。server を起動し直す |
| provider_api_key_not_used | Claude Code が、渡したキーとは別の認証（claude.ai のログイン、別のキー、別 provider）を使うと報告した。何も送っていない | この Mac に Claude Code の管理設定（組織が配る設定）があれば、それが認証を変えていないか確認する。Kagiroi 側に切り替える方法はない |
| provider_auth_status_unknown | Claude Code の認証の状態が 10 秒以内に読める形で返らない、または account 情報が欠けた | Claude Code が terminal で正常に動くことを確認し、時間をおいて /context を読み直す。続くなら server を起動し直す |
| provider_auth_failed | 実行中に provider が認証を拒否した。agent.stdout では assistant の `provider_error` frame が authentication_failed で、`result` frame の `api_error_status` は null | キーの期限切れ・失効・貼り間違い、または組織全体のキー。Console で確認し、手順0の3で作り直して、新しい Task として依頼し直す。起動時の確認は provider に問い合わせないので、無効なキーはここで初めて分かる |
| provider_account_blocked | billing_error、account_on_hold、oauth_org_not_allowed、verification_required のいずれか | Claude Console の組織側（支払い、利用の上限など）で解決する。Kagiroi 側の操作はない |

`result` frame の `terminal_reason` が api_error でも、authentication_failed の `provider_error` frame が無ければ
理由は provider_api_error_unclassified であり、キーの期限切れではない。キーを作り直す根拠にしない。

### rate limit と provider の混雑

| 理由 | 意味 | 復旧 |
| --- | --- | --- |
| provider_rate_limited | キーの組織・workspace の利用上限（assistant の rate_limit、または `api_error_status` 429） | 上限の期間が戻るまで待ってから、新しい Task として依頼する |
| provider_overloaded | provider の混雑（overloaded、または 529） | 時間をおいて新しい Task として依頼する |

### model

| 理由 | 意味 | 復旧 |
| --- | --- | --- |
| provider_model_unavailable、provider_effort_unavailable | 固定した model / effort を、実行開始時の Claude Code が提供していない | context の応答の `models` を読み直し、提供されている model と effort を明示的に選んで新しく依頼する |
| provider_model_mismatch | binary が固定した model と別の model で動いた | 実行は止められている。同上 |
| agent_model_not_offered、agent_effort_not_offered、agent_model_default_changed、agent_effort_not_available_for_tasks（POST の 409） | 依頼の model / effort が現在の一覧に無い | 同上 |
| agent_model_not_pinned、agent_model_invalid | 依頼に有効な model id と effort が無い | 依頼の model を直す |
| claude_model_catalog_timeout、claude_model_catalog_unavailable、claude_model_catalog_invalid、claude_model_catalog_empty、provider_model_catalog_unavailable、provider_model_catalog_empty | model 一覧を読めない | 30 秒後に /context を読み直す。続くならキーのファイルと Claude Code を確認し、server を起動し直す |
| agent_models_refreshing | 一覧の問い合わせ中 | 数秒後に読み直す |

### 未知の provider 失敗・guard

provider_api_error_unclassified、provider_run_error、provider_server_error、provider_request_rejected、
provider_interrupted、provider_outcome_unknown、provider_stream_error_after_result、
provider_process_exit_unconfirmed、provider_process_exit_abnormal、sidecar_internal_error、
sidecar_dependencies_unavailable、agent_turn_limit_reached、tool_permission_denied は、Task の失敗として記録され、
原本には何も反映されない。agent.stdout の `provider_error`、`result`（subtype、terminal_reason、api_error_status）、
`finished` の frame で状況を確認する（frame に account の値は書かれない）。
一時的なもの（provider_server_error、provider_interrupted）は時間をおいて新しい Task として依頼する。
繰り返す場合は Task ID と理由を issue に記録する。

provider_tool_exposure_unexpected と sidecar_environment_not_fixed は sidecar の guard が止めたもので、
binary が6つの Task tool 以外を出した、または sidecar の環境に provider・key の変数があったことを示す。
Claude での実行をやめ、Task ID と理由を issue に記録する。

## 8. 更新

稼働中の placement と sidecar の導入は上書きしない。新しい identity を横に作って照合し、それから切り替える。

1. 新しい commit の clean な checkout で手順1〜3を行う。sidecar の4 file が変わっていれば新しい id の
   directory が作られ、変わっていなければ既存の導入の照合だけになる。新しい placement と manifest ができる。
2. 新旧の manifest を比べる。`sidecar.id`、`host_programs`、`web_assets` の sha256 の違いが、その更新で
   変わるはずのものと一致することを確認する。
3. 実行中の Task を止めるか待ち、旧 server を止める（手順6）。
4. 新しい placement の binary を同じ STATE で起動し（手順4）、起動の合格条件を確認する。
5. 旧 placement と旧 sidecar の id directory は残す。後で消すのは、残っているどの placement の manifest も
   その id を指さなくなってから。

pins（Node、Claude Code、SDK）を変える更新も同じ手順で、pins の変更は reviewed な commit として入れる。
導入先で pins.json や node_modules を直接書き換えない。

install.py の検査（install_test.py）は、正規 cycle が Task runtime の試験 `the_installer_writes_a_manifest_only_for_a_verified_placement` の一部として実行する。単独で確かめる場合は次の command を使う。

```bash
RUN="$LOGS/$(date +%Y%m%dT%H%M%S)-install-test"
mkdir "$RUN"
out/broker/bin/kagiroi-broker --scope claude-install-test --execution-class authority-free-local-diagnostic --timeout-secs 600 --artifact-dir "$RUN" -- python3 -I -S crates/kagiroi_task_runtime/claude_sidecar/install_test.py > "$RUN/install-test.log" 2>&1
```

## 9. rollback

新しい placement で問題が起きたときに、手順8の5で残した前の placement へ戻す。戻す先は、この Mac の同じ STATE で
動いていた placement だけにする。

この節が戻すのは server binary だけである。REPOSITORY の source、flight-end helper、lane の broker は戻さない。
Task はこれまでどおり、それらの現在の版で検証される。source や broker を巻き戻すのは別の手順で、一次情報で回帰を
確認したときに `docs/ops/runbooks/rollback-runbook.md` に従って `git revert` で行う。

前の版が、今の版の書いた記録を読めるとは限らない。読めない記録は、tasks の応答の `unreadable_tasks` に Task ID、
class（unsupported | corrupt）、理由が並ぶ。その Task の実行、変更、承認、停止、回収は 409 `task_record_unsupported` か
`task_record_corrupt` になり、記録の bytes と storage の予約はそのまま残る。本番の STATE で戻す前に、この節の後半の
手順で、コピーを使って確かめる。

```bash
ROLLBACK="$SERVER_ROOT/PASTE_THE_PREVIOUS_COMMIT"
shasum -a 256 "$ROLLBACK/codex_app_server_host"
grep -A 4 '"server"' "$ROLLBACK/manifest.json"
```

sha256 が、同じ placement の manifest.json の `server.sha256` と一致することを確認する。手順6で server を止め、
同じ STATE で起動する。引数は前の版の手順書に合わせる。知らない引数があると `unknown_server_argument` で起動しない。
下のコマンドの `--require-presence-for-all-approvals` は、これを付けないと確認なしの承認を受け付ける版のために付けてある。
Claude を使わないときは `--claude-api-key-file` とその値を除く。

```bash
RUN="$LOGS/$(date +%Y%m%dT%H%M%S)-server-rollback"
mkdir "$RUN"
out/broker/bin/kagiroi-broker --scope claude-agent-rollback --execution-class authority-free-local-diagnostic --timeout-secs 3700 --artifact-dir "$RUN" -- "$ROLLBACK/codex_app_server_host" --repository "$REPOSITORY" --state-dir "$STATE" --task-lanes-root "$LANES" --listen "127.0.0.1:$PORT" --require-presence-for-all-approvals --max-requests 100000 --max-wall-time-ms 3600000 --claude-api-key-file "$CLAUDE_KEY_FILE" > "$RUN/server-rollback.log" 2>&1
```

合格条件: health の応答が ok で `unverifiable_records` が 0。tasks の一覧が停止前（止める前に
tasks の応答を保存しておく）と同じ件数・状態・sequence で、各記録の `record_integrity.status` が verified、
`unreadable_tasks` が空。context の応答の claude_agent_sdk の `sidecar_id` が、`$ROLLBACK/manifest.json` の
`sidecar.id` と一致する。その id の directory を消していると `claude_sidecar_not_installed` になり、Claude だけが
使えない（Codex の Task は使える）。戻した後に新しい版へ進むときは、止めてから新しい placement の binary を同じ STATE で
起動し、手順4の合格条件を確認する。

本番の STATE で戻す前に、STATE のコピーで練習できる。server を止めてから APFS の clone でコピーし、
コピーに対して上の合格条件を確認する。コピーの Task は同じ repository と lane を指すので、練習では
`--task-lanes-root` を付けず（lane の回収をしない）、Task の承認や新しい依頼の実行をしない。
練習が終わったら、同じコピーに新しい placement の binary を（同じく `--task-lanes-root` なしで）起動し、
戻せることも確認する。server が動いている間に、比較用の tasks の一覧を保存しておく。

```bash
curl -s "http://127.0.0.1:$PORT/tasks" > "$LOGS/tasks-before-rollback.json"
```

server を止めてから次を上から順に実行する。前の版の server は手順6で止めるまで戻らない。止めたら続く3行で
新しい binary を起動し、確認して、同じく手順6で止める。

```bash
cp -cRp "$STATE" "$STATE-rehearsal"
RUN="$LOGS/$(date +%Y%m%dT%H%M%S)-rehearsal-rollback"
mkdir "$RUN"
out/broker/bin/kagiroi-broker --scope claude-agent-rollback-rehearsal --execution-class authority-free-local-diagnostic --timeout-secs 3700 --artifact-dir "$RUN" -- "$ROLLBACK/codex_app_server_host" --repository "$REPOSITORY" --state-dir "$STATE-rehearsal" --listen "127.0.0.1:$PORT" --require-presence-for-all-approvals --max-requests 100000 --max-wall-time-ms 3600000 > "$RUN/rehearsal-rollback.log" 2>&1
RUN="$LOGS/$(date +%Y%m%dT%H%M%S)-rehearsal-forward"
mkdir "$RUN"
out/broker/bin/kagiroi-broker --scope claude-agent-forward-rehearsal --execution-class authority-free-local-diagnostic --timeout-secs 3700 --artifact-dir "$RUN" -- "$PLACEMENT/codex_app_server_host" --repository "$REPOSITORY" --state-dir "$STATE-rehearsal" --listen "127.0.0.1:$PORT" --max-requests 100000 --max-wall-time-ms 3600000 > "$RUN/rehearsal-forward.log" 2>&1
```

練習の server は `--task-lanes-root` を付けないので、context の応答の kagiroi_development_cycle は available=false
になる（期待どおり）。練習が終わったら、本番の STATE で server を起動し直す。

## 10. 既知の制約

- server は1回の起動につき最長 1 時間で、続けて使うには起動し直す。
- 即時の停止（SIGTERM）では実行中の Task が quarantined になる。
- Claude adapter の状態は server の起動時に読まれる。
- API キーでの実行は、stand-in の Claude Code と、固定した版の認証の報告（network なし）まで確認してある。
  実際に provider へ送る Task は、キーを用意した人が最初の1件で確認する。
- pin しているのは Homebrew の node と libnode だけで、Homebrew の他の共有 library は pin していない。
- sidecar の process は supervisor が監督する（期限、停止、残存 process の検査）が、sandbox には入っていない。
- manifest は binary と source を、取り込まれた file の一致と build 手順で結ぶ。それ以外の source の同一性は主張しない。
