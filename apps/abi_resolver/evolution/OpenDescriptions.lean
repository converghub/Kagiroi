prelude
import Init.Core
import Init.Data.Nat.Basic
import Init.RCases
import Init.NotationExtra

/- Public descriptor operations after argument decoding and authorization.
   A number identifies a slot. An opaque natural identifies an open description
   for its lifetime. State σ models a cursor and mutable status, at commit
   points; CLOEXEC belongs to the slot. A bound change has already passed
   the hard-limit check. Private companions, rollback, locking, memory
   safety, liveness, and correspondence to machine code are outside this model. -/
namespace OpenDescriptions

variable {σ α β : Type}

structure Slot where
  description : Nat
  marked : Bool

structure Table (σ : Type) where
  soft : Nat
  slot : Nat → Option Slot
  shared : Nat → σ

def put (f : Nat → α) (n : Nat) (v : α) (i : Nat) : α :=
  if i = n then v else f i

private theorem hit (f : Nat → α) (n : Nat) (v : α) : put f n v n = v :=
  if_pos rfl

private theorem miss (f : Nat → α) (n : Nat) (v : α) (i : Nat) (ne : i ≠ n) :
    put f n v i = f i := if_neg ne

/- DescriptorTable::allows_number and the public destination of a put.
   We allow arbitrary contents at an admitted destination. This also covers
   a lowest-free allocation without assuming how that number was chosen. -/
def publish (t : Table σ) (dst : Nat) (s : Slot) : Table σ :=
  if dst < t.soft then { t with slot := put t.slot dst (some s) } else t

/- dup3_mark gives none for invalid flags. copy_onto retains the captured
   description. The bound is on the destination, never on the source. -/
def duplicate (t : Table σ) (src dst : Nat) (flag : Option Bool) : Table σ :=
  match flag with
  | none => t
  | some m =>
    if src = dst then t else
    match t.slot src with
    | none => t
    | some s => publish t dst ⟨s.description, m⟩

def Admitted (t : Table σ) (src dst : Nat) (flag : Option Bool) : Prop :=
  ∃ m s, flag = some m ∧ src ≠ dst ∧ t.slot src = some s ∧ dst < t.soft

theorem rejected (t : Table σ) (src dst : Nat) (flag : Option Bool)
    (deny : ¬ Admitted t src dst flag) : duplicate t src dst flag = t := by
  cases flag with
  | none => rfl
  | some m =>
    cases Decidable.em (src = dst) with
    | inl eq => exact if_pos eq
    | inr ne =>
      rw [duplicate, if_neg ne]
      cases old : t.slot src with
      | none => rfl
      | some s => exact if_neg (fun fits => deny ⟨m, s, rfl, ne, old, fits⟩)

theorem copied (t : Table σ) (src dst : Nat) (s : Slot) (m : Bool)
    (old : t.slot src = some s) (ne : src ≠ dst) (fits : dst < t.soft) :
    let u := duplicate t src dst (some m)
    u.slot src = some s ∧ u.slot dst = some ⟨s.description, m⟩ ∧
    u.shared = t.shared ∧ (∀ i, i ≠ dst → u.slot i = t.slot i) := by
  let alias : Slot := ⟨s.description, m⟩
  have made : duplicate t src dst (some m) = { t with slot := put t.slot dst (some alias) } := by
    rw [duplicate, if_neg ne, old]
    exact if_pos fits
  rw [made]
  exact ⟨(miss t.slot dst (some alias) src ne).trans old, hit t.slot dst (some alias),
    rfl, fun i h => miss t.slot dst (some alias) i h⟩

def modifyVia (t : Table σ) (n : Nat) (f : σ → σ) : Table σ :=
  match t.slot n with
  | none => t
  | some s => { t with shared := put t.shared s.description (f (t.shared s.description)) }

def observe (t : Table σ) (n : Nat) : Option σ :=
  match t.slot n with
  | none => none
  | some s => some (t.shared s.description)

private theorem observed (t : Table σ) (n : Nat) (s : Slot) (h : t.slot n = some s) :
    observe t n = some (t.shared s.description) := by
  rw [observe, h]

/- Any committed cursor/status update via the new alias is seen via the
   original. It changes neither mark, nor another description's state. -/
