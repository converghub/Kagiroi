prelude
import Init.Core
import Init.RCases
import Init.NotationExtra

/- A slot identifies one resource by kind, name and pinned content for the
   lifetime of a trial. A different version occupies a different slot. Each
   round supplies an allowlist and the requests inferred from ENOENT in that
   round. This model concerns selection after matching. It assumes neither
   complete observations nor successful execution of any program. It does
   not establish correspondence with OS state or implementation code. -/
namespace Demand
/- Read exactly the low n bits. Use only kernel reduction of arithmetic
   on natural numbers, so the concrete certificates also close without
   propositional extensionality. The encoder supplies 32-bit chunks. -/
def common : Nat → Nat → Nat → Nat
  | 0, _, _ => 0
  | n+1, a, b => (a % 2) * (b % 2) + 2 * common n (a / 2) (b / 2)

def eitherWord (a b : Nat) : Nat := a + b - common 32 a b

structure Chunk where
  old : Nat
  allowed : Nat
  requested : Nat
  result : Nat
  added : Nat

def checkAll (ok : Chunk → Bool) : List Chunk → Bool
  | [] => true
  | c :: rest => ok c && checkAll ok rest

/- The outer and inner lists are both bounded in depth. Keep the
   concrete proof reducible even when every offer slot is populated. -/
def checkBatches (ok : Chunk → Bool) : List (List Chunk) → Bool
  | [] => true
  | cs :: rest => checkAll ok cs && checkBatches ok rest

def selected (c : Chunk) : Bool :=
  eitherWord c.old (common 32 c.allowed c.requested) == c.result

def permitted (c : Chunk) : Bool :=
  common 32 c.result c.allowed == c.result

def additions (c : Chunk) : Bool :=
  eitherWord c.old c.added == c.result && common 32 c.old c.added == 0

variable {Slot Other : Type}

structure Round (Slot : Type) where
  allowed : Slot → Prop
  missing : Slot → Prop

def step (active : Slot → Prop) (r : Round Slot) (x : Slot) : Prop :=
  active x ∨ (r.allowed x ∧ r.missing x)

theorem keep {active : Slot → Prop} (r : Round Slot) {x : Slot}
    (old : active x) : step active r x :=
  Or.inl old

theorem add (active : Slot → Prop) {r : Round Slot} {x : Slot}
    (permit : r.allowed x) (need : r.missing x) : step active r x :=
  Or.inr ⟨permit, need⟩

theorem newSlot {active : Slot → Prop} {r : Round Slot} {x : Slot}
    (fresh : ¬ active x) (selected : step active r x) : r.allowed x ∧ r.missing x :=
  Or.elim selected (fun old => False.elim (fresh old)) (fun h => h)

theorem denied {active : Slot → Prop} {r : Round Slot} {x : Slot}
    (fresh : ¬ active x) (no : ¬ r.allowed x) : ¬ step active r x :=
  fun h => no (newSlot fresh h).1

theorem unrequested {active : Slot → Prop} {r : Round Slot} {x : Slot}
    (fresh : ¬ active x) (no : ¬ r.missing x) : ¬ step active r x :=
  fun h => no (newSlot fresh h).2

/- The least extension containing every authorized request. -/
theorem least (active target : Slot → Prop) (r : Round Slot)
    (retains : ∀ x, active x → target x)
    (covers : ∀ x, r.allowed x → r.missing x → target x) :
    ∀ x, step active r x → target x :=
  fun x h => Or.elim h (retains x) (fun both => covers x both.1 both.2)

theorem idempotent (active : Slot → Prop) (r : Round Slot) (x : Slot) :
    step (step active r) r x ↔ step active r x :=
  ⟨fun h => Or.elim h (fun prior => prior) (fun both => Or.inr both), keep r⟩

def run (active : Slot → Prop) : List (Round Slot) → Slot → Prop
  | [] => active
  | r :: rest => run (step active r) rest

inductive Appears (r : Round Slot) : List (Round Slot) → Prop where
  | here {rest : List (Round Slot)} : Appears r (r :: rest)
  | later {s : Round Slot} {rest : List (Round Slot)} : Appears r rest → Appears r (s :: rest)

/- One common round witnesses both facts, even when permission changes. -/
def Joint (rows : List (Round Slot)) (x : Slot) : Prop :=
  ∃ r, Appears r rows ∧ r.allowed x ∧ r.missing x

private theorem jointCons (r : Round Slot) (rest : List (Round Slot)) (x : Slot) :
    Joint (r :: rest) x ↔ (r.allowed x ∧ r.missing x) ∨ Joint rest x := by
  constructor
  · intro h
    rcases h with ⟨s, seen, ok⟩
    cases seen with
    | here => exact Or.inl ok
    | later previous => exact Or.inr ⟨s, previous, ok⟩
  · intro h
    cases h with
    | inl ok => exact ⟨r, .here, ok⟩
    | inr previous =>
      rcases previous with ⟨s, seen, ok⟩
      exact ⟨s, .later seen, ok⟩

