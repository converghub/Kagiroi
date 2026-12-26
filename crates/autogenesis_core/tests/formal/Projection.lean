import Lean.Replay
import BackendResult

open Lean Elab Command

run_cmd do
  let env ← getEnv
  let input := (← getFileName)
  let model := (System.FilePath.mk input).parent.get!.parent.get! / "objects" / "Core.olean"
  let (data, _) ← liftIO <| Lean.readModuleData model
  let mut decls : Std.HashMap Name ConstantInfo := {}
  for ci in data.constants do
    if !ci.isUnsafe && !ci.isPartial then decls := decls.insert ci.name ci
  -- Retain only complete declarations that link to the actual primitive library.
  for _ in [:data.constants.size + 1] do
    let old := decls.size
    for (n, ci) in decls.toList do
      for dep in ci.getUsedConstantsAsSet do
        unless decls.contains dep || (env.toKernelEnv.find? dep).isSome do
          decls := decls.erase n
    if old == decls.size then break
  for n in [`xtask_test_selection.default_selection, `xtask_test_selection.Argument,
            `xtask_test_selection.Selection] do
    unless decls.contains n do throwError "missing model declaration: {n}"
  let checked ← liftIO <| env.replay decls
  for (n, ci) in decls.toList do
    let some resulting := checked.toKernelEnv.find? n | throwError "missing replay: {n}"
    unless BackendResult.sameDeclaration ci resulting do
      throwError "changed declaration: {n}"
  logInfo m!"exact original declarations replayed: {decls.size}"
  setEnv (checked.registerNamespace `xtask_test_selection)
