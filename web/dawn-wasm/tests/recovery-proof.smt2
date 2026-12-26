; OrchestratorOS partial recovery. Run z3 recovery-proof.smt2.
; Expected 9 unsat, 3 sat. The three SAT cases show limits of the guarantee.
; The proof concerns the contract below, not a translation of JS or Rust.
;
; 任意の状態 x, 操作集合 A, 決定的な遷移と観測を考える。拒否、効果、
; 未確認も観測に含める。x ~ y を「許したすべての有限な後続操作列で
; 観測列が一致」とする。空列の現在観測を含める。一手目を分離すれば
; x ~ y は同じ一手の結果と同値な次状態を与える。逆も列長の帰納法で成立。
;
; 故障 F で残る関数 E_F から全履歴を意味的に復旧できる必要十分条件は
; E_F(x)=E_F(y) => x ~ y。必要性は同じ入力からの復号が同一になるため。
; 十分性は各像に共通の同値類を割り当てる。実装にはその類に属する
; 実行可能で権限を守る状態を構成できることが別途必要。任意のサービス
; 数や操作の種類を固定しない。任意の反復には各復旧後も条件を再要求する。
; 旧世代の物理 PID や停止時間を観測に含めれば一般に同値ではない。
;
; 有限の状態集合で K を ~ の類の数とする。任意の異なる類の対ごとに
; 区別する後続列を一つ選ぶと、有限個の列 W で ~ を判定できる。
; 各列の観測が同じかを判定する 0/1 テンソルを x,y の二つの添字で
; つなぎ、全因子を掛けると M[x,y]=[x~y]。各添字の状態の同値類を
; 指す 0/1 行列を P とすると M=P Pᵀ。各類の代表を一つずつ選ぶと
; 単位小行列 I_K、従って任意の体で rank M=K。保持値 m 通りを
; 通る分解では rank M ≤ m。類そのものを残せば達成できるので、
; 副情報なしの固定長の最小情報量は ceil(log2 K) ビット。全体を
; 符号化する下限であり、既に生存する入力欄の追加コピー量ではない。
;
; 一緒に失われる実行単位と再接続不能な依存を A⊆C ⇒ b∈C の形の
; 規則で表す。A は空でもよい。複製元全滅時のみの連鎖も表現できる。
; 再接続可能な起動依存は含めない。F から規則を適用して閉じた C は
; 最小の再起動集合。F を含む任意の閉集合 B について C₀=F⊆B。
; A⊆Cᵢ⊆B なら b∈B。以下の義務1,9で各追加後も包含が続く。
; 有限集合では高々 |V|-|F| 回の追加で停止。規則がすべて
; 満たされた時点で C 自身が閉じているから一意の最小。非負の加算費用
; で最小、全費用が正なら一意。起動順は別のグラフのトポロジカル順。
; 再接続中は公開を凍結する。任意のサイクルに対する起動成功は仮定しない。
; 「b か c を任意に選ぶ」という選択では閉集合の共通部分が許容されず
; 最小集合が存在しないことがある。最後の反例に示す。
;
; 本文は生存する入力欄の版 t の値 D(t)。受理した編集だけが t を進める。
; 復旧は入力欄を書き換えず、複製した時点 s の全文を送る。復旧中の編集も
; 同じ関数列へ直列化する。現行の世代、文書、保存版、権限、全文を検査し、
; s=t のときだけ公開する。s<t なら再サンプル。入力が止まり、復旧の
; 資源、保存版と応答に問題がなく、期限内なら終了する。連続故障、無限の
; 入力、外部効果の結果不明に対する進行は保証しない。未確認の外部効果は
; 自動再送せず、確認済み成功と同じ結果が得られるとも仮定しない。
; Dawn での全文照合は有効な文書（本文の UTF-8 長 ≤ 6144 バイト）。
; 超過分は editor-only と明記し、同じ入力欄だけに保持する。
(set-logic ALL)
(declare-sort Node 0)
(declare-fun required (Node Node) Bool)
(declare-fun member (Node) Bool)
(declare-fun closed (Node) Bool)
(declare-const a Node)
(declare-const b Node)
(declare-const v Node)
; 1. One growth step stays inside any closed candidate, at any vertex v.
(push)
(assert (forall ((i Node)) (=> (member i) (closed i))))
(assert (forall ((i Node) (j Node)) (=> (and (closed i) (required i j)) (closed j))))
(assert (and (member a) (required a b)))
(assert (and (or (member v) (= b v)) (not (closed v))))
(check-sat)
(pop)
; 2. A single conserved summary class cannot decode unequal observations.
(declare-sort State 0)
(declare-sort Summary 0)
(declare-sort Word 0)
(declare-fun keep (State) Summary)
(declare-fun rebuild (Summary) State)
(declare-fun observe (State Word) Int)
(declare-const x State)
(declare-const y State)
(declare-const w Word)
(push)
(assert (= (keep x) (keep y)))
(assert (= (observe (rebuild (keep x)) w) (observe x w)))
(assert (= (observe (rebuild (keep y)) w) (observe y w)))
(assert (distinct (observe x w) (observe y w)))
(check-sat)
(pop)
; 3. Any summary-preserving replacement composed with any next operation
; preserves the next abstract state, under the refinement assumption.
(declare-sort Op 0)
(declare-fun next (State Op) State)
(declare-fun step (Summary Op) Summary)
(declare-const op Op)
(push)
(assert (= (keep x) (keep y)))
(assert (forall ((s State) (o Op)) (= (keep (next s o)) (step (keep s) o))))
(assert (distinct (keep (next x op)) (keep (next y op))))
(check-sat)
(pop)
; 4. Repetition: insert another successful recovery between arbitrary words.
(declare-const z State)
(push)
(assert (= (observe x w) (observe y w)))
(assert (= (observe y w) (observe z w)))
(assert (distinct (observe x w) (observe z w)))
(check-sat)
(pop)
; 5. Compare-and-publish when concurrent inputs may extend the draft.
(declare-sort Text 0)
(declare-fun draft (Int) Text)
(declare-const snapshot Int)
(declare-const current Int)
(declare-const echoed Text)
(push)
(assert (= echoed (draft snapshot)))
(assert (= current snapshot))
(assert (distinct echoed (draft current)))
(check-sat)
(pop)
; 6. Neither a stale worker nor an earlier request can consume a new wait.
(declare-const livePid Int)
(declare-const sender Int)
(declare-const pending Int)
(declare-const ticket Int)
(declare-const consumed Bool)
(define-fun accept () Bool (and (not consumed) (= sender livePid) (= pending ticket)))
(push)
(assert accept)
(assert (or consumed (distinct sender livePid) (distinct pending ticket)))
(check-sat)
(pop)
; 7. One arbitrary edit, even a destructive user edit, extends the same history.
(declare-fun edit (Text Op) Text)
(push)
(assert (= echoed (draft current)))
(assert (distinct (edit echoed op) (edit (draft current) op)))
(check-sat)
(pop)
; 8. Indistinguishable committed / uncommitted writes: no fixed retry
; decision gives exactly one external effect in both histories.
(declare-const retry Bool)
(push)
(assert (= (+ 0 (ite retry 1 0)) 1))
(assert (= (+ 1 (ite retry 1 0)) 1))
(check-sat)
(pop)
; 9. General premise, including all replicas gone, possibly empty.
(declare-fun premise (Node) Bool)
(push)
(assert (forall ((i Node)) (=> (member i) (closed i))))
(assert (forall ((i Node)) (=> (premise i) (member i))))
(assert (=> (forall ((i Node)) (=> (premise i) (closed i))) (closed b)))
(assert (and (or (member v) (= b v)) (not (closed v))))
(check-sat)
(pop)
; 10-11. Counterexamples if the survivor separates neither future results
; nor a newer editor revision. Both should be SAT.
(push)
(assert (= (keep x) (keep y)))
(assert (distinct (observe x w) (observe y w)))
(check-sat)
(pop)
(push)
(assert (< snapshot current))
(assert (= echoed (draft snapshot)))
(assert (distinct echoed (draft current)))
(check-sat)
(pop)
; 12. Two valid repair sets have an invalid intersection when one
; of two alternatives must be selected; there need be no least set.
(declare-const leftB Bool)
(declare-const leftC Bool)
(declare-const rightB Bool)
(declare-const rightC Bool)
(assert (and (or leftB leftC) (or rightB rightC)))
(assert (not (or (and leftB rightB) (and leftC rightC))))
(check-sat)
