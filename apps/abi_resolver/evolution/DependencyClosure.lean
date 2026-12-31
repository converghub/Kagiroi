prelude
import Init.Core
import Init.RCases
import Init.NotationExtra

/- A numbered dependency table exported by the ELF checker. The root edges
include both the main program and (when present) its interpreter. Row i
describes one observed SONAME provider. The graph may contain cycles.

This model starts after ELF parsing and provider selection. It does not
certify the bytes behind the names, dynamic loading, symbol compatibility
or the semantics of a program. -/
namespace DependencyClosure

abbrev Table := List (List Nat)

def row : Table → Nat → Option (List Nat)
  | [], _ => none
  | a :: _, 0 => some a
  | _ :: rest, n+1 => row rest n

def existsAt (table : Table) (n : Nat) : Bool :=
  match row table n with
  | none => false
  | some _ => true

def supplied (table : Table) : List Nat → Bool
  | [] => true
  | k :: rest => existsAt table k && supplied table rest

def closed (table : Table) : Table → Bool
  | [] => true
  | needs :: rest => supplied table needs && closed table rest

def check (main : List Nat) (table : Table) : Bool :=
  supplied table main && closed table table

inductive Edge (n : Nat) : List Nat → Prop where
  | head {rest} : Edge n (n :: rest)
  | tail {x rest} : Edge n rest → Edge n (x :: rest)

inductive Reach (main : List Nat) (table : Table) : Nat → Prop where
  | first {i} : Edge i main → Reach main table i
  | more {i k links} : Reach main table i → row table i = some links →
      Edge k links → Reach main table k

theorem parts {a b : Bool} (h : (a && b) = true) : a = true ∧ b = true := by
  cases a with
  | false => cases h
  | true => exact ⟨rfl, h⟩

theorem supplies {table : Table} {links : List Nat} {k : Nat}
    (good : supplied table links = true) (edge : Edge k links) :
    ∃ dst, row table k = some dst := by
  induction edge with
  | head =>
    have h := (parts good).1
    cases e : row table k with
    | some result => exact ⟨result, rfl⟩
    | none =>
      unfold existsAt at h
      rw [e] at h
      cases h
  | tail _ ih => exact ih (parts good).2

theorem rowCovered {table rows : Table} {n : Nat} {links : List Nat}
    (good : closed table rows = true) (item : row rows n = some links) :
    supplied table links = true := by
  induction rows generalizing n with
  | nil => cases item
  | cons a rest ih =>
    have both := parts good
    cases n with
    | zero =>
      have same : a = links := Option.some.inj item
      cases same
      exact both.1
    | succ n => exact ih both.2 item

/- No upper bound on path length and no acyclicity premise. -/
theorem complete {main : List Nat} {table : Table} (ok : check main table = true)
    {k : Nat} (path : Reach main table k) : ∃ dst, row table k = some dst := by
  have both := parts ok
  cases path with
  | first edge => exact supplies both.1 edge
  | more _ item edge => exact supplies (rowCovered both.2 item) edge

theorem missingRefutes {main : List Nat} {table : Table} {k : Nat}
    (path : Reach main table k) (missing : row table k = none) : check main table ≠ true := by
  intro accepted
  rcases complete accepted path with ⟨_, h⟩
  rw [missing] at h
  cases h

/- The reachable part of a correct table is stable when other entries
are added, removed or altered without changing its observed providers. -/
theorem transfer {main : List Nat} {table other : Table}
    (same : ∀ k, Reach main table k → row other k = row table k)
    {k : Nat} (path : Reach main table k) : Reach main other k := by
  induction path with
  | first edge => exact .first edge
  | more previous item edge ih => exact .more ih ((same _ previous).trans item) edge

theorem noNewEdges {main : List Nat} {table other : Table}
    (same : ∀ k, Reach main table k → row other k = row table k)
    {k : Nat} (path : Reach main other k) : Reach main table k := by
  induction path with
  | first edge => exact .first edge
  | more _ item edge ih => exact .more ih ((same _ ih).symm.trans item) edge

theorem preserved {main : List Nat} {table other : Table} (ok : check main table = true)
    (same : ∀ k, Reach main table k → row other k = row table k)
    {k : Nat} (path : Reach main other k) : ∃ dst, row other k = some dst := by
  have old := noNewEdges same path
  rcases complete ok old with ⟨dst, h⟩
  exact ⟨dst, (same k old).trans h⟩

#print axioms supplies
#print axioms rowCovered
#print axioms complete
#print axioms missingRefutes
#print axioms transfer
#print axioms noNewEdges
#print axioms preserved
end DependencyClosure
