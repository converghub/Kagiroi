---
doc_id: ARCH-ASIS-OBSERVABILITY
type: architecture
status: active
owner:
  - diagnostics
  - runtime
  - abi
  - kernel
version: 2026-07
source_of_truth: docs
applies_to:
  - abi/src/log.rs
  - abi/src/syscall.rs
  - kernel/src/log/arch/**
  - libraryOS/linux_compat/src/api.rs
  - libraryOS/displayos/src/orchestrator/spawn.rs
  - libraryOS/orchestratoros/src/spawn_server/**
  - libraryOS/diagnosticsos/src/**
  - tools/mcp_bridge/src/**
related_tests:
  - abi/src/log.rs
  - libraryOS/displayos/src/orchestrator/spawn.rs
  - libraryOS/orchestratoros/src/spawn_server/**
  - xtask/src/cmd/doc_governance.rs
supersedes:
  - docs/architecture/as-is/runtime_io.md
  - docs/runtime_io.md
validated_at:
  commit: 6a2e384412fc60f99152e0ed21b4876e41e6e82e
  ci_job: manual-docs-runtime-io-bulk-migration-2026-03-12
replaced_by: null
generated_from: null
---
# Observability / Logging Contract
最終更新: 2026-07-11 (JST)

## 0. この文書の目的と位置づけ
- 旧統合文書 `runtime_io.md` の Logging Contract を、現行の current canonical へ分離した文書である。
- RemoteOps の control/observe plane は [docs/architecture/as-is/remote_ops.md](remote_ops.md)、runtime の協調点は [docs/architecture/as-is/runtime.md](runtime.md) を参照する。

## 1. TL;DR
- 人間向け stream と機械向け record を分離し、wire-level contract を固定する。
- `serial.log` は人間向け ASCII 診断ストリーム、stdout ring は可変長 record、`[STORAGELOG]` は key=value 契約を持つ。
- acceptance の一次情報は same-run KLog2、Contract VM verdict、digest-bound typed receipt とする。serial/text の一致・不一致は product / live / release verdict を変更しない。

## 2. serial.log の診断ストリーム契約
- 行終端は LF、`CRLF` 混入時は host 側で `\r` を除去して扱ってよい。
- 原則 ASCII と `\n` / `\r` / `\t` のみを許可する。
- UEFI / OVMF 由来の ANSI escape sequence は host 側ツールで除去してよい。
- SLOG ヘッダなどのバイナリは serial.log に露出しない。
- host 側 sanitize が必要な場合でも、source `serial.log` / `serial.fifo-*.log` を in-place に改変してはならない。`xtask` は `*.sanitized` sidecar を生成して diagnostic observation にだけ使う。
- 切り詰め時は可能なら `...[TRUNCATED]` のようなマーカーを付け、dropped と区別する。

## 3. `[STORAGELOG]` 契約
- 1 行 1 イベントの key=value 形式を採用する。
- prefix は `[STORAGELOG]`、`component` と `event` は必須。
- key は ASCII の `[a-zA-Z0-9_]+` を推奨する。
- value は token value または quoted value を許可し、consumer は両方を受理する。
- 解釈不能な `key=value` は捨てずに `raw` として保持してよい。

## 4. SLOG 契約
- stdout ring は canonical wire V2 の 24-byte atomic header と `len: u32 little-endian + payload` の可変長 record を運ぶ。旧 20-byte header / wire V1 の dual-read は行わない。
- producer は `prod`、consumer は `cons` だけを書き、record-header 1 個分の reserved gap で empty/full を一意にする。1 record の commit は `prod` の Release publication で不可分になり、consumer は Acquire 後だけ payload を読む。
- `payload` が `abi::slog::MAGIC` (`SLOG`) で始まり既知 version を持つ場合のみ SLOG として解釈する。
- consumer は canonical ABI helper で capacity、cursor、最大 2048-byte payload、complete wire length を厳格検証する。未知 facility や破損 record では生バイナリを端末へ流さず、明示的な drop policy がない限り `cons` を進めない。

## 5. dropped / truncated の定義
- dropped は「生成されたはずの record が観測できない」状態を指す。
- truncated は「1 行 / 1 record が途中で切り詰められた」状態であり、dropped とは別物として扱う。

## 6. serial/text 診断境界
- `xtask verify-serial` は移行調査用の generic text observation に限る。出力 artifact は必ず `role=diagnostic_fallback`、`acceptance_eligible=false`、`release_proof=false` を持ち、全 pattern が観測されても non-zero で終了する。
- `Welcome to Kagiroi OS!`、`[DISPLAYOS]`、`[GUI]`、`[SCHED]`、`[FS]` 等の文字列は診断 hint であり、必須 acceptance pattern ではない。
- runtime / IPC / DisplayOS の closure は、対象 contract の structured event、same-run identity、artifact digest、sequence/completeness、loss/invalidation を Contract VM で検証して閉じる。

## 7. 互換性方針
- serial.log は人間向けを優先し、内部ヘッダや生バイナリを露出しない。
- stdout ring は機械向け canonical wire V2 だけを受理する。software maturity 確定前は旧 ring wire との互換 shim、dual-read、暗黙 fallback を追加しない。
- `[STORAGELOG]` は後方互換パースを維持しつつ、producer 側 quoted value を段階導入する。

## 8. Diagnostics timeline 相関フィールド
- `query.timeline.pull` / `query.causal.explain` の timeline entry は `trace_id` を標準相関フィールドとして返す。
- detail 付き応答では `seq` と `service` を優先して返し、delta entry では `resource` も併記できる。
- 永続化 schema は `v=2` が現行で、`trace_id` 欠落は fail-closed で decode reject する。
- 旧 `v=1` 行は loader 互換で読めるが、相関情報は `trace_id=0` 扱いの legacy entry として扱う。

## 9. Strict LogSink lifecycle
- strict LogSink は既定 sink ではなく、libOS が scoped capability を明示登録した経路だけで使う。単なる numeric sink id は strict bind で拒否する。
- capability は owner pid と generation に束縛し、owner exit で retire する。retire 済み generation の再利用、owner 不一致、改ざん token は fail-closed で拒否する。
- register/write は exact process/address-space pin、全 user range の MappingLease、page-table custody を operation 全体で保持する。physical page base の process-global cacheや custody 外での再利用は行わない。
- guarded spawn は strict bind 後に child を生成し、spawn 完了後に serial sink へ明示的に restore する。restore 失敗時は route を poison し、成功応答を返さない。
- Kernel が所有するのは sink resource の protection、capability authenticity、owner/generation freshness、resource multiplexing に限る。GuestCommand の policy、spawn/restore state machine、証跡 transport、acceptance 判定は libOS / service / `xtask` 側に置く。
- capability token / MAC は KLog2、serial、structured receipt、host artifact のいずれにも出力しない。