theorem sharedUpdate (t : Table σ) (src dst : Nat) (s : Slot) (m : Bool)
    (old : t.slot src = some s) (ne : src ≠ dst) (fits : dst < t.soft) (f : σ → σ) :
    let u := duplicate t src dst (some m)
    let v := modifyVia u dst f
    v.slot = u.slot ∧ observe v src = some (f (t.shared s.description)) ∧
    observe v dst = some (f (t.shared s.description)) ∧
    (∀ d, d ≠ s.description → v.shared d = t.shared d) := by
  let u := duplicate t src dst (some m)
  let v := modifyVia u dst f
  rcases copied t src dst s m old ne fits with ⟨a, b, same, _⟩
  have slots : v.slot = u.slot := by
    unfold v
    rw [modifyVia, b]
  have state : v.shared = put t.shared s.description (f (t.shared s.description)) := by
    unfold v
    rw [modifyVia, b]
    change put u.shared s.description (f (u.shared s.description)) = _
    rw [same]
  have atSrc : v.slot src = some s := (congrFun slots src).trans a
  have atDst : v.slot dst = some ⟨s.description, m⟩ := (congrFun slots dst).trans b
  refine ⟨slots, ?_, ?_, ?_⟩
  · rw [observed v src s atSrc, state, hit]
  · rw [observed v dst _ atDst, state, hit]
  · intro d h
    rw [state, miss _ _ _ _ h]

def setLimit (t : Table σ) (limit : Nat) : Table σ := { t with soft := limit }

theorem lowerPreserves (t : Table σ) (limit n : Nat) (high : limit ≤ n)
    (s : Slot) : (setLimit t limit).slot n = t.slot n ∧
    publish (setLimit t limit) n s = setLimit t limit :=
  ⟨rfl, if_neg (Nat.not_lt_of_ge high)⟩

/- A successful close removes a slot; a mark-only operation edits a live
   slot but cannot turn an empty number into an open description. -/
def altered (mode : Option Bool) (entry : Option Slot) : Option Slot :=
  match entry with
  | none => none
  | some s =>
    match mode with
    | none => none
    | some m => some ⟨s.description, m⟩

def editRange (t : Table σ) (lo hi : Nat) (mode : Option Bool) : Table σ :=
  { t with slot := fun n =>
      if lo ≤ n ∧ n ≤ hi then altered mode (t.slot n) else t.slot n }

theorem markIndependent (t : Table σ) (a b d : Nat) (before after : Bool)
    (live : t.slot b = some ⟨d, before⟩) (distinct : a ≠ b) :
    let u := editRange t b b (some after)
    u.slot a = t.slot a ∧ u.slot b = some ⟨d, after⟩ ∧ u.shared = t.shared := by
  refine ⟨if_neg (fun h => distinct (Nat.le_antisymm h.2 h.1)), ?_, rfl⟩
  change (if b ≤ b ∧ b ≤ b then altered (some after) (t.slot b) else t.slot b) = _
  rw [if_pos (And.intro (Nat.le_refl b) (Nat.le_refl b)), live]
  rfl

inductive Operation (σ : Type) where
  | install (dst : Nat) (s : Slot)
  | copy (src dst : Nat) (flag : Option Bool)
  | update (n : Nat) (f : σ → σ)
  | range (lo hi : Nat) (mode : Option Bool)
  | limit (bound : Nat)

def step (t : Table σ) : Operation σ → Table σ
  | .install n s => publish t n s
  | .copy a b m => duplicate t a b m
  | .update n f => modifyVia t n f
  | .range lo hi m => editRange t lo hi m
  | .limit k => setLimit t k

/- α is any set of application labels. Only the operation is dispatched.
   For fixed normalized calls even a non-injective renaming preserves the run. -/
def run (t : Table σ) : List (α × Operation σ) → Table σ
  | [] => t
  | e :: rest => run (step t e.2) rest

def rename (label : α → β) : List (α × Operation σ) → List (β × Operation σ)
  | [] => []
  | e :: rest => (label e.1, e.2) :: rename label rest

theorem nameIndependent (t : Table σ) (ops : List (α × Operation σ)) (label : α → β) :
    run t (rename label ops) = run t ops := by
  induction ops generalizing t with
  | nil => rfl
  | cons e _ ih => exact ih (step t e.2)

