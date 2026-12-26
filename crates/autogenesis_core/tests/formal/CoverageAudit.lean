import XtaskCoverage
import Export
import Lean.Replay

open Lean Elab Command xtask_test_selection XtaskCoverage

-- A separately stated application to the expected type fails to elaborate if
-- the theorem refers to a different classifier, grammar or obligation relation.
example {T : Type} (xs : List T) (f g : T → Bool)
    (j : Bool) (a b : Argument) (m : Bool) (q : Query)
    (h : default_selection j a b m = .ok q.selection)
    (r : Option (List T)) (c : r = some xs) :
    grammar j a b m q ∧ ∃ ys, r = some ys ∧ (obligations xs f g q).Sublist ys :=
  preserves_obligations xs f g j a b m q h r c

run_cmd do
  let env ← getEnv
  let names ← liftIO <| M.run env do
    initState env
    dumpMetadata
    for n in [``XtaskCoverage.preserves_obligations, ``XtaskCoverage.total_selection,
              ``XtaskCoverage.exact_selection] do
      dumpConstant n
    return (← get).visitedConstants.toList
  let mut decls := {}
  for n in names do
    let some modIdx := env.getModuleIdxFor? n | throwError "missing defining module: {n}"
    let some origin := env.allImportedModuleNames[modIdx.toNat]? | throwError "missing module name: {n}"
    if (`Aeneas).isPrefixOf origin || (`AeneasMeta).isPrefixOf origin then
      unless origin == `Aeneas.Std.Primitives && BackendResult.checkedFamily n do
        throwError "unexpected backend dependency: {origin} / {n}"
    let some ci := env.find? n | throwError "missing declaration: {n}"
    decls := decls.insert n ci
  let fresh ← liftIO <| Lean.mkEmptyEnvironment
  let checked ← liftIO <| fresh.replay decls
  -- Replay builds a kernel environment directly. The elaborator's asynchronous
  -- declaration map does not contain these freshly checked declarations.
  for name in [``XtaskCoverage.preserves_obligations, ``XtaskCoverage.total_selection,
               ``XtaskCoverage.exact_selection] do
    match checked.toKernelEnv.find? name, env.find? name with
    | some (.thmInfo replayed), some (.thmInfo stated) =>
      unless replayed.type == stated.type && replayed.value == stated.value do
        throwError "replayed theorem differs: {name}"
    | _, _ => throwError "theorem missing from kernel environment: {name}"
