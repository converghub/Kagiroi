---
doc_id: SPEC-DEV-HOTLOAD-V2
type: spec
status: active
owner:
  - abi
  - xtask
version: 2026-06
source_of_truth: docs
applies_to:
  - abi/src/dev_hotload.rs
  - xtask/src/cmd/dev_hotload.rs
related_tests:
  - abi/src/dev_hotload.rs
  - xtask/src/cmd/dev_hotload.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: local-eco-p1-service-hotload-abi-v2-host-v1
replaced_by: null
generated_from: null
---
# Dev Hotload ABI V2

Dev Hotload ABI V2 は host-side foundation です。V2 は multi-service capsule の構造、service identity、manifest binding、fail-closed validation を定義しますが、guest apply receipt が実装されるまでは release proof でも live acceptance proof でもありません。

## V1 Compatibility

V1 は互換のため維持します。

- magic は `KDH1` のままです。
- `DEV_HOTLOAD_VERSION_V1 = 1` は 1つの aarch64 service ELF を扱う compatibility path です。
- `xtask dev-hotload build --service <svc>` の単一 service path は V1 capsule を生成します。
- V1 parser / writer / freshness behavior は変更しません。
- V2 guest apply がない環境で V1 を V2 成功として扱ってはいけません。

## V2 Capsule Layout

V2 は `DEV_HOTLOAD_VERSION_V2 = 2` を使います。

Header は次を持ちます。

- `manifest_offset`
- `manifest_len`
- `manifest_sha256`
- V2 entry table の offset / length
- capsule 全体 length

Entry は次を持ちます。

- 32-byte `service_id`
- `image_kind`
- `flags`
- payload `offset`
- payload `bytes`
- `elf_sha256`

V2 capsule の順序は固定です。

1. V2 header
2. V2 entries
3. embedded manifest JSON
4. service ELF payloads

payload は entry order と同じ順序で連続していなければなりません。gap、overlap、range overflow、capsule length mismatch は fail-closed です。

## Service Identity

host registry は Cargo package metadata から service identity を作ります。

```text
service_id = sha256("kagiroi.hotload.service:" + normalized_service_name)
```

`normalized_service_name` は既存 V1 service name の canonical spelling を優先します。unknown service でも metadata 上の service name から `service_id` を作れますが、guest apply path と receipt contract が未実装なら `unsupported_hotload_service` または service-local blocker として扱います。

registry evidence は次を含みます。

- `identity_version = 2`
- `service_ids`
- service entry の `service_id`
- service entry の `service_id_source`
- package `manifest_digest`
- metadata digest
- `release_proof = false`

## Whole-Capsule Fail-Closed

V2 validator は capsule 全体を一括検証します。選択 service だけを抜き出して成功扱いにする partial acceptance は禁止です。

必須 rejection:

- unknown `service_id`
- duplicate `service_id`
- expected service set と entry count の不一致
- `manifest_sha256` mismatch
- invalid manifest range
- invalid entry range
- invalid payload sequence
- unsupported `image_kind`
- empty ELF
- bad ELF magic
- bad ELF digest

expected service set と capsule entry set が一致しない場合は `partial_multi_service_acceptance` として fail-closed します。

## Guest Receipt Boundary

V2 host capsule build は apply 成功ではありません。guest apply が実装されるまでは manifest に次を残します。

```json
{
  "host_support_only": true,
  "guest_apply_implemented": false,
  "guest_receipt_required": true,
  "blocking_posture": {
    "status": "host_support_only",
    "blocked": true,
    "blocking_reason": "guest_v2_apply_receipt_not_implemented"
  },
  "release_proof": false
}
```

release / strict acceptance に進めるには、同一 run に bind された guest-owned apply receipt が必要です。host capsule、host manifest、screenshot、serial grep、Codex self-report は acceptance eligible ではありません。

## Non-Release-Proof Posture

V2 は開発速度証跡です。`release_proof=false` を維持し、release closeout では通常の strict verifier を通します。

V2 host support を release proof に変換する条件:

- guest apply path が V2 `service_id` と embedded manifest digest を検証する
- guest receipt が same-run capsule digest / manifest digest / service set を返す
- rollback or baseline restore anchor がある
- missing receipt / wrong digest / sequence gap / unknown service が fail-closed になる
- strict release verifier が V2 receipt artifact を明示的に許可する
