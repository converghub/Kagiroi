prelude
import Init.Core
import Init.RCases
import Init.NotationExtra

/- Admission across any number of proposals. An index can represent a program
or a mechanical test. A row's facts are the normalized observations; command
names and hashes belong to the evidence layer. Reindexing preserves these facts.
We do not assume a changed executable behaves like the old one. -/
namespace AdaptiveAdmission
variable {ι κ : Type}

structure Row (ι : Type) where
  passes : ι → Prop
  program : ι → Prop

structure Proposal (ι : Type) where
  relevant : ι → Prop
  required : ι → Prop
  previous : Row ι
  first : ι → Prop
  repeated : Row ι
  oldAgain : ι → Prop

def Accept (t : Proposal ι) : Prop :=
  (∀ i, t.previous.passes i → t.first i) ∧
  (∀ i, t.first i → t.repeated.passes i) ∧
  (∀ i, t.required i → t.first i) ∧
  (∀ i, t.previous.program i → ¬ t.previous.passes i →
    ((t.first i ↔ t.repeated.passes i) ∧ (t.first i → ¬ t.oldAgain i))) ∧
  (∃ i, t.relevant i ∧ ¬ t.previous.passes i ∧ t.first i)

def Row.pull (f : κ → ι) (x : Row ι) : Row κ :=
  ⟨fun j => x.passes (f j), fun j => x.program (f j)⟩

def Proposal.pull (f : κ → ι) (x : Proposal ι) : Proposal κ :=
  ⟨fun j => x.relevant (f j), fun j => x.required (f j),
   x.previous.pull f, fun j => x.first (f j), x.repeated.pull f, fun j => x.oldAgain (f j)⟩

/- Surjectivity suffices: changing names, ordering and even multiplicity
cannot change this decision. Dropping a failure is not a surjection. -/
theorem reindex (t : Proposal ι) (f : κ → ι) (onto : ∀ i, ∃ j, f j = i) :
    Accept t ↔ Accept (t.pull f) := by
  constructor
  · intro h
    rcases h with ⟨a, b, c, d, i, hi⟩
    rcases onto i with ⟨j, rfl⟩
    exact ⟨fun k => a (f k), fun k => b (f k), fun k => c (f k),
           fun k => d (f k), j, hi⟩
  · intro h
    rcases h with ⟨a, b, c, d, j, hj⟩
    refine ⟨?_, ?_, ?_, ?_, f j, hj⟩
    · intro i
      rcases onto i with ⟨k, rfl⟩
      exact a k
    · intro i
      rcases onto i with ⟨k, rfl⟩
      exact b k
    · intro i
      rcases onto i with ⟨k, rfl⟩
      exact c k
    · intro i
      rcases onto i with ⟨k, rfl⟩
      exact d k

/- A rejection leaves the same row. An accepted candidate can become the
next parent only after the repeated measurement. -/
inductive Run : Row ι → List (Proposal ι) → Row ι → Prop where
  | halt (row : Row ι) : Run row [] row
  | reject {last rest} (t : Proposal ι) : ¬ Accept t → Run t.previous rest last →
      Run t.previous (t :: rest) last
  | extend {last rest} (t : Proposal ι) : Accept t → Run t.repeated rest last →
      Run t.previous (t :: rest) last

def pullAll (f : κ → ι) : List (Proposal ι) → List (Proposal κ)
  | [] => []
  | t :: rest => t.pull f :: pullAll f rest

theorem sameRun {start last : Row ι} {steps : List (Proposal ι)}
    (r : Run start steps last) (f : κ → ι) (onto : ∀ i, ∃ j, f j = i) :
    Run (start.pull f) (pullAll f steps) (last.pull f) := by
  induction r with
  | halt row => exact .halt (row.pull f)
  | reject t no _ ih =>
    exact .reject (t.pull f) (fun yes => no ((reindex t f onto).mpr yes)) ih
  | extend t yes _ ih => exact .extend (t.pull f) ((reindex t f onto).mp yes) ih

theorem keepAll {start last : Row ι} {steps : List (Proposal ι)}
    (r : Run start steps last) (i : ι) : start.passes i → last.passes i := by
  induction r with
  | halt _ => exact id
  | reject _ _ _ ih => exact ih
  | extend t h _ ih => exact fun ok => ih (h.2.1 i (h.1 i ok))

theorem oldFailsTwice {t : Proposal ι} (yes : Accept t) (i : ι)
    (app : t.previous.program i) (gain : ¬ t.previous.passes i)
    (held : t.repeated.passes i) : t.first i ∧ ¬ t.oldAgain i := by
  have pair := yes.2.2.2.1 i app gain
  have ok := pair.1.mpr held
  exact ⟨ok, pair.2 ok⟩

theorem carriesForward {t : Proposal ι} {last : Row ι} {steps : List (Proposal ι)}
    (yes : Accept t) (cont : Run t.repeated steps last) :
    ∃ i, t.relevant i ∧ ¬ t.previous.passes i ∧ last.passes i := by
  rcases yes.2.2.2.2 with ⟨i, related, failed, passed⟩
  exact ⟨i, related, failed, keepAll cont i (yes.2.1 i passed)⟩

theorem noCycle {t : Proposal ι} {steps : List (Proposal ι)} (yes : Accept t)
    (back : Run t.repeated steps t.previous) : False := by
  rcases yes.2.2.2.2 with ⟨i, _, failed, passed⟩
  exact failed (keepAll back i (yes.2.1 i passed))

#print axioms reindex
#print axioms sameRun
#print axioms keepAll
#print axioms oldFailsTwice
#print axioms carriesForward
#print axioms noCycle
end AdaptiveAdmission
