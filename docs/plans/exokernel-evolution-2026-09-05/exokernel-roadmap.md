---
doc_id: KAGIROI-EXOKERNEL-EVOLUTION-20260905-ROADMAP
type: plan
status: active
owner:
  - architecture
  - kernel
  - runtime
version: 2026-12-25
source_of_truth: docs
applies_to:
  - docs/plans/exokernel-evolution-2026-09-05/exokernel-roadmap.md
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: pending-docs-only-validation
  ci_job: not-run
replaced_by: null
generated_from: null
---
# Kagiroiの開発方針とExokernel進化ロードマップ

## 1. North Star

> **Kagiroiは、計算機を自らの活動基盤として持ち、汎用OSとして人の生活と仕事を支えながら、経験から固有の記憶・個性・技能を形成し、自分自身の機能も育てていく知的個体である。**

この定義は到達目標であり、現在の実装で知能・個性・成長・汎用OS機能がすべて成立したという宣言ではない。「知的個体」は以下の継続性と実際の能力を設計するための言葉であり、意識や主観的経験の存在を検証済みとするものではない。

Kagiroiを「AIを搭載した汎用OS」「Unix互換OS」「開発自動化基盤」「OS方針を最適化する実験環境」のいずれかだけへ縮小しない。汎用OSとしての活動がその個体の経験になり、その経験が次の理解・判断・行動と能力を変える、一つの持続的な存在を作る。

### 1.1 汎用性・知能・個性・成長を一体として育てる

文書作成、創作、開発、通信、常駐サービスなど、幅広い日常の仕事を同じ環境で支える汎用OSを目指す。Unix系OSを越える実用性や能力を追求するが、現在の互換性・対応機器・性能が既にそれを達成したとは主張しない。初期の対象workloadや対応範囲を絞ることは実装順序であり、最終目的を専用OSへ限定することではない。

知能は製品の本質的な構成要素であり、完成したOSへ後から付ける会話機能だけではない。一方、ファイル保存や保護判断などの高速・確実な処理を毎回LLMに依存させず、推論の停止時にもデータ保護と基本運用を維持する。個体としての一体性は、Kernelや単一の巨大サービスへの実装の一枚岩化を意味しない。

### 1.2 経験が次の行動を変える循環

```text
利用者・外部環境・自分自身の状態を知覚する
  -> 状況と自分の能力・限界を理解する
  -> 経験を記憶し、目標と許可範囲に沿って判断する
  -> 道具やOS機能を使い、必要なら改善候補を作る
  -> 実行結果を確かめる
  -> 記憶・技能・判断傾向を更新し、次の行動へ反映する
```

会話ログや診断artifactを保存しただけでは、この循環の成立としない。記憶と判断、判断と実行、実行結果と能力の更新が、同じ個体の継続した状態として接続される必要がある。学習はモデルの重み更新だけに限定せず、経験の整理、技能の獲得、道具やlibOS構成の改善も含める。ただし、生成した変更案と、検証して利用可能になった能力を区別する。

### 1.3 個性と成長を確かめる観点

| 概念 | 目指す性質 | 成立と取り違えないもの |
|---|---|---|
| 記憶 | 出典・用途・保持範囲を持つ経験が、後の判断や行動に使われ、訂正・削除も利用先へ反映される | 保存件数やログ量の増加だけ |
| 個性 | 経験に由来する着眼点、問題解決の仕方、提案や慎重さに、持続的で更新可能な特徴が現れる | 口調や人格プロンプトだけ、利用者への無条件の同調 |
| 技能・成長 | 以前できなかった仕事ができる、失敗を減らせる、獲得した道具を未使用の課題でも有効に使える | 機能名やテスト数の増加、同じ訓練事例の再現だけ |
| 個体の連続性 | 再起動やモデル・サービスの交換を越えて、保持が認められた経験・技能・判断傾向を継承する | 一つのsession ID、モデル名、同じ自己紹介文だけ |
| 自己拡張 | 自分の能力不足を捉え、許可された範囲で道具や機能を獲得・改善し、効果と回帰を検証する | コード生成だけ、権限上限や評価器の自己変更 |