/- Even when limits rise and fall, a slot at or above every limit can only
   disappear, or retain its original description. Its mark may change. -/
def identityOf : Option Slot → Option Nat
  | none => none
  | some s => some s.description

def Remains (old now : Option Slot) : Prop :=
  identityOf now = none ∨ identityOf now = identityOf old

def Above (n : Nat) : Operation σ → Prop
  | .install _ _ => True
  | .copy _ _ _ => True
  | .update _ _ => True
  | .range _ _ _ => True
  | .limit k => k ≤ n

def AlwaysAbove (n : Nat) : List (α × Operation σ) → Prop
  | [] => True
  | e :: rest => Above n e.2 ∧ AlwaysAbove n rest

def Preserves (t u : Table σ) (n : Nat) : Prop :=
  u.soft ≤ n ∧ Remains (t.slot n) (u.slot n)

private theorem stays (t : Table σ) (n : Nat) (high : t.soft ≤ n) :
    Preserves t t n := ⟨high, Or.inr rfl⟩

private theorem publishBelow (t : Table σ) (n : Nat) (high : t.soft ≤ n)
    (dst : Nat) (s : Slot) : Preserves t (publish t dst s) n := by
  cases Nat.lt_or_ge dst t.soft with
  | inl fits =>
    rw [publish, if_pos fits]
    have ne : n ≠ dst := Nat.ne_of_gt (Nat.lt_of_lt_of_le fits high)
    exact ⟨high, Or.inr (congrArg identityOf (miss t.slot dst (some s) n ne))⟩
  | inr large =>
    rw [publish, if_neg (Nat.not_lt_of_ge large)]
    exact stays t n high

private theorem editKeeps (x : Option Slot) (m : Option Bool) : Remains x (altered m x) := by
  cases x with
  | none => exact Or.inl rfl
  | some s =>
    cases m with
    | none => exact Or.inl rfl
    | some _ => exact Or.inr rfl

private theorem oneStep (t : Table σ) (n : Nat) (op : Operation σ)
    (high : t.soft ≤ n) (ok : Above n op) : Preserves t (step t op) n := by
  cases op with
  | install dst s => exact publishBelow t n high dst s
  | copy src dst flag =>
    cases flag with
    | none => exact stays t n high
    | some m =>
      change Preserves t (duplicate t src dst (some m)) n
      cases Decidable.em (src = dst) with
      | inl eq =>
        rw [duplicate, if_pos eq]
        exact stays t n high
      | inr ne =>
        rw [duplicate, if_neg ne]
        cases t.slot src with
        | none => exact stays t n high
        | some s => exact publishBelow t n high dst ⟨s.description, m⟩
  | update i f =>
    change Preserves t (modifyVia t i f) n
    unfold modifyVia
    cases t.slot i with
    | none => exact stays t n high
    | some _ => exact ⟨high, Or.inr rfl⟩
  | range lo hi m =>
    refine ⟨high, ?_⟩
    change Remains (t.slot n) (if lo ≤ n ∧ n ≤ hi then altered m (t.slot n) else t.slot n)
    cases Decidable.em (lo ≤ n ∧ n ≤ hi) with
    | inl h =>
      rw [if_pos h]
      exact editKeeps _ _
    | inr h =>
      rw [if_neg h]
      exact Or.inr rfl
  | limit k => exact ⟨ok, Or.inr rfl⟩

private theorem chain {t u v : Table σ} {n : Nat}
    (p : Preserves t u n) (q : Preserves u v n) : Preserves t v n := by
  refine ⟨q.1, ?_⟩
  rcases q.2 with gone | same
  · exact Or.inl gone
  · rcases p.2 with empty | prior
    · exact Or.inl (same.trans empty)
    · exact Or.inr (same.trans prior)

theorem boundedTrace (t : Table σ) (n : Nat) (ops : List (α × Operation σ))
    (high : t.soft ≤ n) (ok : AlwaysAbove n ops) : Preserves t (run t ops) n := by
  induction ops generalizing t with
  | nil => exact stays t n high
  | cons e _ ih =>
    have head := oneStep t n e.2 high ok.1
    exact chain head (ih (step t e.2) head.1 ok.2)

