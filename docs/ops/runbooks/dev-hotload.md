---
doc_id: OPS-RUNBOOK-DEV-HOTLOAD
type: runbook
status: active
owner:
  - xtask
  - kernel
version: 2026-05
source_of_truth: docs
applies_to:
  - abi/src/dev_hotload.rs
  - kernel/src/dev_hotload.rs
  - kernel/build.rs
  - xtask/src/cmd/dev_hotload.rs
  - xtask/src/cmd/run_parts/run_command_impl.rs
  - xtask/src/qemu/run_parts/aarch64_runner.rs
related_docs:
  - docs/specs/dev_hotload_v2.md
related_tests:
  - kernel/build.rs
  - abi/src/dev_hotload.rs
  - xtask/src/cmd/dev_hotload.rs
  - xtask/src/cmd/run_parts/run_command_impl.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: local-docs-governance-2026-05-05
replaced_by: null
generated_from: null
---
# Dev Service Hotload

`dev-service-hotload` は開発ループ専用の高速化経路です。V1 は aarch64 / 1サービス1 ELF capsule を対象にし、V2 は multi-service capsule manifest と changed-service detector を追加します。V2 の詳細は `docs/specs/dev_hotload_v2.md` を参照します。QEMU の `loader` は `0xbc000000` へ `services.capsule` を配置します。

対象サービスは `displayos`、`orchestratoros`、`hello_world` です。KEX capsule は対象外で、V1 は ELF だけを扱います。V3 以降の service set は固定 allowlist ではなく、Cargo package の `[package.metadata.kagiroi.hotload]` から生成する registry を source of truth にします。

## 使い方

開発時の第一経路は Autogenesis fast path です。まず preflight と gate-plan で対象差分を分類し、service-local な変更は `autogenesis dev-loop --hotload changed` に通す。hotload は開発速度証跡であり、release-strict proof には昇格しません。

```bash
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- autogenesis preflight \
  --mode fast-interactive \
  --artifact-dir out/reactor/preflight

out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- autogenesis gate-plan \
  --base HEAD \
  --artifact-dir out/reactor/gate-plan

out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- autogenesis dev-loop \
  --ensure-target \
  --baseline dawn-ready \
  --hotload changed \
  --hotload-require-guest-receipt \
  --artifact-dir out/reactor/dev-loop-1
```

`gate-plan` は invalidated gate に `autogenesis dev-loop` が入る場合、`--hotload changed`、`--hotload-require-guest-receipt`、専用 `--artifact-dir` を補って operator-facing な第一経路を JSON に残します。

以下の本文にある `dev-hotload ...` / `xtask ...` は挙動を説明する logical CLI 名です。実行する場合は、この runbook の code block に示す `out/broker/bin/kagiroi-broker` 入りの形へ必ず展開します。

低レベルの手動 QEMU 起動を案内する場合だけ、先に capsule を作り、その後 `--no-build --dev-service-hotload <svc>` で起動する。`--dev-service-hotload` だけでは `xtask run` の通常ビルドを止めない。

```bash
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- dev-hotload build --arch aarch64 --service displayos
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- dev-hotload build --arch aarch64 --service orchestratoros
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- dev-hotload build --arch aarch64 --service hello_world
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- dev-hotload build --arch aarch64 --service displayos --service orchestratoros
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- dev-hotload discover --arch aarch64 --json --out out/reactor/hotload-registry/current/hotload-service-registry.json
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- dev-hotload build --arch aarch64 --changed
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- run --arch aarch64 --no-build --dev-service-hotload displayos --headless --timeout 15 --summary
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- run --arch aarch64 --no-build --dev-service-hotload orchestratoros --headless --timeout 15 --summary
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- run --arch aarch64 --no-build --dev-service-hotload hello_world --headless --timeout 15 --summary
```

生成物は `out/hotload/aarch64-unknown-none/dev-fast/` に置かれます。

- `services.capsule`: ABI header + 選択サービスの ELF。V2 では複数 entry を持てます。
- `services.manifest.json`: capsule sha256、選択サービス ELF offset、bytes、sha256、source state、dependency hash、non-acceptance marker