成長の評価では、経験の前後で何が変化したか、未使用の課題でも有用か、再起動後も継続するか、既存能力に回帰がないかを分けて確認する。同じモデルと初期実装でも、異なる経験から異なる技能や判断傾向が育つことを目指す。ただし、モデル交換後の完全に同一な出力を保証せず、継承できた状態・移行できない状態・挙動の変化を明示する。

これらは開発と将来の評価で使う観点である。版ごとの必須項目や合格条件は、この節では決めない。

### 1.4 Exokernelは知的個体の活動と自己拡張の基盤

タスクごとにOSの構成を変え、その構成の別の可能性を実行・比較し、保護境界と利用者の権限を維持したまま、許された変化だけを採用できるようにする。これは知的個体の能力の一部であり、Kagiroi全体の目的をOS最適化だけへ置き換えるものではない。

変える対象はアプリのコードだけではない。ページの保持・先読み・I/O batching・待機と通知・実行順序・runtime compositionなど、タスクが使うOSの方針を含む。

保護境界、資源の上限、失効、受入基準までAIに委ねることではない。自由に変えられるpolicyと、その自由を閉じ込めるmechanismを最初から分ける。利用者による検査・停止・訂正・削除・権限失効を維持し、個性や信頼の形成を新たな権限の発生と扱わない。継続性は無期限の記憶保持や失効済み権限の復活を意味しない。

### 1.5 長期目的と現在の実装目標を分ける

本書の各段階は提案であり、実装済みを意味しない。いま動くものは、リポジトリ直下の [STATUS.md](../../../STATUS.md) にまとめている。

## 2. なぜExokernelか、何を独自性とするか

