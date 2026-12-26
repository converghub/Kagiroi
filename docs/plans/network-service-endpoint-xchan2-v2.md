---
doc_id: PLAN-NETWORK-SERVICE-ENDPOINT-XCHAN2-V2-2026-07-20
type: plan
title: Network service endpoint / XChan2 socket channel V2
status: planned
owner:
  - architecture
  - orchestratoros
  - networkos
  - linux-compat
  - proof
version: 2026-07-20
source_of_truth: docs/goal.md
applies_to:
  - libraryOS/networkos/**
  - libraryOS/linux_compat/src/net/socket/**
  - libraryOS/orchestratoros/**
  - apps/codex_app_server/**
  - apps/net_socket_v1_demo/**
  - abi/src/net.rs
related_tests:
  - libraryOS/linux_compat/src/net/socket/**
  - libraryOS/networkos/src/**
supersedes:
  - net_socket_v1 fixed-slot transport
validated_at:
  commit: pending-network-service-endpoint-xchan2-v2
  ci_job: local-build-flight-broker
replaced_by: null
release_proof: false
acceptance_eligible: false
---

# Network service endpoint / XChan2 socket channel V2

## Objective

固定`slot_index`、固定UVA、複数producerが共有するwritable ring、PIDからのservice推測を
廃止し、OrchestratorOSが明示委譲するgeneration付きNetworkOS endpointとbounded XChan2
socket channelだけをproduction経路にする。Kagiroiは成熟前であるため、V1 parser、dual
publish、固定slot fallback、暗黙mapped-page fallbackを残さない。

## Boundary

- KernelはXChan2 page/doorbell protection、capability検証、resource multiplexing、wait wakeup
  のminimal mechanismだけを所有する。socket、DNS、TCP、retry、namespace policyを解釈しない。
- OrchestratorOSは`service_instance_id`、endpoint generation、producer identity、request/response
  channel capability、revocation epochを一つのmove-only leaseとしてtarget BootInfoへ投影する。
- NetworkOSはsocket FSM、DNS/TCP/UDP/QUIC policy、device queue、backpressureを所有する。
- client libOS/appは投影されたexact endpointだけをconsumeし、slot番号やservice PIDを選ばない。

## Canonical contracts

### `network.service_endpoint.v2`

```text
NetworkServiceEndpointLeaseV2 {
  service_instance_id,
  endpoint_generation,
  holder_execution_identity,
  request_endpoint_authority,
  response_endpoint_authority,
  revocation_epoch
}
```

同じholder/generationへ一度だけbindできる。stale generation、別holder、revoked lease、重複
bindはring mutation前に拒否する。endpoint identityはPIDやBootInfo配列位置ではない。

### `network.socket_channel.v2`

producerごとに独立したbounded XChan2 request/response channelを持つ。requestはchannel
generation、nonzero sequence、socket generation、network namespace authority、operation、
payload capability/range、completion tokenを持つ。responseは同じrequest identity、result、
written range、NetworkOS consumer cursorへbindする。

RemoteOps/control planeをbulk socket payload transportに使わない。ring full、credit不足、
sequence gap、duplicate、reorder、wrong socket generation、consumer resetはstructured
invalidationと`complete=false` receiptで閉じる。timeout、scheduler nudge、serial markerで
completionを作らない。

## Atomic cutover

1. ABIと`libos_common::xchan2`上にV2 endpoint/channel schema、move-only lease、negative corpusを
   実装する。V1はこの段階でもacceptance-ineligibleのままとする。
2. OrchestratorOSがtargetごとに独立endpointを発行し、BootInfoへexact leaseだけを投影する。
3. NetworkOSとLinuxCompatへV2 request/response FSMを実装し、same-run bind/send/recv/closeを
   structured KLog2/Contract VM artifactで閉じる。
4. `codex_app_server`、official Codex CLI、DisplayOS、demoの全callerをV2へ一斉移行する。
   `V1_SLOT_INDEX`、fixed req/resp UVA、`init_client_v1_from_bootinfo` callerを0にする。
5. 同じcommitで`net_socket_v1` transport、fixed slot BootInfo fields、V1 doorbell/header/cache、
   V1-only demo、implicit/assuming-mapped adaptersを削除する。ABI番号がある場合は再利用せず
   ENOSYS tombstoneとする。
6. boundary-policyでV1 symbols/callers/fixed slot constants/dual parserの復活をfail-closedにする。

新旧を同時に成功扱いする期間は設けない。V2 substrate不足はtyped blockedであり、V1へ
fallbackしない。

## Required tests

- exact holder/generation/namespace/payload capabilityでbind、UDP往復、DNS/TCP requestが完了する。
- missing/wrong/revoked authority、stale socket、wrong operation/sequence/digest/laneをmutation-zero拒否。
- duplicate producer、shared writable page、sequence gap/reorder、ring full、credit loss、resetを
  typed invalidationへ閉じる。
- NetworkOS device notify failure、device reset、endpoint revoke、client exitの各authorityが
  独立してrollback/quarantineされる。
- V1 symbol/caller/fixed slot/assuming-mapped pathはproductionで0。diagnostic textはacceptanceを
  変更できない。
- Codex product messagingはfresh backend responseとsame-run request/response artifactが揃うまで
  falseを維持する。

## Completion

V2 guest一次証跡、negative corpus、V1 caller 0、V1 implementation deletion、両arch build、
boundary-policy、Codex same-run fresh backend responseが同じrevisionへbindされた時だけcomplete。
host UDP health、serial text、screen、transport ready、Codex self-reportはproofではない。