`dev-hotload discover` は Cargo workspace metadataの format v1 / no-deps view を読み、`kagiroi.dev-hotload.service_registry.v1` JSON を stdout に出します。`--out <path>` を付けると同じ JSON を保存します。registry は hotloadable service だけでなく、metadata を持たない `libraryOS/*` / `apps/*` workspace package も `status="blocked"` として出します。未対応 LibOS/app を黙って無視しないための visibility artifact です。

`dev-hotload build --service <svc>` は選択したサービス ELF だけをビルドして capsule を更新します。`--service` は複数回指定できます。`--changed` は `git status --porcelain` の変更パスを registry の `source_roots` / `dependency_roots` に照合して影響サービスを検出します。明示 service と `--changed` は併用でき、重複は除去されます。

`Cargo.toml` / `Cargo.lock` / `abi/**` / `kernel/**` / `boot/**` / `xtask/**` は service-local hotload へ展開しません。`--changed` は typed blocked artifact を返し、kernel / ABI / boot image / host tooling の変更を hotload speed evidence として扱わないことを明示します。

新しい service を hotload 対応にする場合は、その workspace package の Cargo.toml に次を追加します。`hotloadable=true` にする前に guest-owned apply receipt、health contract、rollback anchor が実装済みであることを確認します。

```toml
[package.metadata.kagiroi.hotload]
service = "service_name"
hotloadable = true
source_roots = ["libraryOS/service_name"]
dependency_roots = ["abi", "libraryOS/common", "libraryOS/service_name"]
apply_mode = "guest_receipt_bound_speed_path"
health_contract = "service_name_hotload_apply_receipt_v1"
guest_receipt_kind = "service_name_hotload_apply_receipt_v1"
rollback_anchor = "service_name_pre_state_digest_or_dawn_ready_baseline"
rollback_posture = "service_local_restore_or_baseline_revert"
hotload_safety_class = "guest_receipt_bound_dev_speed_path"
```

metadata がない `libraryOS/*` / `apps/*` は blocked entry として registry に残ります。metadata を足すだけでは acceptance は増えません。guest receipt、negative corpus、rollback/baseline anchor、fail-closed freshness check がない service は `hotloadable=false` のままにします。新しい service-id は ABI / guest apply path が実装されるまで `unsupported_hotload_service` として typed-blocked です。

目的はサービス内側ループの高速化であり、選択していないサービス、kernel、boot image はこのコマンドでは再ビルドしません。

## Manifest V2
複数サービスを含む capsule では `services.manifest.json` の schema は `kagiroi.dev-hotload.manifest.v2` です。必須の分離フィールド:

- `dev_only = true`
- `non_acceptance_marker`
- `acceptance_caveat`
- `service_name`
- `service_registry`
- `release_proof = false`
- `source_git_sha`
- `dirty_state`
- `abi_version`
- `kernel_abi_version`
- `dependency_hash`
- `entries[*].service_name`
- `entries[*].elf_sha256`
- `entries[*].dependency_hash`
- `entries[*].service_registry.metadata_digest`
- `entries[*].service_registry.apply_mode`
- `entries[*].service_registry.health_contract`
- `entries[*].service_registry.guest_receipt_kind`
- `entries[*].service_registry.rollback_anchor`
- `entries[*].service_registry.rollback_posture`
- `entries[*].service_registry.hotload_safety_class`

`xtask` は multi-service capsule を書いた直後に、各 service について `abi::dev_hotload::parse_dev_hotload_capsule` で self-parse します。期待 service の entry が欠落、重複、破損、範囲外、ELF magic 不一致、sha mismatch の場合は fail-closed です。

`dependency_hash` は service 名だけではなく、選択 service の ELF sha256 / byte length、target arch、build profile、workspace `Cargo.toml` / `Cargo.lock`、対象 service と libOS 依存 crate の Cargo manifest content hash から作る dependency stamp です。これにより manifest は「どの依存入力からこの capsule が作られたか」を dev proof として固定します。

