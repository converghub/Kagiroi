"""Execute production LLDB scripts; no guest, values, or authority fixture."""
import json
import sys
from types import SimpleNamespace

scripts = json.loads(sys.argv[1])

for case in ["valid", "address_missing", "dwarf_missing", "other_file", "same_basename", "other_line", "connect_failed"]:
    calls = []

    class File:
        def GetDirectory(self):
            return "/workspace/other" if case in ["other_file", "same_basename"] else "/workspace/src"
        def GetFilename(self):
            return "other.rs" if case == "other_file" else "gpu_config.rs"

    class Line:
        def IsValid(self):
            return case != "dwarf_missing"
        def GetFileSpec(self):
            return File()
        def GetLine(self):
            return 209 if case == "other_line" else 208

    class Address:
        def IsValid(self):
            return case != "address_missing"
        def GetLineEntry(self):
            return Line()

    class Result:
        def Succeeded(self):
            return case != "connect_failed"
        def Success(self):
            return True

    class Interpreter:
        def HandleCommand(self, command, result):
            assert command == "process connect fixed-private-socket"
            calls.append("connect")

    class Debugger:
        def GetCommandInterpreter(self):
            return Interpreter()
        def SetAsync(self, value):
            pass

    class Breakpoint:
        def GetNumLocations(self):
            return 1

    class Target:
        def ResolveLoadAddress(self, pc):
            assert pc == 4096
            return Address()
        def GetNumBreakpoints(self):
            return 1
        def GetBreakpointAtIndex(self, index):
            return Breakpoint()

    class Process:
        def GetState(self):
            return 1
        def Continue(self):
            calls.append("continue")
            return Result()

    lldb = SimpleNamespace(target=Target(), debugger=Debugger(), process=Process(),
                           SBCommandReturnObject=Result, eStateStopped=1)
    namespace = {"lldb": lldb}
    failures = []
    # LLDB can keep processing a command file after a Python exception.
    for name in ["anchor", "connect", "continue"]:
        try:
            exec(scripts[name], namespace)
        except AssertionError as error:
            failures.append(str(error))
    if case == "valid":
        assert calls == ["connect", "continue"] and not failures
        assert namespace["gdb_capture_continue_ok"] is True
    else:
        assert failures and "continue" not in calls, (case, calls)
        if case != "connect_failed":
            assert "connect" not in calls, (case, calls)
        assert namespace.get("gdb_capture_continue_ok") is False