private theorem absent (entry : Option Slot) (h : identityOf entry = none) : entry = none := by
  cases entry with
  | none => rfl
  | some s => cases h

theorem neverPublished (t : Table σ) (n : Nat) (ops : List (α × Operation σ))
    (empty : t.slot n = none) (high : t.soft ≤ n) (ok : AlwaysAbove n ops) :
    (run t ops).slot n = none := by
  apply absent
  rcases (boundedTrace t n ops high ok).2 with gone | same
  · exact gone
  · exact same.trans (congrArg identityOf empty)

/- A registration is identified by the registered number AND the object.
   This is the membership rule, conditional on capacity and object lifetime.
   The model does not infer the object from a native number or prove that a
   packed key cannot collide. -/
structure Key where
  number : Nat
  description : Nat

abbrev Watches (α : Type) := Key → Option α

def record (w : Watches α) (k : Key) (data : α) (q : Key) : Option α :=
  if q.number = k.number ∧ q.description = k.description then some data else w q

def add (w : Watches α) (k : Key) (data : α) : Option (Watches α) :=
  match w k with
  | none => some (record w k data)
  | some _ => none

def Distinct (p q : Key) : Prop :=
  p.number ≠ q.number ∨ p.description ≠ q.description

private theorem registered (w : Watches α) (k : Key) (v : α) : record w k v k = some v :=
  if_pos ⟨rfl, rfl⟩

private theorem unaffected (w : Watches α) (p q : Key) (v : α) (h : Distinct p q) :
    record w q v p = w p :=
  if_neg (fun pair => Or.elim h (fun ne => ne pair.1) (fun ne => ne pair.2))

theorem separateRegistrations (w : Watches α) (p q : Key) (a b : α)
    (freeP : w p = none) (freeQ : w q = none) (diff : Distinct p q) :
    ∃ u v, add w p a = some u ∧ add u q b = some v ∧
      v p = some a ∧ v q = some b ∧ add v q b = none := by
  have rev : Distinct q p :=
    Or.elim diff (fun ne => Or.inl (fun e => ne e.symm)) (fun ne => Or.inr (fun e => ne e.symm))
  let u := record w p a
  let v := record u q b
  have unused : u q = none := (unaffected w q p a rev).trans freeQ
  have once : v q = some b := registered u q b
  refine ⟨u, v, ?_, ?_, (unaffected u p q b diff).trans (registered w p a), once, ?_⟩
  · rw [add, freeP]
  · rw [add, unused]
  · rw [add, once]

theorem aliasRegistrations (w : Watches α) (i j d : Nat) (a b : α)
    (first : w ⟨i, d⟩ = none) (second : w ⟨j, d⟩ = none) (ne : i ≠ j) :
    ∃ u v, add w ⟨i, d⟩ a = some u ∧ add u ⟨j, d⟩ b = some v ∧
      v ⟨i, d⟩ = some a ∧ v ⟨j, d⟩ = some b ∧ add v ⟨j, d⟩ b = none :=
  separateRegistrations w ⟨i, d⟩ ⟨j, d⟩ a b first second (Or.inl ne)

/- A successful, inclusive range close may retire registrations according
   to ownership and remaining aliases. Outside the range it must do nothing.
   A mark-only or rejected operation does not enter this transition. -/
def closeRange (w : Watches α) (lo hi : Nat) (retire : Key → Bool) (k : Key) : Option α :=
  if lo ≤ k.number ∧ k.number ≤ hi ∧ retire k = true then none else w k

theorem outsideRange (w : Watches α) (lo hi : Nat) (retire : Key → Bool) (k : Key)
    (outside : k.number < lo ∨ hi < k.number) : closeRange w lo hi retire k = w k :=
  if_neg (fun inside => Or.elim outside
    (fun below => Nat.not_le_of_gt below inside.1)
    (fun above => Nat.not_le_of_gt above inside.2.1))

#print axioms rejected
#print axioms copied
#print axioms sharedUpdate
#print axioms lowerPreserves
#print axioms markIndependent
#print axioms nameIndependent
#print axioms boundedTrace
#print axioms neverPublished
#print axioms separateRegistrations
#print axioms aliasRegistrations
#print axioms outsideRange
end OpenDescriptions