DisplayOS を GUI で触る場合の最短ループ:

```bash
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- dev-hotload build --arch aarch64 --service displayos

KAGIROI_QEMU_ACCEL=hvf \
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class descendant-contained --timeout-secs 1800 -- cargo run --package xtask -- run \
  --arch aarch64 \
  --no-build \
  --dev-service-hotload displayos \
  --display-backend cocoa \
  --virtio-input \
  --res 1280x720 \
  --auto-unlock
```

Cargo launcher 形は host 側の `xtask` 自体を再ビルドすることがあります。host rebuild と guest kernel rebuild を見分けたい場合は、一度 `xtask` がビルド済みであることを確認し、`out/broker/bin/kagiroi-broker --scope dev-hotload-host-binary --execution-class descendant-contained --timeout-secs 1800 -- out/cargo/debug/xtask run ...` として実行します。`out/cargo/debug/xtask run ...` 単体は実行しません。

## Fail-Closed

Kernel は fixed physical address `0xbc000000` の capsule を確認します。`KAGIROI_DEV_SERVICE_HOTLOAD=<svc>` で kernel build した選択サービスは、kernel の `include_bytes!` 入力が小さい ELF prefix stub になります。実体 ELF は capsule からだけ取得します。

- capsule absent: embedded ELF へ fallback。ただし選択 hotload service は stub なので boot service としては fail-closed に停止する
- capsule present and valid: external ELF を使用し `[HOTLOAD]` marker を出力
- capsule present but malformed/stale/corrupt: panic で fail-closed

aarch64 dev/QEMU run は 2GiB RAM を既定にします。物理 allocator は fixed capsule ABI `0xbc000000..0xc0000000` を予約域としてスキップします。この上位64MiB配置により、1GiBを超えるembedded service payloadを含むkernel PT_LOADとcapsuleを分離します。strict direct-QEMU preflightはPT_LOADのfile/BSS範囲との重複をfail-closedで拒否します。

## 分離条件

`KAGIROI_DEV_SERVICE_HOTLOAD=<svc>` の kernel build では、選択サービス artifact だけを kernel rebuild trigger から外します。他の embedded service artifact は引き続き追跡します。logical CLI `xtask run --no-build --dev-service-hotload <svc>` は代わりに capsule freshness を検証し、stale/missing capsule は fail-closed で停止します。更新が必要な場合は先に `out/broker/bin/kagiroi-broker --scope dev-hotload-build --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- dev-hotload build --arch aarch64 --service <svc>` を実行します。

重要: `xtask run --dev-service-hotload <svc>` から `--no-build` を外すと、通常の `xtask run` と同じく user -> kernel -> boot のビルド経路に入ります。hotload は QEMU loader で external capsule を注入する指定であり、ビルド抑制フラグではありません。

`--no-build` を付けても、前回の build stamp がない、kernel feature が変わった、kernel ELF / boot image が不足している、選択サービス以外の embedded artifact が不足している、といった場合は no-build preflight が自動補正として kernel / boot を再ビルドします。完全に再ビルドを避けたい場合は、先に通常ビルドまたは一度の補正を完了させ、stamp が `dev_service_hotload=<svc>` と `*_artifact=external-dev-hotload` を含む状態にしてから同じ条件で再実行します。

これは release acceptance や B7 acceptance の証跡ではありません。hotload の成功は「選択サービス変更時に kernel relink / boot image rebuild を避けられた」ことの開発速度証跡としてのみ扱います。

V2 の multi-service capsule と `--changed` detector も同じ扱いです。manifest に `non_acceptance_marker` があることは開発速度証跡の quarantine であり、release / B7 / WindowReady acceptance へ昇格しません。

## Autogenesis dev-loop live verification

Autogenesis `dev-loop --ensure-target` verifies a `hello_world` change on the
persistent QEMU target without a host writer into guest RAM. This path is a
development speed path, not release proof:

