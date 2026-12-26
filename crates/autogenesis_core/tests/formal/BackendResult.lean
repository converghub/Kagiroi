import Lean
import Aeneas.Std.Primitives

open Lean Elab Command

deriving instance BEq for Lean.InductiveVal

private def quotientTag : QuotKind → Nat
  | .type => 0
  | .ctor => 1
  | .lift => 2
  | .ind => 3

/-- Compare the entire kernel payload for each declaration kind, including recursors and constructors. -/
def BackendResult.sameDeclaration : ConstantInfo → ConstantInfo → Bool
  | .axiomInfo a, .axiomInfo b => a == b
  | .defnInfo a, .defnInfo b => a == b
  | .thmInfo a, .thmInfo b => a == b
  | .opaqueInfo a, .opaqueInfo b => a == b
  | .quotInfo a, .quotInfo b => a.toConstantVal == b.toConstantVal && quotientTag a.kind == quotientTag b.kind
  | .inductInfo a, .inductInfo b => a == b
  | .ctorInfo a, .ctorInfo b => a == b
  | .recInfo a, .recInfo b => a == b
  | _, _ => false

/-- These are the two primitive families in the generated function's result type. -/
def BackendResult.checkedFamily (n : Name) : Bool :=
  (`Aeneas.Std.Result).isPrefixOf n || (`Aeneas.Std.Error).isPrefixOf n

run_cmd do
  let small ← getEnv
  let root := (System.FilePath.mk (← getFileName)).parent.get!.parent.get!
  let (original, _) ← liftIO <| Lean.readModuleData (root / "official-primitives.olean")
  let (compiled, _) ← liftIO <| Lean.readModuleData (root / "objects" / "Aeneas" / "Std" / "Primitives.olean")
  let mut expected : Std.HashMap Name ConstantInfo := {}
  for ci in original.constants do
    if BackendResult.checkedFamily ci.name then expected := expected.insert ci.name ci
  let mut seen : NameSet := {}
  for ci in compiled.constants do
    if BackendResult.checkedFamily ci.name then
      let some upstream := expected[ci.name]? | throwError "not in official Result family: {ci.name}"
      let some actual := small.toKernelEnv.find? ci.name | throwError "not in current backend: {ci.name}"
      unless BackendResult.sameDeclaration upstream ci && BackendResult.sameDeclaration actual ci do
        throwError "Result declaration differs: {ci.name}"
      seen := seen.insert ci.name
  unless expected.size == seen.size && seen.contains (`Aeneas.Std.Result.ok) && seen.contains (`Aeneas.Std.Error) do
    throwError "incomplete Result declarations"
  logInfo m!"exact upstream Result/Error declarations: {expected.size}"
