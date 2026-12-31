prelude
import Init.Core
import Init.RCases
import Init.NotationExtra

/- Model of the provider worklist. Roots are the executable's imports present
in the depot. An edge is a DT_NEEDED entry whose target is in the depot.
Both are restricted to validated files. Missing system names are ignored.
This model concerns a completed traversal, not ABI or ELF correctness. -/
namespace AbiResolver
variable {α : Type} {root : α → Prop} {edge : α → α → Prop}

inductive Reach (root : α → Prop) (edge : α → α → Prop) : α → Prop where
  | entry {x} : root x → Reach root edge x
  | child {x y} : Reach root edge x → edge x y → Reach root edge y

/- The worklist is represented by its support. Removing a duplicate can
leave the same support; the order of extraction is unconstrained. -/
inductive Trace (root : α → Prop) (edge : α → α → Prop) :
    (α → Prop) → (α → Prop) → Prop where
  | start : Trace root edge (fun _ => False) root
  | visit {done todo rest : α → Prop} {x : α} :
      Trace root edge done todo → todo x →
      (∀ z, todo z ↔ z = x ∨ rest z) →
      Trace root edge (fun z => z = x ∨ done z) (fun z => rest z ∨ edge x z)
  | skip {done todo rest : α → Prop} {x : α} :
      Trace root edge done todo → done x →
      (∀ z, todo z ↔ z = x ∨ rest z) →
      Trace root edge done rest

theorem sound {done todo} (t : Trace root edge done todo) :
    ∀ z, done z ∨ todo z → Reach root edge z := by
  induction t with
  | start =>
    intro z h
    exact .entry (h.resolve_left id)
  | @visit done todo rest x _ hx pop ih =>
    intro z h
    rcases h with (rfl | old) | (queued | child)
    · exact ih _ (.inr hx)
    · exact ih _ (.inl old)
    · exact ih _ (.inr ((pop _).mpr (.inr queued)))
    · exact .child (ih _ (.inr hx)) child
  | @skip done todo rest x _ _ pop ih =>
    intro z h
    exact ih z (h.imp_right (fun q => (pop z).mpr (.inr q)))

theorem covered {done todo} (t : Trace root edge done todo) :
    ∀ z, root z ∨ (∃ x, done x ∧ edge x z) → done z ∨ todo z := by
  induction t with
  | start =>
    intro z h
    rcases h with r | ⟨_, bad, _⟩
    · exact .inr r
    · exact bad.elim
  | @visit done todo rest x _ _ pop ih =>
    intro z h
    have keep : done z ∨ todo z → (z = x ∨ done z) ∨ rest z ∨ edge x z := by
      intro old
      rcases old with d | q
      · exact .inl (.inr d)
      rcases (pop z).mp q with eq | r
      · exact .inl (.inl eq)
      · exact .inr (.inl r)
    rcases h with r | ⟨y, (eq | d), e⟩
    · exact keep (ih z (.inl r))
    · exact .inr (.inr (eq ▸ e))
    · exact keep (ih z (.inr ⟨y, d, e⟩))
  | @skip done todo rest x _ dx pop ih =>
    intro z h
    rcases ih z h with d | q
    · exact .inl d
    rcases (pop z).mp q with eq | r
    · exact .inl (eq.symm ▸ dx)
    · exact .inr r

theorem exact_closure {done} (t : Trace root edge done (fun _ => False)) (z : α) :
    done z ↔ Reach root edge z := by
  constructor
  · exact fun h => sound t z (.inl h)
  · intro path
    induction path with
    | entry r => exact (covered t _ (.inl r)).resolve_right id
    | child _ e ih => exact (covered t _ (.inr ⟨_, ih, e⟩)).resolve_right id

#print axioms exact_closure
end AbiResolver