```bash
out/broker/bin/kagiroi-broker --scope runbook-gate --execution-class authority-free-local-diagnostic --timeout-secs 2700 -- cargo run --package xtask -- autogenesis dev-loop \
  --ensure-target \
  --baseline dawn-ready \
  --hotload changed \
  --hotload-require-guest-receipt \
  --hotload-service hello_world \
  --artifact-dir out/reactor/hello-live
```

For this development run, verify that both `dev-loop-live-verification.json`
and `dev-loop-closeout.json` report `acceptance_eligible=true`. The closeout
uses the guest receipt and the verified restore. The process exit status alone
cannot distinguish a blocked run.

`autogenesis target start` builds the target with the `hello-hotload` feature
on DisplayOS and the orchestrator, pins the candidate `hello_world` image, and
records the capsule, manifest, candidate and baseline image digests in
`hello_hotload_inputs`. The live attempt restores the pre-boot baseline, sends
`spawn hotload-hello <request digest>` through the run-owned serial input, and
reads the guest's own records from KLog2 over XChan2 (host ACK, then guest
cursor): mailbox ready, capsule copied, the baseline → candidate → restored
phases, and the DiagnosticsOS `HelloHotloadDiagnosticsReceipt`. The decoded
request must match the source generation, run, attempt, capsule, manifest and
both images; the phases must run baseline, candidate, then baseline again. A
second restored attempt verifies the VM snapshot restore. The trip covers the
single `hello_world` capsule only.

Acceptance remains fail-closed:

- host capsule build and manifest are diagnostic-only
- serial output, screenshots, host stdout and Codex self-report are rejected
- `dev-loop-live-verification.json` is a local development verdict
  (`evidence_authority=local_verification_only`); the raw guest records keep
  `acceptance_eligible=false` and `release_proof=false`
- the removed `--hotload-guest-receipt` input and the
  `autogenesis.hotload.apply.v1` lane are refused; their producer never existed
- release closeout still requires the normal strict release verifier

## Dawnを使いながら実装を比較する

AArch64 の Dawn で `shell tune start` を実行すると、色合成と履歴行コピーがそれぞれ実際に使われたときに比較を始める。開始した一巡は入力が途切れても最後まで測る。次の候補はその処理が再び使われるまで待ち、どちらも待機中なら比較用のタイマーを設定しない。履歴コピーを試すには、端末に十分な行を出力してホイールで過去の行を表示する。

`shell tune status` で対象ごとの採用中・次の候補・判定回数・実表示で一致した組数が分かる。通常の比較では `KEX` 行の `blend` が採用中の色合成、`candidate` が比較候補を示す。`work` は次に測る処理名、実表示の確認中なら `live`、利用待ちなら `waiting`、停止中なら `stopped` になる。このコマンドの文字描画自体も色合成を使うことがある。

`shell tune stop` は試験中の切替を戻し、最後に採用した版で作業を続ける。`shell tune reset` は両方を初期版に戻す。`shell tune save <名前>` は観測値を StorageOS に保存する。書込み完了は StorageOS の通知で確認する。起動時は初期版・測定停止から始まる。

色合成は透明・不透明画素の早期終了と、255除算の正確な整数式を組み合わせた4通り。履歴は常時コピーと同一行の書込み省略の2通り。どちらもこの DisplayOS KEX に同梱した停止性の明らかな実装だけを使う。1回のタイマーで私有の小さな描画領域を再生し、独立した初期版と画素を比較する。ASCII、日本語混在、履歴コピーの各負荷で21組の「現行・現行・候補」を順序交替で測る。尾部の時間（p95）と対照のばらつき、到達した処理での勝数を照合する。

この検査で速かった候補だけが、期限付きの実表示試験に進む。表示したフレームの中で対象処理に届いた入力・配置を照合し、同じ仕事量の3回を1組にする。21組のp95で改善があり、フレーム予算を超えた回数も増えない場合に採用する。比較に十分な操作がないとき、差がばらつき内のとき、または20秒の期限に達したときは現行版を維持する。保管済み文書、編集中の行、端末の履歴は同じ所有者が保持する。保存される時刻の単位は試し描きがカウンタの tick、実表示の p95 が µs。