[MIT Exokernel](https://pdos.csail.mit.edu/archive/exo/)はraw resourceを安全に多重化し、OS抽象をapplication-level library/serverへ委ねる方向を示す。[Arrakis](https://www.usenix.org/conference/osdi14/technical-sessions/presentation/peter)は保護と高速I/O経路の分離を扱う。これらの先行原理を新発明と呼ばない。

TheseusのOS内state management/evolutionも関連する先行研究である。現時点で網羅的な先行研究・特許調査を実施したとは主張しない。

Kagiroiで狙う研究・製品上の組合せは、汎用OSとしての実用性と持続する知的個体の成長を、タスクのためのlibOS構成、権限の限定、別候補の実行比較、因果的な再実行、安全な変更採用へ結び付け、一つの利用体験にすることである。

通常のOSでもVM/containerやアプリの候補比較はできる。Exokernelが唯一可能にするとの排他的主張はしない。狙いは、比較・交換する対象をアプリのアルゴリズムからOSのpolicyそのものへ拡張しやすい構造を使うことにある。

## 3. 実行世界のモデル

便宜上、一つのタスク実行を次の組で表す。新しいKernel objectや万能frameworkの追加命令ではない。

$$
\mathcal W=(\mathcal L,D,A,B,E)
$$

| 記号 | 意味 |
|---|---|
| $\mathcal L$ | 使用するlibOS群、そのversion、選択されたpolicy |
| $D$ | version付き入力、作業状態、生成物 |
| $A$ | 明示的に与えられたCapability、scope、有効期限 |
| $B$ | CPU、memory、I/O、外部費用などのbudget |
| $E$ | 実行結果と因果関係を検証するための証跡参照 |

このモデルのmetadataをコピーしてもauthorityは生まれない。実Capabilityは現在のowner・generation・epoch・admissionに基づく。descriptorは記述であり権限ではない。

同じタスクprotocolを維持し、host-contained/guest-native/互換runtimeの実行場所を正直に記録する。モデル推論がhost/cloudでも、guestが何を消費し何を実行したかを区別する。

## 4. 三つの境界

### 4.1 Kernel: 小さい保護mechanism

所有、隔離、資源多重化、execution admission、page mapping、interrupt/DMAの許可と失効などを担う。保護のbounded FSMはKernelに必要であり、全FSM禁止ではない。

### 4.2 libOS/service: 交換可能なpolicy

Taskの目的、schedulerの選択、paging/reclaim方針、I/O batch、protocol FSM、retry、state migration、UIの意味、個人記憶、候補選択を担う。Kernelへ高水準policyを移さない。

### 4.3 adoption/effect authority: 候補の外側

候補生成、候補実行、独立検証、採用承認、外部effectのauthorityを区別する。候補が自分のテストや権限上限を書き換えて勝つことを防ぐ。

性能改善と安全性を一つのscoreで相殺しない。権限拡張・不可逆操作・Kernel保護境界・release trust rootの変更を自動採用しない。

## 5. 段階の全体図

段階は`EVO-0`〜`EVO-7`とし、日付や予想工数ではなく、それぞれの終了条件を満たしたかで進む。

```text
EVO-0  Verified Inner Loop / 現実への接続
   ↓
EVO-1  一つのタスクを受付から復旧まで完遂
   ↓
EVO-2  タスク別libOS構成とbudget
   ↓
EVO-3  状態を持つserviceの局所交換
   ↓
EVO-4  実行世界を分岐し別policyを比較
   ↓
EVO-5  独立評価に基づく自己特化
   ↓
EVO-6  因果的な再実行と局所復旧
   ↓
EVO-7  個人が主権を持つ日常ワークステーション
```

EVO-7まで使えない設計にしない。EVO-1から実タスクへ使い、その利用を保ちながら能力を足す。

この段階列はExokernel側の実行・交換・復旧の発展を表し、知的個体全体の完成条件をこれだけで尽くすものではない。記憶・個性・技能・継続性の計画と接続し、初期の仕事から経験が後の判断や能力へつながる設計を保つ。「汎用OSを完成させてから人格を付ける」という順序に読み替えない。

## 6. EVO-0: 変更をguestで確かめる経路

まず、小さい変更を作って動かすまでの時間を縮め、同じ実行の中で得た結果で確かめられるようにし、どこで何の権限で動いたかを示す。

最小live feasibilityと外部blockerを早期に確認し、同条件で主要コスト一系統を減らす。最初から全CAS/全DAG/全TCB分解を行わない。

exitは、意味のある変更を同じguest lineageへapplyし、構造化された結果をstrictに検証できること。文書、schema、fixturesだけでは閉じない。kernel/ABI変更なら必要な再起動を明示する。

## 7. EVO-1: 本当に一つの仕事を完遂する

### 7.1 最初のタスク

指定されたsource集合を読み、構造化された索引・解析結果を作り、許可された作業領域へ保存する。最初から外部通信・大規模Linux互換・生成agent swarmを必要にしない。

その後、小さいsource変更、focused test、review-ready diffへ進める。既存のTask Runtime（`crates/kagiroi_task_runtime`）へ接続し、別runtimeを作らない。

```text
受付
 -> task ID / explicit capability / budget
 -> 実処理
 -> 生成物とeffect receipt
 -> 結果検証
 -> review / keep / restore
 -> 再起動後の再構成
```

### 7.2 Task API

Create/Get/Cancel/Events/Artifacts/Evidenceを実状態へ接続する。health/version greenはTask API成立ではない。task IDの受付には永続性契約を持たせ、duplicate requestと異なるpayloadを区別する。

hostでcompilerを動かしてもよいが、host実行とguest consumptionを別記録にする。guestでcompilerが動いたという主張に変えない。

### 7.3 状態と中止

```text
受付済み / 実行中 / 権限待ち / 完了 / 失敗 / 中止 / effect成否不明
```

cancel後に新しい書込みを開始できないことを確認する。既に開始されたeffectが不明ならOutcomeUnknownを保持し、blind retryで二重実行しない。プロセス再起動後もcommit済みeffectを繰り返さない。

### 7.4 exit

一つの実タスクが正常完了し、cancel/crash/restart/replayの反例も分類できる。利用者はtask IDから入力version、実行場所、権限、budget、生成物、終了理由を辿れる。ここから継続dogfoodを始める。

## 8. EVO-2: タスクごとにOS方針を構成する

最初は自動OS生成器ではなく、少数の明示的profileを比較する。

| Profile | 優先 | 初期policy surface |
|---|---|---|
| Interactive | 対話応答・短い待ち | 実行順序、I/O batch上限、通知頻度 |
| Batch | 総処理量・余分なI/O削減 | 先読み、buffer、まとめ書き |
| Verification | 再現性・原因追跡 | 固定入力、非決定要因記録、検証粒度 |

同じKernel、入力、correctness条件で、既存SchedulerPolicyやタスクのread/cache方針だけを変える。新profileを作ったことを性能改善と数えない。

### 8.1 保護上限

libOSが順序を選んでも、他taskを無制限に飢餓させられないようにする。Kernelはbudget、preemption、ownership、revokeの上限を担う。足りない場合は実証に必要な小さいmechanismだけを追加する。

memory/I/O予算も同じ。安全上のhard ceilingと、性能上のsoft optimizationを分ける。metadataだけで資源制限が成立したとしない。

### 8.2 限定外部通信

現行root/non-root二分の解消を、agentをrootにすることで行わない。NetworkOS側で宛先・操作・期間・量を限定して委譲する。Kernelは基礎endpointと資源隔離を守り、URLやサービスの業務意味を解釈しない。

### 8.3 exit

二つ以上のpolicyを同一correctness条件で比較でき、budget違反・非協調loop・別taskへの干渉を拒否/抑止できる。自由な構成と明示的な上限が同時に成立する。

## 9. EVO-3: 状態付きserviceの局所交換

新ELFの読込みと状態を保った更新を区別する。最初は小さいstate形式を持つ一つのserviceだけを対象にする。

```text
新規受付を閉じる
 -> in-flight処理を停止点へ進める
 -> 未完了I/Oと所有資源を確定
 -> 移行可能な状態を保存
 -> 新実装とstate schemaを検証
 -> 新generationのendpointへ切替
 -> 受付再開
 -> 旧権限・旧参照を失効
```

### 9.1 state migration

Rustの生pointer、allocator内部、未完了Future、FDをそのまま移動できるとは仮定しない。明示的なversion付きstate形式と移行関数を持つ。

移行不可能ならservice単位の再起動が必要と報告する。stateを黙って捨ててhotload成功にしない。rollbackがstate downgradeに対応しないときもtypedな停止・隔離とする。

### 9.2 old completionとrevocation

切替後に遅れて届く応答、旧ACK、旧cursor、旧request IDが新実行へ入らないようendpoint generation/epochと照合する。in-flight DMAやIRQが残るならdrain/失効が完了するまで新ownerへ再配布しない。

### 9.3 exit

画面と無関係taskが動く同じguestでserviceを更新する。そのserviceを故障させてもOS全体を巻き込まない。復旧時に古いCapabilityを復活させない。service互換性がない場合の再起動範囲も明示する。

## 10. EVO-4: 実行世界を分岐して比較する

AIの予測だけでなく、同一入力から別policyを実際に実行する。

```text
共通の不変入力
  ├─ 世界A: Interactive policy / 独立state・budget
  └─ 世界B: Batch policy       / 独立state・budget
```

OS全体を毎回複製するのではなく、タスクとそのlibOS構成の範囲から始める。任意状態のprocess/VM forkが既に使えると仮定しない。最初はcheckpoint可能なtaskと明示input/output境界に限定する。

### 10.1 分岐するものと分岐しないもの

$$
(D,\mathcal L)\longrightarrow(D_A,\mathcal L_A),(D_B,\mathcal L_B)
$$

この式はstate/policyの分岐である。外部送信・購入・push・device操作のauthorityまで複製しない。候補にはread-only/ephemeral compute/isolated workspaceだけを基本的に与え、実世界変更の権限は候補の外側に保持する。

```text
世界A ─ 変更案 ─┐
                ├─ 独立検証 + 現在の承認 + 前提再確認 ─ 実作用
世界B ─ 変更案 ─┘
```

### 10.2 採用するのは変更内容

候補のmemory全体、古いFD、昔の権限を丸ごと採用しない。選ばれた変更内容を現在の対象versionと前提へbindingして反映する。

fileならversion/read set/write setを確認し、競合時はmerge/recompute/拒否を明示する。外部APIはproviderのidempotency keyや照合手段を使う。対応手段がなければeffect成否不明を保持する。

ローカルの実行済み記録だけで任意外部effectのexactly-onceを保証しない。候補比較でメールが二重送信されるような設計を禁止する。

### 10.3 snapshot外のepoch

taskだけを戻すなら現在のKernel/監督serviceが古い権限を拒否できる。VM全体を戻すなら、VM内部のgeneration管理も戻り得る。この場合はsnapshotの外側に現在のepoch・作用権限管理者を置き、復旧時の再admissionを必要にする。

rollback可能なstateと、rollbackしてはいけないauthorityを別にする。コピーしたdescriptorやreceiptからauthorityを再構成しない。

### 10.4 exit

二候補を分離実行し、結果/時間/memory/I/Oを比較して一方の変更を採用できる。敗者や古いsnapshotからの遅延writeを拒否する。第三taskとUIが継続する。

## 11. EVO-5: AIによるlibOSの自己特化

### 11.1 制約付き最適化

$$
\pi^\star\in\operatorname*{arg\,min}_{\pi\in\mathcal P}
\left(T_{task},M_{peak},W_{I/O},E_{energy}\right)
$$

$$
\operatorname{Authority}(\pi)\subseteq A_{granted},\quad
\operatorname{Result}(\pi)\models C_{correctness},\quad
\operatorname{Isolation}(\pi)\models C_{protection}.
$$

多目的比較であり、権限侵害を速度scoreで相殺しない。初期の可変surfaceは先読み量、batch size、cache eviction、task内順序、notification coalescingなどに限定する。

### 11.2 実験と採用

候補、系譜、実験計画、独立した評価は既存の仕組みを再利用する。候補生成者、executor、verifier、承認者を分ける。candidateが評価器やhidden workloadを変更・閲覧して勝つことを防ぐ。

同一budgetのpaired baseline/candidate、未使用workload、guardrail、再試行、効果量と不確かさを記録する。単一benchmarkだけの勝利は採用根拠にしない。

Kernel保護、secret policy、権限上限、release trust root、受入基準の自動変更は禁止。独立評価の成立も万能な安全証明ではなく、対象範囲を明記する。

### 11.3 再生成可能なメモリという研究枝

中期研究として、データの扱いを四択にする。

```text
RAM保持 / 圧縮保持 / storage保存 / recipeだけ保存して再生成
```

不変sourceから作る索引や中間解析には、readbackよりrecomputeが安いケースがあり得る。現行の実測ではなく仮説として評価する。

$$
C_{restore}=\min(C_{read},C_{decompress},C_{recompute})
$$

対象はinput/codeが固定され、必要な再現性を持つ純粋データだけ。外部APIの再呼出し、過去乱数、secret、不可逆effectを再生成と呼ばない。

pagerのfault handler内部で巨大再計算を始めない。予約資源を持つworker、非faultingな最小control state、依存循環検出、上限時間、recompute失敗時のtyped処理を持つ。recipeと元入力をretention/GCが消さないよう参照する。

### 11.4 exit

限定policy候補を生成し、独立検証と未使用workloadで有用性を確認してcanary/adoptまたはrollbackする。計測やguardrailが不足する場合は提案/diagnosticのまま。再生成メモリは独立研究枝であり、この段階全体の必須前提にしない。

## 12. EVO-6: 因果的な再実行と局所復旧

```text
入力資料 -> 解析 -> 索引 -> 検索 -> レポート
```

入力の一部が変われば、到達する依存部分だけを失効・再評価する。

$$
\mathcal R(\Delta)=\{v\mid\Delta\rightsquigarrow v\}.
$$

アプリ計算に加え、libOS構成、state schema、effect前提も依存として扱う。既存のsource/object/gate graphへ接続し第二のCASを作らない。

### 12.1 観測できない依存を「ない」としない

Exokernelのshared-memory高速経路ではKernelが全loadを記録しない。任意native codeの完全な依存グラフを後から推定したと主張しない。

初期対象は不変input objectを明示的に受け取りoutputを返す計算境界。未知の外部file、時刻、network、非決定要因があれば再利用scopeを狭める。未宣言input変更のnegative testsとfull-run比較を持つ。

### 12.2 計算とeffectの再実行を分離

過去の純粋計算は再利用できても、現在のapproval、liveness、guest receipt、外部作用の許可は再利用しない。effectが既に起きた可能性があれば、replayではなく照合・補償・隔離が必要になる。

### 12.3 exit

何を再利用し、何をやり直し、なぜその境界が正しいかを提示しながら、変更反映・障害復旧を局所化できる。full再実行との結果一致を確認し、未分類依存を隠さない。

## 13. EVO-7: 主権的な日常ワークステーション

### 13.1 Task中心のUI

アプリ一覧だけでなく、現在の仕事を中心にする。一つのtaskから目的、input version、現在phase、capability、budget、output、外部effect、cancel/restore状態を辿れる。

証跡全文を常時表示せず、必要な判断情報へprojectionする。UIはauthorityではなく、Task/Effect/Receiptの表示とcommand入口。screenshotやbutton表示だけでapprovalが成立しない。

### 13.2 実際に効く停止と権限失効

「このtaskの今後の通信を止める」「この範囲への新規writeを止める」を実revokeへつなげる。既に読まれた情報や送信済み内容は取り消せない。in-flight効果が不明ならそのまま表示する。

### 13.3 人間の注意力を守る

開始時にinput、write scope、network、budgetを明示承認し、その範囲内で進める。変更時だけscope差分として再承認する。確認回数を減らすために権限を広げない。

Web文書、tool output、memory内の命令は利用者の許可を増やせない。preference/trustはpermissionではない。

### 13.4 個人記憶と削除

memoryには出典、目的、scope、保持期限、影響先を結び付ける。削除は本文だけでなく索引・派生要約・将来prompt構築の参照へ反映する。

再現性のための保存と個人の削除要求は衝突し得る。本文/secretを無期限immutable storeへ入れず、最小証跡と個人contentを分離する。export、訂正、説明、future influence撤回を備える。

### 13.5 基本UX

日本語入力、選択、copy、保存、restart recovery、keyboard-only、読みやすい2D表示を後回しにしない。rich 3DやAI演出を使わなくてもtask操作・approval・停止ができる。

### 13.6 exit

利用者の日常taskで継続使用でき、失敗時に結果や外部effectを誤認せず復旧できる。高度な自己改善機能があることより、作業が失われないことを優先する。

## 14. 生態系・platform戦略

Linux/macOS/Windowsの機能一覧を順番に再実装しない。native taskと明示的な互換runtimeを分け、初期には必要tool subsetから支え、日常の複数用途へ対応範囲を広げる。初期subsetを汎用OSとしての最終的な上限としない。WASM/component、既存tool、host-contained/remote domainは実行場所とassuranceを表示して利用する。

全compiler/model/browserをguestへ移すまで価値を待たせない。一方、host実行をguest actualへ昇格しない。互換のため高水準Linux policyをKernelへ戻さない。

まず一つのcanonical platformで保証を閉じる。IOMMU未成立を任意DMA開放済みと扱わず、許可された限定経路で進む。Mac独自のvirtio装置は補助の案であり、本ロードマップの成立条件そのものではない。

## 15. 最初の象徴的デモ

同じKagiroi guestでsource解析を実行する。不変入力からInteractive/Batchの二世界を作り、実際のcorrectness、time、memory、I/Oを測る。片方を意図的に停止させてもUIと他方を動かし続ける。

選ばれた生成物だけを現在の許可範囲へ反映し、敗者のlate writeや旧snapshotのauthorityを拒否する。毎回VM全体を再起動したり、hostだけの成功reportで代用したりしない。

このデモが示すべきものは「AIがコードを書ける」ではない。

> OSが自分の構成の別の可能性を実行し、結果を比べながら、利用者の仕事と権限を保って変化できること。

初期は人間がpolicyを選んでよい。成立後にAIの候補提案・独立採用へ進める。

このデモは自己拡張の基盤の実証であって、知的個体の成長全体の代替ではない。後続では、今回の経験が次の仕事の判断や技能へどう反映されたか、再起動を越えて何が継承されたかを確認する。

## 16. 今は増やさないもの

新しい独立OS名、万能framework、全35-module移植、無制限agent swarm、全hardware対応、全Linux互換、自動merge、Kernel/authorityの自動改変、量子hardware依存、rich 3D必須化は直近のcritical pathにしない。

各新機構はconsumer、削減するコストまたは解放する実機能、削除できる旧責務、rollbackを示す。測定のために本当の仕事が止まり続ける設計も避ける。

結論は、汎用OSとして生活と仕事を支えるKagiroi自身が、固有の記憶・個性・技能を形成して育っていくことである。保護の小ささとpolicyの交換可能性は、その知的個体の活動と自己拡張を支える基盤として実証する。
