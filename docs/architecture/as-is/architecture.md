---
doc_id: ARCH-ASIS-SYSTEM
type: architecture
status: active
owner:
  - kernel
  - architecture
version: 2026-03
source_of_truth: docs
applies_to:
  - kernel/src/**
  - libraryOS/**
  - xtask/src/cmd/boundary_policy.rs
related_tests:
  - xtask/src/cmd/boundary_policy.rs
supersedes:
  - docs/architecture.md
validated_at:
  commit: 298e8d6520d4b46646fb5598c74f53b02f24e7dc
  ci_job: local-source-review
replaced_by: null
generated_from: null
---
# Architecture
最終更新: 2026-12-25 (JST)

## 0. この文書の目的と位置づけ
- Kagiroi の **実装同期アーキテクチャ**と、ordinance kernel の考え方をまとめる
- 正規性: 仕様の最終参照は `docs/specs/abi.md` / `docs/specs/spawn_kex.md`。本書は **設計/構成の参照**とする
- v2 再設計の正規参照は `docs/architecture/target/architecture_v2.md`（本書は実装同期の現状記録を含む）

## 1. TL;DR
- 目標は、カーネルを保護/多重化/secure binding/visible revocation に限定し、抽象を libOS へ移譲すること。まだ届いておらず、いまカーネルにあるものは A1.6.2 に示す
- IPC 既定は shared-mem + doorbell（token bucket + TVD の二層制御）
- SPEC_HASH により憲章と生成物の一致を強制し、フォールバックは縮退/ブート失敗のみ

## 1.1 実装同期注記（As-Is）
- `abi` が定義する syscall surface は `570+` 帯の dispatch parity を揃えたが、arch ごとの ENOSYS 応答差分（意味実装 parity）は未収束。
- storage legacy syscall 群（`549/552/563/553/554`）は x86_64 / aarch64 とも ENOSYS へ統一済み。
- Linux の動作は `libraryOS/linux_libos/` と `libraryOS/linux_compat/` が決める。カーネル内の Linux 互換実装（`kernel/src/compat`）は 2026-12 に削除し、`xtask check boundary-policy` が再導入を拒否する。カーネルには、番号の受付、待機と通知、ページと capability の検査のほか、記述子の表、シグナル、プロセスの作成と終了なども残る（A1.6.2）。x86_64 は forward transport が `ENOSYS` のため、同じ対応範囲を主張しない。
- サービスから `linux_compat` への直接の依存はなくなった。各サービスは、共通部品の `kagiroi_compat_rt` を通じて間接的に使っている。
- `SpawnRequest` / import / bootstrap のうち、mainline user path（`SpawnRequestV2/V3` の user direct / OCI import / RemoteOps import）は `IntegrityPolicy::REQUIRE_HASH` 以上と explicit namespace を既定化し、runtime profile + `package_ref` を current sandbox profile manifest として扱う。残課題は bootstrap/dev-relaxed lane に残る `ALLOW_UNSIGNED` / root default の purge と、signed policy / issued session provenance の主系化である。
- `common` / `kagiroi_rt` freeze guard は source/public module と generated public-surface statement baseline、`lib.rs` facade statement まで拡張済みであり、growth は `xtask check boundary-policy` で fail-closed に監査する。

---

# Part A. Kagiroi アーキテクチャ（実装同期版）
最終更新: 2026-02-26 (JST)

## A1. 方針と役割分担
- **Exokernel原則（目標）**: カーネルは保護・secure multiplexing・secure binding・visible revocation に絞り、抽象 (FS/Net/Sched/IPC) を libOS へ押し上げる。いまの差は A1.6.2 に示す。
- **IPC既定**: kernel-managed queue ではなく *shared memory + doorbell* を基本とし、カーネル側 token bucket で **上限柵**、ユーザ空間 TVD Flow Governor で **整形**する二層制御を前提とする（移行中）。
- **資源ID/Capability**: `resID` 32bit + HMAC 付き Capability。所有は ResTable、名前空間は V1 (FS/NET/PID) まで実装済み。

### A1.1 名称: **ordinance kernel（条例核）**
- 意味: 憲章による統治を示し、ポリシ生成・合成・最適化をユーザ空間に分離し、カーネルは検査と裁可（commit）を行う、という目指す構図に合う。
- 以後、本カーネル様式は ordinance kernel の名称で統一する。

### A1.2 GPU Fast Path (Exokernel-only)
- 目標は **GPU制御のユーザ空間化 + 完全ゼロコピー + カーネル排除**。
- 目標では、カーネルは **IOMMU/DMA の許可・cap 発行・secure binding** を担い、GPU submit のホットパスには入らない。
- 描画は userland GPU driver が ring + doorbell で直接指示し、**scanout はゼロコピー**で接続する。
- 同期は fence/timeline をユーザ空間で扱い、カーネルは権限境界のみを保証する。

### A1.4 不変条件（Invariants）
- doorbell は kernel token bucket の rate/burst 上限を超えて IRQ を発火しない。tokens 枯渇時も ring 書込みは許可し、refill 時に **1 回だけ** coalesce 通知する（通知喪失と起床嵐を同時に回避）。
- 未バインド principal/PID は **権限ゼロ**（unbound namespace）で動作し、root へ自動昇格しない。
- lease は deadline 以内に `Active → Revoking → Revoked` に到達し、失効後の cap は必ず拒否される。
- SPEC_HASH が一致しない生成物は本番では適用しない（縮退かブート失敗のみ）。
- `commit(tx, cert)` は単一裁可点として導入済みだが、current v0 は `docs/specs/abi.md` の通り MapTx 中心で、aarch64 は dispatch 配線済みでも未実装応答を含む。汎用 `constitution_hash` / CapGraph / IOMMU / EventTx / StorageCommit witness を必須化する proof-carrying lane は target であり、current と混同しない。
- BOOTCHK は ring 汚染 / DMA 不整合を **早期に fail-closed** し、最小十分の診断情報を serial に残す。serial は原因調査用で、acceptance は structured fault/invalidation receipt で閉じる。

### A1.5 暫定経路と終了条件
- Namespace root fallback（`create_env cfg=NULL → root`）: **廃止済み**。未バインド PID は unbound namespace へ拘束する（P1.5-2）。
- Kernel-managed storage IPC queue 互換経路: **削除済み**（x86_64 / aarch64 とも legacy storage syscall は ENOSYS）。Storage RPC は shared-mem queue 一本化。
- Spec→Codegen 未生成時フォールバック: 開発時のみ許容。本番では SPEC_HASH 不一致/未生成を検出し Degraded かブート失敗に遷移する。SPEC_HASH fail-closed（P0.5-6）と静的表フォールバック撤廃は完了。

### A1.6 Linux personality の移行ポリシー
- `kernel-build` 単体の AArch64 は Linux の低番号のシステムコールを受け付けない。x86_64 は read、write、mmap など9つの番号に簡単な処理を持つだけで（`kernel/src/arch/x86_64/syscall/table.rs`）、アプリケーションの呼び出しを libOS へ渡す経路はない。AArch64 の通常のゲスト構築は `include-linux-compat` を指定する。この構成と専用の画像診断では、`kernel/src/arch/aarch64/syscall/trap_entry.rs` が呼び出し元を確認し、アプリケーションに登録された libOS へ制御を渡す。再発行された呼び出しや未転送の呼び出しは `kernel/src/proc/resident_call.rs` が受け付ける。
- 専用の exokernel-only レーンは `kernel-linux-personality-disabled` でビルドする。
- OrchestratorOS は保護されたハンドオフで LinuxCompat の PID を検証し、bind の成功後に ACK を送る。ACK の消費とカーネルの生存 PID の照合を経て、準備完了を公開する。DisplayOS の明示的な bind 設定には `#@linux_forward.bind` と `#@linux_forward.pid` を使える。
- `SYS_EXO_LINUX_FWD_CFG` は読み取り専用の `GET_PID` だけを受け付ける。生存中の登録 PID を返し、未登録なら 0 を返す。観測用の `LinuxForwardStateV1` は利用側が組み立てる。
- 運用原則として、Linux 互換の新規高水準抽象（例: 高級 FS/Net/IPC 意味論）は kernel に追加しない。
- `0.3.0` / `0.7.0` の host-generated verify harness と retained serial bundle は historical closeout 記録に限定する。現行コマンド、support surface、acceptance evidence として再利用しない。
- 旧 DisplayOS compatibility image generator と、それを有効化していた三つの serial scenario alias は削除済みである。alias、serial marker、host stdout、QEMU survival を structured proof へ昇格しない。
- 旧 `linux-compat-crash` text marker lane は acceptance から除外する。サービスの復旧は、失効と復旧を示す同一 run の構造化 receipt で検証する。
- 目標は、カーネルに保護、分離、資源の多重化だけを残し、Linux の意味論をすべてカーネルの外へ置くことである。プロセスのライフサイクルの受け渡しは `docs/plans/linux-process-lifecycle-transport-v1.md` の `execution_lifecycle.v1` で行い、OrchestratorOS と LinuxCompat の両側で本番の経路につながっている。
- ECK-S3 の `LINUX_PERSONALITY_BURNDOWN_V1` は移設先を定める。`libraryOS/linux_libos/src/image/` が epoll、eventfd、ppoll の動作を決める。Kernel は `kernel/src/sched/futex_operation.rs` で futex の待機と起床を、`kernel/src/memory/descriptor_mapping.rs` で mmap の権限と裏付けを確認する。番号ごとの分担は [Linux personality の実装状況](../target/linux_personality_v2.md#41-eck-s3-semantic-owner-contract) に記録する。`xtask check boundary-policy` は旧モジュールの再導入を拒否する。
- inotify は、ファイルの変更を実行する LinuxCompat が監視の表を持ち（`libraryOS/linux_compat/src/server/watch.rs`）、変更が成功した直後に、監視しているプログラムへ出来事を送る。プログラムの inotify の番号は、カーネルのチャネルの片方の端である。待機、`poll`、`epoll`、`dup`、`fork` はチャネルの仕組みをそのまま使い、ディレクトリの読み直しはしない。変更したプログラムの側から知らせる方法は、見る権限のないファイルの名前が漏れるので採らなかった。カーネルと ABI には手を入れていない。両者の取り決めは `libraryOS/linux_libos/src/watch.rs` にある。
- `epoll` のエッジは libOS が決める。カーネルのチャネルは、届いた回数を数えない。そのため libOS は、項目ごとに知っている未読のバイト数を覚え、実際の数と違えば新しいデータが届いたとみなす。ネットワークのソケットは、NetworkOS がベルで変化を知らせる。
- FIFO は、LinuxCompat が名前と権限だけを持ち、開く権限を確かめたプログラムにだけ、その節点の秘密（推測できない16バイト）を返す。開いたプログラムどうしは、カーネルの名前の表でその秘密を鍵にして会い、データはチャネルで直接渡す。ファイルとしての名前を持つ UNIX ソケットも、同じ作りである。名前の表は鍵を比べるだけで権限を見ないので、鍵を知っていることが、つなぐ権利になる。鍵の始まりだけを尋ねる問い合わせには、秘密がすべて入る長さ（17バイト）が要る。専用のワークスペースを持つプログラムは自分の表を、それ以外のプログラムは UNIX ソケットと同じ共有の表を使う。

### A1.6.1 Exokernel 境界（非交渉）
- **Kernel に余計な機能を新しく足さない**。Kagiroi は Exokernel として、kernel を `保護/分離/資源多重化/最小機構` に絞ることを目指す。いまある例外は A1.6.2 に示す。
- Wayland/DBus 等のプロトコル解釈、再試行方針、`blocked_reason` の詳細分類、UI 都合の状態機械は libOS 側責務とする。
- kernel へ一時的に互換処理を置く場合も「橋渡し + fail-closed」までに限定し、恒久責務へ昇格させない。

### A1.6.2 いまカーネルにあるもの

保護、分離、資源の多重化だけにするのは目標で、いまのカーネルにはそれ以外の処理も入っている。`kernel/src` を調べて、残っているものをまとめた。
大きさは約33万行である。`kernel/src` の `.rs` の全行を数えた値で、x86_64 と AArch64 の両方、試験、コメント、空行を含む。

最後の列は今後の扱いを示す。「残す」は、保護、分離、多重化の仕組みとして A1 と [runtime.md](runtime.md) の 5.1 節がカーネルの役目にしているものと、カーネルに置く理由を `xtask/support/boundary-policy/release_budgets.yaml` の `ownership_reviews` に記録したもの。「移す」は、外へ移すと文書で決めたもの。「未定」は、まだ決めていないものである。

| もの | 場所（`kernel/src/` から） | カーネルにある理由 | 今後 |
| --- | --- | --- | --- |
| メモリの割り当て、ページ表、写像の貸し出し | `memory/`、`arch/*/paging*` | 物理メモリと写像の持ち主を守る | 残す |
| capability と資源の表 | `cap/table.rs`、`cap/res_table.rs`、`cap/lease.rs` | 権限の検査と取り消しの正本になる | 残す |
| IOMMU の制御と virtio-IOMMU の操作 | `iommu/`、`cap/iommu_control.rs` | 装置が読み書きできる範囲を決める。保護として認める条件はまだ満たしていない（[STATUS.md](../../../STATUS.md)） | 残す |
| PCI の列挙、割り込みコントローラー、タイマー、CPU の起動 | `arch/*/pci*.rs`、`arch/aarch64/gic*.rs`、`arch/x86_64/apic/` | 装置と CPU を分け合う土台になる | 残す |
| CPU の切り替えと待機、時間の予約 | `sched/`（`waitset.rs`、`reservation.rs` など） | 実行中の処理を止め、起こすのは特権が要る | 残す |
| 既定のスケジューリング | `sched/config.rs`、`sched/arch/` | 各 CPU の待ち行列から、到着順に3 tick ずつ動かす。順番を libOS が決める呼び出し（`SYS_SCHED_SET_NEXT`）は、x86_64 でも AArch64 でも `ENOSYS` を返す | 移す（[ロードマップの 4.2](../../plans/exokernel-evolution-2026-09-05/exokernel-roadmap.md)。時期は未定） |
| 記述子の表、チャネルとベル | `proc/descriptor_*.rs`、`ipc/` | 別のプロセスの資源を番号で触れないようにする。eventfd や epoll の動きは libOS が決める | 残す |
| シグナルの配送 | `proc/task_signals.rs`、`proc/signal_target_core.rs`、`proc/event_upcall.rs` | 実行中のタスクを中断し、レジスタを保存する。シグナルの意味は libOS が決める | 残す |
| futex の待機と起床 | `sched/futex_operation.rs`、`sched/futex_queue.rs` | アドレスの確認と待機の登録を、すき間なく行う（[分担の表](../target/linux_personality_v2.md#41-eck-s3-semantic-owner-contract)） | 残す |
| プロセスとスレッドの作成、実行内容の入れ替え、終了、親への通知 | `proc/clone_child.rs`、`proc/own_image_custody.rs`、`proc/thread_exit.rs`、`proc/child_completion.rs`、`sched/execution_*.rs` | アドレス空間と資源を、作成と終了のたびに確実に渡し、回収する | 残す |
| Linux の番号の受付 | `arch/aarch64/syscall/trap_entry.rs`、`proc/resident_call.rs`、`proc/svc_redirect.rs` | 呼び出し元を確かめて libOS へ渡す。x86_64 には、read や mmap など9つの番号の簡単な処理がある（`arch/x86_64/syscall/table.rs`） | AArch64 は残す。x86_64 の9つは未定 |
| システムコールの絞り込み | `cap/call_filter*.rs`、`proc/call_filter_active.rs`、`proc/filter_program_*.rs`、`proc/call_judgment.rs` | seccomp の形式（classic BPF）の規則を解釈して呼び出しを止める。絞られる側のプロセスの中には置けない | 残す |
| PID の名前空間 | `proc/pid_domain*.rs` | 別の名前空間のプロセスを見えなくする | 残す |
| ユーザーの名前空間、UID と GID、作業ディレクトリの制限 | `cap/user_domain.rs`、`cap/user_id_map.rs`、`cap/credential*.rs`、`proc/directory_context.rs` | タスクの権限を、本人が書き換えられないように持つ | `credential_custody.rs` は残す。ほかは未定 |
| ファイルと通信の名前空間 | `namespace/` | プロセスごとに見える範囲を分ける | 残す（A3） |
| 起動用のファイルの一覧と読み出し | `storage/boot_*.rs`、`storage/name_walk.rs`、`storage/read_*.rs` | 保存のサービスが動く前に、起動イメージの中のファイルを名前で開く。パスのたどり方とシンボリックリンクの処理を含む | 開く処理と表示の処理（`boot_open.rs`、`boot_view_runtime.rs`）は残す。ほかは未定 |
| ファイルの範囲ロック | `storage/byte_range_lock.rs` | 複数のプロセスの間でロックの持ち主を決める | 未定 |
| 作業フォルダと秘密の入力の受け渡し | `storage/workspace_*.rs`、`storage/private_input.rs`、`storage/service_file.rs` | 相手のサービスの世代と権限を確かめて渡す | `workspace_runtime.rs` は残す。ほかは未定 |
| 保存と通信の共有リング | `storage/queue.rs`、`ipc/network_transport.rs`、`ipc/socket_lending.rs` | サービスと利用側のメモリを結び付け、通知を届ける | 未定 |
| メモリ量などの上限 | `memory/data_ceiling.rs` | 本人が上限を越えられないようにする | 残す |
| 乱数 | `arch/aarch64/entropy.rs` | ファームウェアから受け取った種を持つ | 未定 |
| 電源を切る、再起動する | `arch/aarch64/machine_power*.rs` | 特権が要る命令を出す。切る判断はしない | 未定 |
| USB（xHCI）のキーボード、マウス、タブレット | `arch/aarch64/usb_xhci.rs` | 装置を libOS に安全に任せるには IOMMU の保護が要り、まだ使えない | 移す（[IOMMU の計画](../../plans/iommu-endpoint-domain-authority-v2.md)。libOS のドライバーができたら消す） |
| PS/2 のキーボードとマウス | `drivers/arch/x86_64/` | x86_64 の入力を起動の早い時期から受け取る | 未定 |
| FIDO のセキュリティキー | `arch/aarch64/fido_*.rs` | QEMU の専用の装置を使う構成だけで動く。鍵を使う相手と装置の世代を結び付ける。応答の形は libOS が作る | `fido_device.rs` は残す。ほかは未定 |
| シリアル、画面への文字の表示、ログ、停止の記録 | `drivers/`、`log/`、`stop/`、`bootchk.rs` | サービスが動かないときに原因を伝える。停止理由の細かい分類は、DiagnosticsOS とホスト側の道具で行う | 未定 |
| x86_64 の ELF の読み込みと、診断用のシェル | `arch/x86_64/usermode/`、`shell/` | 最初のプログラムを起動する | 未定 |
| 最初のサービスの起動イメージ | `proc/initial_image.rs`、`proc/bootinfo_seal.rs`、`protected_endpoint*` | libOS がまだない時点で、最初の権限を渡す | 残す（[SpawnRequest / KEX](../../specs/spawn_kex.md)） |
| 起動したままカーネルのコードを替える処理 | `arch/aarch64/live_*.rs`、`dev_hotload.rs` | 開発用の設定（`aarch64-live-kernel` など）でだけ組み込む。標準の構成には入らない | 未定 |

`xtask check boundary-policy` は、`ownership_reviews` に書いた理由と回帰試験をソースと照合する。表の「残す」も、いまの分担の説明であり、ABI の固定を約束しない。

### A1.7 2026 再設計プログラム（追補）
- 2026-02 の再設計は、`docs/plans/roadmap.md` の設計の原則に沿って段階的に進める。
- 中核方針は以下の 4 点に固定する。
  - R1: ABI 単一化（`abi` crate を wire truth とし、`Capability/ResId` 重複定義を撤廃）
  - R2: Runtime 共通基盤化（syscall/waitset/ring/status/telemetry を収束）
  - R3: personality 完全 user-space 化（LinuxForward 実運用を先行）
  - R4: IPC/観測規格化（shared-mem + doorbell + WaitSet + trace_id）
- 現在の状態はリポジトリ直下の [STATUS.md](../../../STATUS.md) に記録する。

## A2. 現行スタック
- **Kernel**: UEFI boot, GDT/IDT/TSS/IST, LAPIC/TSC tick, `SYS_EXO_*`/`SYS_SCHED_*`/`SYS_STORAGE_*`。
- **LibOS**: DisplayOS (UI/シェル/Storage bootstrap), StorageOS (transport bootstrap / IPC queue-DMA / swap backend CAS / recovery scanner), ioOS (sched/fb/kbd/pfault), OrchestratorOS (state machine/gate/cap manager), MemoryOS (pager/swap/reclaim; v0 は **共通 libOS ライブラリとして同一プロセスで利用**し、将来は独立サービス化) を中心に構成。
- **RootFS**: CowFS（Journal + CoW）。Tmpfs は LogFS（RAM）を継続利用。
- **Observed services**: DiagnosticsOS 設計は Runtime 系ドキュメントへ統合（テレメトリ/ProcStats 集約）。

### A2.1 GDT/STAR（x86_64）移管内容
- **GDT 構成（per‑CPU）**: kernel code → kernel data → user data → user code → TSS の順で登録。
- **TSS/スタック**: DOUBLE_FAULT 用 IST[0] を 5 ページで確保。privilege stack 0 は 8 ページの kernel stack に設定。
- **セグメント初期化**: CS=kernel code, DS=kernel data（init 時に設定）。
- **STAR 設定**: `kernel_cs = 0x08` を使用し、`STAR[63:48] = (user_cs - 16)`、`STAR[47:32] = kernel_cs`。
  - `sysretq` 時に `CS = ((STAR >> 48) + 16)`、`SS = ((STAR >> 48) + 8)` となる前提で、**user_data → user_code の順**に GDT を配置する。
- **LSTAR**: `syscall_entry` の仮想アドレスを設定。
- **FMASK**: bits 16..21 をマスクし、IF は維持（syscall 中の割り込みを許可）。

## A3. 分離と保護
- Namespace V1 + Namespace ACL（KXPS→gen→kernel）を実装。複数バージョンは今後。Namespace binding が無い PID は unbound（権限ゼロ）にフォールバック。

## A4. 現行の制約と未実装
製品として何が動くかは、リポジトリ直下の [STATUS.md](../../../STATUS.md) にまとめている。ここには構造に関わる制約だけを書く。

- 人が使う AArch64 のデスクトップ起動では、PCI の装置を virtio-IOMMU の下に置く（`docs/architecture/as-is/ui_display.md`）。IOMMU の有効化を一般の契約として受け入れる条件は `docs/plans/iommu-endpoint-domain-authority-v2.md` に定めており、まだ満たしていない。x86_64 は対象外である。
- 通知の頻度制限（EventTx）は、自分のプロセスを対象とする場合だけ使える。
- `commit(tx, cert)` が扱うのはページの割り当て（MapTx）だけである。
- 起動処理と開発用の経路には、名前空間の既定値と署名の検査を緩めた設定が残る。
- ストレージの要求は x86_64、AArch64 とも共有メモリのキューで送る。以前のシステムコールは `ENOSYS` を返す。

## A5. 参照
- ABI 詳細: `docs/specs/abi.md`
- 起動境界（Domain/SpawnRequest/KEX）: `docs/specs/spawn_kex.md`
- Orchestrator: `docs/architecture/as-is/orchestrator.md`
- Spec→合成→生成: `docs/specs/spec_codegen.md`
- Runtime/非ブロッキング/スケジューラ: `docs/architecture/as-is/runtime.md`
- Network IPC / TVD flow: `docs/architecture/as-is/network_ipc.md`
- Logging / Observability: `docs/architecture/as-is/observability.md`
- RemoteOps / MCP bridge: `docs/architecture/as-is/remote_ops.md`
- UI 系: `docs/architecture/as-is/ui_display.md`
- 将来の計画: `docs/plans/README.md`

---

# Part B. ordinance kernel と Exokernel の比較・再定義
最終更新: 2025-12-12 (JST)

## B1. 名称
- **ordinance kernel（条例核）**  
  - 憲章による統治を示し、特権状態遷移の裁可をカーネルに残し、政策決定・合成・最適化をユーザ空間に分離する構図に合致。

## B2. 比較表
### B2.1 技術的比較

| 観点 | Exokernel | ordinance kernel（提案） |
| --- | --- | --- |
| 目的 | 抽象を固定せず物理資源を安全に公開し LibOS に最適化余地を与える | 物理資源公開に加え、特権遷移を **証憑付きトランザクション**として裁可し、憲章を運用で更新可能にする |
| カーネルAPI中核 | 低レベル資源操作（ページ/CPU/IRQ等） | `commit(tx, cert)` を中心に畳み込み：tx=操作列, cert=検査可能証憑 |
| ポリシの位置 | 抽象はユーザ空間だが許可/禁止規則はカーネル設計に埋まりがち | 許可/禁止もユーザ空間（憲章/KXPS＋合成器）へ寄せ、カーネルは検査器に徹する |
| 構成生成 | 主に人手設計 | Spec→KIR-X→合成(CEGIS)→Codegen を標準工程化 |
| IPC 既定 | 実装依存 | kernel queue を避け、shared-mem + rate-limited doorbell を既定に据える |
| 剥奪 | visible revocation を議論 | lease + deadline upcall を ABI 化し、typestate で剥奪応答を強制 |
| DMA/IOMMU | 歴史的に前提外 | IOMMU を必須とし「許可 pool 以外 DMA 不可」を憲章に組み込む |
| 起動・回復 | 運用層は限定的 | OrchestratorOS が起動順/フェンス/回復を状態機械で運用しログ検証 |
| 再現性 | 実装依存 | 生成物 (gen/*) と SPEC_HASH で憲章一致を強制（フォールバックは縮退のみ許容） |

### B2.2 思想的比較

| 観点 | Exokernel | ordinance kernel |
| --- | --- | --- |
| 「自由」 | 抽象を自由に作れる | 憲章を差し替え可能。自由は「証憑提出」と引き換え |
| 信頼 | カーネル実装に依存 | 判断を減らし、カーネルは検査のみ。決定は外部（憲章/合成器） |
| 中心軸 | 抽象 vs 物理資源の境界 | 憲章→合成→生成→証跡を核とし、OSを「統治機構」として扱う |
| AI との整合 | 前提外 | AI は憲章 diff/tx 案を提案、最終裁可は検査器（ordinance kernel）が担保 |

### B2.3 イメージ的比較

| 観点 | Exokernel | ordinance kernel |
| --- | --- | --- |
| たとえ | 資源を露出させる骨格 | 裁可印を押す官吏（検査し通れば commit） |
| 比喩 | なし | なし |

## B3. 論文調再定義（要約）
**題目（案）**: ordinance kernel：証憑付きトランザクション裁可による「憲章統治」OSアーキテクチャ  
**Abstract 要旨**: Exokernel を拡張し、特権遷移を `commit(tx, cert)` で裁可する検査器カーネルを提案。憲章 (KXPS) を合成器が CEGIS で解き、生成物をカーネルが検査・適用する。Orchestrator 状態機械、shared-mem+doorbell、cap(resID+HMAC) を備える Kagiroi を基盤として、IOMMU/lease/doorbell rate-limit/pt_commit を ABI に落とし込む。

## B4. ordinance kernel モデル（検査付き commit）
`commit(σ, tx, cert)` は cert を検査して許可なら状態を σ→σ' に更新。探索/最適化はユーザ空間（憲章/合成器/AI）が担い、カーネルは決定手続きなしの検査に縮退する。  
証憑は高階証明ではなく **witness** とし、PT 更新 / IOMMU map / doorbell rate-limit / cap 配布で局所検査可能に設計する。

### B4.1 憲章バインディング (constitution binding)
- 憲章 \(\mathcal{C}\) は KXPS→KIR-X→合成→Codegen で得る裁可基準そのもの。  
- cert.header に `constitution_hash` を含め、どの憲章の下で作られた tx かを固定。  
- tx_hash は改ざん検出、kind は witness 種別（PT/IOMMU/Event/CapGraph）。  
- 既存の resID+HMAC capability 文化と整合する「ハッシュで結ぶ」運用。

### B4.2 トランザクションの統一形
\[
\textsf{commit}(\sigma, tx, cert)=
\begin{cases}
\sigma' & \text{if } \textsf{verify}_{\mathcal C}(\sigma, tx, cert)=\top\\
\sigma  & \text{otherwise}
\end{cases}
\]
cert は推論を含まない witness。カーネルは verify だけ、探索は外部（神託層）。

### B4.3 証憑ワイヤ形式（最小形）
```
Header { u32 ver, u32 kind, u8 constitution_hash[32], u8 tx_hash[32] } // SHA-256
WitnessLength { u32 nbytes }
WitnessBytes[..]
(optional) AuditorSig[..]   // 監査用。安全性は verify() に依存
```

## B5. Four canonical witnesses & verifiers

### B5.1 PT Commit (MapTx)
- tx: Map/Unmap の列（vaddr 昇順・非重複を witness で保証）。  
- witness: 整列/非重複証明、perm 上界、(任意) TLB flush 範囲。  
- verify: FrameCap 所有/Quota、perm 上界、ユーザ領域、重複なし → O(k)。  
- TCB: cap_lookup + pte_encode + range check。  
- 反例: {index, reason}（FRAME_NOT_OWNED / PERM_ESCALATION / OVERLAP / OUT_OF_RANGE）。

### B5.2 IOMMU Mapping (IommuTx)
- tx: exact endpoint/domain binding capabilityに束縛した Map(iova_range, dma_frame_cap, perms) の列。
- witness: endpoint/domain/binding authority、DMA page capability、IOVA整列/非重複、activation epoch。
- verify: exact binding、resource incarnation、範囲/権限上界、非重複を検査し、effect outcomeを `Committed / RejectedBeforeEffect / OutcomeUnknown` で閉じる。
- 反例: BAD_BINDING / NO_AUTHORITY / IOVA_OVERLAP / PERM_ESCALATION / OUTCOME_UNKNOWN。

### B5.3 Doorbell (EventTx, rate-limited)
- tx: CreateEvent{rate, burst, target}, Bind{event, channel}。  
- witness: rate/burst の整数化、target 識別。  
- verify: rate/burst が憲章上限以下、target が許可範囲 → O(1)。  
- 反例: RATE_TOO_HIGH / TARGET_FORBIDDEN。

### B5.4 Capability Distribution (CapGraphTx)
- tx: Grant/Revoke 差分列（起動・回復で主に発生）。  
- witness (小規模向け): forbid ごとの forward-closed set \(R_S\)（到達不能性証拠）。  
- verify: 影響辺 E を構築し、閉包性と \(R_S\cap T=\varnothing\) を検査 → O(|E|·m)。  
- 反例: TARGET_REACHED(t), CLOSURE_VIOLATION(u→v) を返し、CEGIS の blocking clause に直結。

## B6. Kagiroi での適用
- 既存: shared-mem+doorbell 既定、cap(resID+HMAC)、KXPS→KIR-X→CEGIS→Codegen、Orchestrator 状態機械。  
- 追加済み（v0）: EventTx（doorbell token bucket: `exo_event_*`）、Lease（deadline upcall+typestate: `exo_lease_*`）。旧raw `iommu_map/unmap` V1はauthority境界不備のためretire済み。
- 追加するもの: SPEC_HASH 強制、commit ログ (tx-id/cert-hash/constitution-hash/result)。

## B7. 今後の設計タスク（抜粋）
- canonical tx の段階導入順（効果×実装容易性）: **EventTx（doorbell token bucket）→ MapTx（pt_commit）→ endpoint-bound IommuTx V2 → CapGraphTx（権限伝播検査）**。
- IOMMU V2はKernelにpolicyを持ち込まず、libOSが選んだendpoint/domainをexact capabilityとtyped outcomeで機械的に制約する。
- lease/typestate は v0 実装済み（tick deadline + poll/ack）。次は pt_commit/commit/Influence へ接続し「完全回収」まで持ち上げる。  
- SPEC_HASH で憲章と生成物の一致を強制し、危険フォールバックを縮退のみに限定。  
- Orchestrator と Runtime のログを共通 trace/gate/cap epoch で結合。  
- HUD を資源/lease/doorbell/gate の可視化に振り切る。
