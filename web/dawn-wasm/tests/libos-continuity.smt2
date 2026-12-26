; z3 web/dawn-wasm/tests/libos-continuity.smt2
; Each theorem checks SAT for its premises, then UNSAT for a violation.
; Each counterexample should be SAT. An unknown result fails the test.
;
; Finite closed histories, arbitrary participant and edge sorts. A record
; denotes the whole logical state at one commit, including shared objects,
; execution positions and pending messages. Inputs include scheduling
; choices, time and randomness when relevant. Code and semantics are fixed.
; A successful decoder requires fresh grants. Recovery never issues stored
; effects. The latest committed head survives every modeled crash.
; These are proof obligations for the protocol, not a model of IndexedDB.
(set-logic ALL)

(declare-sort Component 0)
(declare-sort Value 0)
(define-sort State () (Array Component Value))
(declare-sort Event 0)
(declare-sort Word 0)
(declare-sort Record 0)
(declare-fun observe (State Word) Int)
(declare-fun decode (Record) State)
(declare-fun advance (State Event) State)
(declare-const a State)
(declare-const b State)
(declare-const ra Record)
(declare-const rb Record)
(declare-const w Word)
(declare-const e Event)
(declare-const i Component)

(echo "theorem 1 / necessary information")
; Two histories indistinguishable to the decoder must agree at every
; continuation w if the decoder is correct for both.
(push)
(assert (= ra rb))
(assert (= (observe (decode ra) w) (observe a w)))
(assert (= (observe (decode rb) w) (observe b w)))
(check-sat)
(assert (distinct (observe a w) (observe b w)))
(check-sat)
(pop)

(echo "theorem 2 / one replay step at an arbitrary component")
; Base case is verified reconstruction of the initial logical projection.
; Extensional equality includes queues and shared state. Repeating this
; induction step preserves observations through every finite continuation.
(push)
(assert (forall ((j Component)) (= (select a j) (select (decode ra) j))))
(check-sat)
(assert (or (distinct (observe a w) (observe (decode ra) w))
            (distinct (select (advance a e) i)
                      (select (advance (decode ra) e) i))))
(check-sat)
(pop)

(declare-sort Edge 0)
(define-sort Stream () (Seq Int))
(define-sort Channels () (Array Edge Stream))
(declare-const sent Channels)
(declare-const consumed Channels)
(declare-const pending Channels)
(declare-const source Edge)
(declare-const target Edge)
(declare-const edge Edge)
(declare-const front Int)
(declare-const output Int)
(declare-const tail Stream)
(define-fun append-one ((c Channels) (k Edge) (x Int)) Channels
  (store c k (seq.++ (select c k) (seq.unit x))))
(define-fun consumed-next () Channels (append-one consumed source front))
(define-fun sent-next () Channels (append-one sent target output))
(define-fun pending-next () Channels
  (append-one (store pending source tail) target output))

(echo "theorem 3 / consume and forward including a self-loop")
; sent = consumed ++ pending. Base case has three empty sequences.
; The arbitrary edge may be the input, output, both, or neither.
(push)
(assert (= (select sent edge)
           (seq.++ (select consumed edge) (select pending edge))))
(assert (= (select pending source) (seq.++ (seq.unit front) tail)))
(check-sat)
(assert (distinct (select sent-next edge)
                  (seq.++ (select consumed-next edge) (select pending-next edge))))
(check-sat)
(pop)

; The generation is a nonreusable logical commit position. A writer must
; also have a valid grant at commit. 'durable' selects the crash boundary.
(declare-datatype Head ((head (generation Int) (payload State))))
(declare-const base Head)
(declare-const expect Int)
(declare-const granted Bool)
(declare-const durable Bool)
(declare-const delivered Bool)
(declare-const seen Int)
(define-fun cas ((old Head) (expected Int) (candidate State)
                 (authorized Bool) (complete Bool)) Head
  (ite (and authorized complete (= (generation old) expected))
       (head (+ 1 (generation old)) candidate) old))
(define-fun updated () Head (cas base expect a granted durable))
(define-fun accepted () Bool (> (generation updated) (generation base)))
(define-fun observed-position () Int (ite delivered (generation updated) seen))

