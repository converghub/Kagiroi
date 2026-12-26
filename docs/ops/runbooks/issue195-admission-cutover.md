---
doc_id: OPS-RUNBOOK-ISSUE195-ADMISSION-CUTOVER
type: runbook
status: active
owner:
  - autogenesis
  - xtask
version: 2026-11-16
source_of_truth: docs
applies_to:
  - crates/kagiroi_host_admission/**
  - scripts/kagiroi_hostslot_adapter.py
  - scripts/kagiroi_admission_install.py
related_tests:
  - crates/kagiroi_host_admission/src/managed/tests.rs
  - crates/kagiroi_host_admission/src/migration.rs
  - scripts/tests/test_kagiroi_hostslot_adapter.py
supersedes: []
validated_at:
  commit: pending
  ci_job: local-issue195-admission-fixture
replaced_by: null
generated_from: null
---
# 検査に使うメモリの割り当て

broker は、重い検査を始める前に、その Mac で動く checkout が共有する台帳にメモリを予約する。
予約できるまで検査は順番を待つ。この文書は、台帳の形、checkout ごとの設定、使われなくなった予約の片づけ方を説明する。
予約は資源の集計だけで、実行の許可や OS による制限ではない。

通常の開発用 checkout に既存の設定を引き継ぐ場合は、[ホストの実行枠と設定の引き継ぎ](workflow-gates.md#development-checks)を参照する。

## 検査が残っていない予約の解放

broker が途中で落ちると、その root と子の予約は台帳に残る。同じ checkout の次の検査が回復するまで解放されないため、
使われなくなった checkout や削除済みの checkout の予約は、再起動まで他の検査を待たせる。

- 入場のたびに、broker はこの boot の各 root について検査が残っていないかを観測し、残っていなければ子の予約ごと
  1 回の書込みで外す（履歴の理由は `owner_lost_no_process_remains`）。条件は、owner と各子予約のプロセスが存在しないこと、
  それらが率いた session に生存プロセスが無いこと、予約の入場後に生まれて checkout 内を作業ディレクトリにする
  プロセスが無いことである。観測できないものがあれば予約を保持する。
- 待っている broker が古い版だけの場合や、台帳の状態を確かめたい場合は、
  `python3 -I -S scripts/kagiroi_host_ram_release.py status` で各 root の判定（`lost`・`survivors`・`live`・`unknown`）を見る。
  `release-lost` は `lost` の root をすべて外す。`release <root の grant id> --force` は、生存プロセスが残る root を 1 件だけ外す。
  owner が生きている root はどの指定でも外さない。先にその検査を止める。
- この解放は資源の計上だけを変える。実行権限、受入、release の根拠にはならない。checkout 側の回復は、
  root と子の予約が既に無い状態をそのまま受け入れる。

## 契約と接続順

共通 crate が既存の `$HOME/.kagiroi/host-ram/ledger.v1.json` と `ledger.lock` を使う。
schema は `kagiroi.host_ram.ledger.v4`、policy は `kagiroi.host_ram.policy.v3`。
旧版と同じ保存先なので、版不一致を空台帳へ読み替えず typed blocked とする。
Task と broker の heavy 待ち手は同じ `next_ticket` の FIFO に入る。
Root のみ host 合計へ加算し、child は親の内部配分とする。
`max_root_grants` は既定4、許容1〜64で、旧Task entryを含む全root数を同じledgerで制限する。
旧版との台帳の互換性のため、`feedback` の設定欄を残している。新しい設定では例のとおりすべて 0、許可リストは空とする。
旧設定で `feedback.max_roots` を指定したときの heavy 上限は引き続き `max_root_grants - feedback.max_roots` になる。
終了不明のrootも枠に残り、childはroot数へ二重加算しない。

|入口|予約位置と所有者|
|---|---|
|正規 Task / direct cycle|broker の queue / join / owner 決定後、重い child 直前の root|
|producer|既存 origin claim owner だけ。hit / join / placement は build 予約・ticket 0|
|host gate / Cargo / worker|現 owner・全祖先・source・class・scope を照合した child、単独時だけ root|
|broker install|以下の独立 bootstrap binary。broker 自身をリンクせず、同じ crate へ root を要求|
|live target|実 target の存続を管理する owner。target の終了確認まで root / child を保持|

待機時に scheduler / origin lock を持たない。外側 hostslot の slot と RAM を重ねて確保しない。
root に `resident_bytes + sum(direct child bytes) <= root.bytes` を適用し、孫も同じ規則で分割する。
環境変数や JSON の grant ID は lookup key にすぎない。`managed::Host` が原 Active / owner / capability を検証する。
`begin` が spawn 前に current owner を再検査し、可能な起動を先に記録する。
`Unknown` / PID 消失 / Drop / TTL で解放しない。親の外側 command が終わっても child が残る親は解放しない。
同一起動中は、原 terminal reference / digest を既存 verifier で検証した `Ended` か、元processの取得handleに結び付いた未起動の `NotStarted` だけが解放できる。
復旧Referenceを読んだだけでは未起動取消を代行できない。
DevelopmentCycle が直接起動する host / Cargo 検査は、子が実行許可を待つ間に、予約に結び付けた一回用の鍵で
子の起動識別子と POSIX セッションに署名して保存する。原 controller の終了が確定した後、その子が実行許可前だったか、
記録された子が終了し同じセッションの生存プロセスが 0 件であることを確認して、元の予約を回収する。
起動記録のない旧式の開始済み予約は保留する。回収後も元の検査の成否を保持する。

ホストを再起動した場合、OS から取得した現在の boot UUID と旧予約の boot UUID を台帳ロック内で照合する。
macOS ではさらに root 所有のローカル起動履歴、checkout の実体、親と全子の PID が存在しないことを照合する。
旧起動に属することが確定した managed root とその子の RAM 予約を同じ更新で回収し、各 grant の元の owner と回収理由を履歴に残す。
現在起動の予約と、起動を特定できない予約は保持する。この処理は RAM の集計だけを更新する。元の実行結果、writer、Active、受入証跡はそれぞれの所有契約で扱う。
失敗した DevelopmentCycle の writer は、broker が Active の退役を確認するまで保持する。退役が中断されたときは次の broker が元の claim を検証する。
委譲する各childは明示configの `delegating_resident_bytes` を自分に残し、残額だけを次のworkerへ渡す。

broker の child（`ParentCapability` の `supervise_xtask_worker` / `supervise_child_captured_limited` /
`supervise_native_cargo_limited`）は、親の child 予算（`bytes − resident_bytes`）全部を要求する。

- 記録された兄弟（Reserved / Started / 終了不明の Held）が 1 つでもあれば、ledger が
  `host_ram_parent_budget_exceeded` で拒否する。
- 判定の正本は ledger lock の下の `borrow_child` の和である。
  兄弟の予約が空くのは、終了確認済みの `Ended` か未起動の `NotStarted` で ledger から外れた時だけである。
- native Cargo の discovery child と build は、同じ予算の内側で順に借りる。Cargo jobs はその予算から
  `cargo_jobs` の規則（`min(CPU 数, 予算 ÷ 2 GiB)`、1 job 未満は拒否）で決まる。

## 独立 bootstrap の準備

broker 自身を入れ直すときに使う、小さい入口を準備する。初回だけ、いま動いている broker で build する。

```bash
out/broker/bin/kagiroi-broker --scope admission-bootstrap-build --execution-class authority-free-local-diagnostic --timeout-secs 600 -- cargo build --package kagiroi_host_admission --features bootstrap --bin kagiroi-admission-bootstrap
```

全 source を commit し、`python3 -I -S scripts/kagiroi_admission_install.py` で配置を封印する。
これは既に build 済みの実行体を single-link の `out/admission/bin/kagiroi-admission-bootstrap` へ copy し、
checkout / source tree / binary / 埋込み supervisor を entry-lock で結ぶ処理である。
別 checkout ではその checkout 自身の lock を作る。build 元へ fallback しない。

```text
out/admission/bin/kagiroi-admission-bootstrap broker-install --timeout-secs 600
```

実行形は既存の `python3 -I -S scripts/kagiroi_broker_install.py` だけに固定する。
任意 program / shell / Cargo argv は受け付けない。既存 `supervisor_tree.py` を静的に埋め込み、
Task runtime / xtask / broker crate はリンクしない。再インストール対象 broker へ依存しない。
共通予算の grant から `CARGO_BUILD_JOBS` を決め、環境値を上書きする。
installer の固定 argv に `-j` / `--config` はないため Cargo config files よりこの環境値が優先する。
Cargo jobs は test binary threads の制限ではない。

同じ checkout の installer intent は短い ownership CAS で直列化し、その lock を持って RAM を待たない。
unknown intent / supervision は残して次の installer を停止する。
`out/admission/bootstrap/<nonce>/` の owner、admission、supervision spec、原 supervisor receipt、settlement を保存する。
この supervisor は sampled descendants の診断であり、OS containment の証明ではない。

## 共用 host の切替前調査

checkout の設定は `.git/kagiroi/host-admission.json` に置く。形は次のとおりで、値はその Mac の大きさに合わせて決める。

```json
{
  "schema": "kagiroi.host_ram.checkout_config.v1",
  "mode": "shared",
  "ledger_dir": "/home/user/.kagiroi/host-ram",
  "policy": {
    "contract": "kagiroi.host_ram.policy.v3",
    "budget_permille": 750,
    "xtask_producer_build_bytes": 12884901888,
    "development_cycle_bytes": 12884901888,
    "controller_headroom_bytes": 4294967296,
    "per_job_memory_bytes": 2147483648,
    "max_root_grants": 4,
    "feedback": {
      "reserved_bytes": 0,
      "max_root_bytes": 0,
      "max_roots": 0,
      "max_execution_ms": 0,
      "allowed": []
    }
  },
  "admission_wait_ms": 900000,
  "delegating_resident_bytes": 268435456,
  "storage_parent": null,
  "acceptance_eligible": false,
  "release_proof": false
}
```

- `ledger_dir` は自分のホームの `.kagiroi/host-ram` を絶対パスで書く。同じ Mac のすべての checkout で同じ値にする。
- `budget_permille` は、搭載メモリのうち検査に使ってよい割合（千分率）である。
- `development_cycle_bytes` は開発 cycle 全体、`per_job_memory_bytes` は Cargo の 1 並列あたりの見積りである。
- ファイルは自分だけが読めるようにする（mode 0600）。

古い版の台帳が残る Mac で新しい版に切り替えるときは、次の順に確かめる。

1. 古い版で動いている検査と、順番を待つ検査が終わるまで待つ。途中で止めない。
2. 古い版がもう始まらないことを確かめる。確かめられない場合は切り替えない。
3. v2、v3 の台帳は、`host_ram_contract_mismatch` で断られる。変換する道具はない。1 と 2 を確かめてから、
   台帳のフォルダを消さずに別の名前へ移すと、次の検査が v4 の台帳を作る。予約が残る台帳は移さない。
4. 台帳がまだない場合も、古い版が止まってから新しい版を始める。古い版と新しい版を同時に使わない。

repo 内 `scripts/kagiroi_hostslot_adapter.py` は exact installed broker の entry-lock / SHA / single-link / checkout を照合し、
`--print-host-admission-contract` の型付き能力表示を確認する。表示は権限や予算を付与しない。
checkout config不在、old ledger、機能未実装、変更された実行体、class / timeout 欠落なら開始前に exit 78。
configは `.git/kagiroi/host-admission.json` に明示し、modeがsharedなら保存先を既定host ledgerへ固定する。
isolated_fixtureは共用保存先を指定できず、実環境の切替済みとして扱わない。
並列 lane への配置は parallel workspace helper の `create` / `prepare` の `--host-admission-from`（または
作成元 checkout の config の引継ぎ）だけとし、移植できる config（`mode=shared`、`storage_parent` 無し）の bytes を
そのまま置く。helper は policy の値を変えず、別の lane から config を探さない（[workflow-gates](workflow-gates.md#common-baseline)）。
adapter 自身は RAM / FIFO / slot / quiet 待機を持たず、broker 内の owner 決定後取得へ渡す。
このファイルを追加しただけでは共用 wrapper は切り替わらない。

## 開発中の検査と予約

`check` は通常の予約を使う。旧版の短い検査が残した記録は、元の所有者と実行結果を照合したうえで予約を精算するためにだけ使用できる。
同時に動く数の上限は `max_root_grants` で、既定は 4 である。5 件目からは、予算と順番に加えて、OS が報告する空きメモリも照らす。

## rollback と停止条件

コード回帰を一次証跡で確認した場合は `git revert` で戻す。
運用 rollback は新規受付を止め、v4 holder / waiter / child がすべて終了し、unknown がない状態で別途判断する。
稼働中 v4 ledger を v2/v3 と読み替えない。旧 snapshot の復元を自動実行しない。
新 old-writer fence、移行後履歴の保全、正確な rollback 対象と digest、双方が同時書込みしない手順を提示する。
unknown が残る間は schema / policy を巻き戻さず、回復の終了確認を先に行う。
