import Projection

/- An occurrence carries its source, effective inputs, features, target, execution
   mode, purpose and any required seed, order or concurrent schedule in its key.
   Both commands must be in the same plan with that same inventory of occurrences.
   Separately requested repetitions need their own occurrence or a separate gate. -/
namespace XtaskCoverage

open xtask_test_selection

inductive Query where
  | all | firstFilter | secondFilter

def Query.selection : Query → Selection
  | .all => .Full
  | .firstFilter => .FirstFilter
  | .secondFilter => .SecondFilter

def nameToken (a : Argument) : Prop := a = .Xtask ∨ a = .Filter

/-- The two legal argv layouts: a joined selector supplies the package name;
    a separate selector consumes the literal xtask. No trailing options. -/
def grammar (j : Bool) (a b : Argument) (extra : Bool) (q : Query) : Prop :=
  extra = false ∧ match q with
  | .all => (j = true ∧ a = .End ∧ b = .End) ∨ (j = false ∧ a = .Xtask ∧ b = .End)
  | .firstFilter => j = true ∧ nameToken a ∧ b = .End
  | .secondFilter => j = false ∧ a = .Xtask ∧ nameToken b

/-- Exactness also rules out errors or divergence being mistaken for acceptance. -/
theorem exact_selection (j : Bool) (a b : Argument) (m : Bool) (q : Query) :
    default_selection j a b m = .ok q.selection ↔ grammar j a b m q := by
  cases j <;> cases a <;> cases b <;> cases m <;> cases q <;>
    first
    | exact iff_of_true rfl (by simp [grammar, nameToken])
    | exact iff_of_false (by intro h; cases h) (by simp [grammar, nameToken])

theorem total_selection (j : Bool) (a b : Argument) (m : Bool) :
    ∃ s, default_selection j a b m = .ok s := by
  cases j <;> cases a <;> cases b <;> cases m <;> exact ⟨_, rfl⟩

/-- Full libtest runs the inventory once. A default name filter retains only
    matching occurrences. Arbitrary predicates suffice for the coverage claim. -/
def obligations {Occurrence : Type} (inventory : List Occurrence)
    (first second : Occurrence → Bool) : Query → List Occurrence
  | .all => inventory
  | .firstFilter => inventory.filter first
  | .secondFilter => inventory.filter second

/-- The receipt adapter may supply an observed inventory only for a successful,
    complete run on the same inputs. None covers failure, timeout or no execution. -/
theorem preserves_obligations {Occurrence : Type}
    (inventory : List Occurrence) (first second : Occurrence → Bool)
    (j : Bool) (a b : Argument) (m : Bool) (q : Query)
    (allowed : default_selection j a b m = .ok q.selection)
    (receipt : Option (List Occurrence)) (completed : receipt = some inventory) :
    grammar j a b m q ∧ ∃ observed, receipt = some observed ∧
      (obligations inventory first second q).Sublist observed := by
  refine ⟨(exact_selection j a b m q).mp allowed, inventory, completed, ?_⟩
  cases q with
  | all => exact List.Sublist.refl _
  | firstFilter => exact List.filter_sublist
  | secondFilter => exact List.filter_sublist

example : default_selection false .Xtask .Filter false = .ok .SecondFilter := rfl
example : default_selection true .Other .End false = .ok .Unsupported := rfl
example : default_selection true .Filter .End true = .ok .Unsupported := rfl

#print axioms exact_selection
#print axioms total_selection
#print axioms preserves_obligations
end XtaskCoverage