theorem runExact (active : Slot → Prop) (rows : List (Round Slot)) (x : Slot) :
    run active rows x ↔ active x ∨ Joint rows x := by
  induction rows generalizing active with
  | nil =>
    constructor
    · exact fun h => Or.inl h
    · intro h
      cases h with
      | inl old => exact old
      | inr other =>
        rcases other with ⟨_, seen, _⟩
        cases seen
  | cons r rest ih =>
    have tail := ih (step active r)
    have seen := jointCons r rest x
    constructor
    · intro h
      cases tail.mp h with
      | inl first =>
        exact Or.elim first (fun old => Or.inl old)
          (fun both => Or.inr (seen.mpr (Or.inl both)))
      | inr later => exact Or.inr (seen.mpr (Or.inr later))
    · intro h
      apply tail.mpr
      cases h with
      | inl old => exact Or.inl (Or.inl old)
      | inr hit =>
        exact Or.elim (seen.mp hit) (fun both => Or.inl (Or.inr both))
          (fun later => Or.inr later)

theorem keepAll {active : Slot → Prop} (rows : List (Round Slot)) {x : Slot}
    (old : active x) : run active rows x :=
  (runExact active rows x).mpr (Or.inl old)

theorem origin {active : Slot → Prop} {rows : List (Round Slot)} {x : Slot}
    (fresh : ¬ active x) (selected : run active rows x) :
    ∃ r, Appears r rows ∧ r.allowed x ∧ r.missing x :=
  Or.elim ((runExact active rows x).mp selected)
    (fun old => False.elim (fresh old)) (fun hit => hit)

/- A request without permission in one round cannot borrow the permission
   of an unrelated round. -/
theorem noCrossRound {active : Slot → Prop} {rows : List (Round Slot)} {x : Slot}
    (fresh : ¬ active x)
    (separate : ∀ r, Appears r rows → r.allowed x → ¬ r.missing x) :
    ¬ run active rows x := by
  intro selected
  rcases origin fresh selected with ⟨r, seen, allow, need⟩
  exact separate r seen allow need

/- Program identity and the order or multiplicity of observations have no
   effect when the initial selection and joint evidence agree pointwise. -/
theorem sameEvidence (a b : Slot → Prop) (left right : List (Round Slot)) (x : Slot)
    (initial : a x ↔ b x) (facts : Joint left x ↔ Joint right x) :
    run a left x ↔ run b right x := by
  have l := runExact a left x
  have r := runExact b right x
  constructor
  · intro h
    exact r.mpr (Or.elim (l.mp h) (fun old => Or.inl (initial.mp old))
      (fun hit => Or.inr (facts.mp hit)))
  · intro h
    exact l.mpr (Or.elim (r.mp h) (fun old => Or.inl (initial.mpr old))
      (fun hit => Or.inr (facts.mpr hit)))

def pull (f : Other → Slot) : List (Round Slot) → List (Round Other)
  | [] => []
  | r :: rest => ⟨fun y => r.allowed (f y), fun y => r.missing (f y)⟩ :: pull f rest

/- Pointwise equality on every mapped slot. No premise about unmapped slots. -/
theorem reindex (f : Other → Slot) (active : Slot → Prop) (rows : List (Round Slot))
    (y : Other) :
    run (fun z => active (f z)) (pull f rows) y ↔ run active rows (f y) := by
  induction rows generalizing active with
  | nil => exact ⟨fun h => h, fun h => h⟩
  | cons r _ ih => exact ih (step active r)

/- A trial retaining resources across rounds must separately preserve their
   validity. A sufficient condition is that successive allowlists grow.
   A revocation would require revalidation or a fresh trial. -/
inductive Growing : (Slot → Prop) → List (Round Slot) → (Slot → Prop) → Prop where
  | done (initial : Slot → Prop) : Growing initial [] initial
  | more {initial final : Slot → Prop} {rest : List (Round Slot)} (r : Round Slot) :
      (∀ x, initial x → r.allowed x) → Growing r.allowed rest final →
      Growing initial (r :: rest) final

theorem stillAuthorized {initial final active : Slot → Prop} {rows : List (Round Slot)}
    (chain : Growing initial rows final) (valid : ∀ x, active x → initial x) :
    ∀ x, run active rows x → final x := by
  induction chain generalizing active with
  | done _ => exact valid
  | more r grows _ ih =>
    exact ih (active := step active r)
      (fun x h => Or.elim h (fun old => grows x (valid x old)) (fun both => both.1))

#print axioms keep
#print axioms add
#print axioms newSlot
#print axioms denied
#print axioms unrequested
#print axioms least
#print axioms idempotent
#print axioms runExact
#print axioms keepAll
#print axioms origin
#print axioms noCrossRound
#print axioms sameEvidence
#print axioms reindex
#print axioms stillAuthorized
end Demand