(echo "theorem 4 / arbitrary crash and receipt prefix")
; A crash can occur before commit, after commit before the reply, or
; after the reply. Every acknowledged prefix is covered by the head.
(push)
(assert (and (<= 0 seen) (<= seen (generation base))))
(assert (=> delivered accepted))
(check-sat)
(assert (or (< (generation updated) observed-position)
            (< (generation updated) (generation base))
            (> (generation updated) (+ 1 (generation base)))
            (and delivered (or (not durable) (not granted)
                               (distinct expect (generation base))))
            (distinct (select (payload updated) i)
                      (select (ite accepted a (payload base)) i))))
(check-sat)
(pop)

(echo "theorem 5 / two contenders with a common predecessor")
; Either order of atomic execution is represented by choosing the first
; writer. A failed first writer does not block a successful second one.
(define-fun rival () Head (cas updated expect b true true))
(push)
(assert (= expect (generation base)))
(check-sat)
(assert (or (distinct (generation rival) (+ 1 expect))
            (distinct (payload rival) (ite accepted a b))))
(check-sat)
(pop)

(echo "theorem 6 / save or discard returning to identical content")
; The same head contents can recur. Keeping the new generation even on a
; discard prevents a delayed proposal from reinstating an obsolete draft.
(define-fun changed () Head (cas base (generation base) a true true))
(define-fun discarded () Head
  (cas changed (generation changed) (payload base) true true))
(push)
(assert (distinct a (payload base)))
(check-sat)
(assert (or (distinct (payload discarded) (payload base))
            (distinct (generation discarded) (+ 2 (generation base)))
            (distinct (cas discarded (generation base) a true true) discarded)))
(check-sat)
(pop)

(echo "theorem 7 / repeat crash before publication")
; Partial reconstruction takes place off to the side. An interruption
; cannot change the surviving head. No grant, or a missing participant,
; prevents publication even when the record is otherwise valid.
(declare-const checked (Array Component Bool))
(declare-const interrupted Bool)
(declare-const scratch State)
(define-fun publish () Bool
  (and (not interrupted) granted (forall ((j Component)) (select checked j))))
; Each checked field agrees with the durable record. Unchecked fields
; may contain anything. After an interruption a new attempt reads only
; the durable state. Compare the next observation in either case.
(define-fun recovered () State (ite publish scratch (payload updated)))
(push)
(assert (forall ((j Component))
  (=> (select checked j) (= (select scratch j) (select (payload updated) j)))))
(check-sat)
(assert (or (distinct (observe recovered w) (observe (payload updated) w))
            (and publish (or interrupted (not granted) (not (select checked i))))))
(check-sat)
(pop)

(echo "counterexample 1 / one lost bit")
(push)
(assert (= ra rb))
(assert (distinct (observe a w) (observe b w)))
(check-sat)
(pop)

(echo "counterexample 2 / queue length alone hides the next reply")
(push)
(assert (distinct front output))
(assert (= (seq.len (seq.unit front)) (seq.len (seq.unit output))))
(assert (distinct (seq.nth (seq.unit front) 0) (seq.nth (seq.unit output) 0)))
(check-sat)
(pop)

(echo "counterexample 3 / separate commit loses the forwarded message")
; The outgoing edge was empty. The sent log advances but the queue
; update disappears in a crash between the two separate writes.
(push)
(assert (distinct source target))
(assert (= (select pending target) (as seq.empty Stream)))
(assert (= (select sent target) (select consumed target)))
(assert (distinct (select sent-next target)
                  (seq.++ (select consumed-next target) (select pending target))))
(check-sat)
(pop)

(echo "counterexample 4 / premature receipt")
(push)
(assert (= expect (generation base)))
(assert (and granted delivered (not durable)))
(assert (< (generation updated) (+ 1 expect)))
(check-sat)
(pop)

(echo "counterexample 5 / comparing only contents allows ABA")
(push)
(assert (distinct a (payload base)))
(assert (and (= (payload discarded) (payload base))
             (distinct (generation discarded) (generation base))))
(assert (distinct (ite (= (payload discarded) (payload base)) a (payload discarded))
                  (payload discarded)))
(check-sat)
(pop)
