"""Fault-test emitted LLDB Python without a debugger, guest, or real clock."""
import json
import io
import sys
from types import SimpleNamespace

payload = json.loads(sys.argv[1])

for delayed, script in enumerate(payload["scripts"]):
    cases = [("ok", 2 if delayed else 1), ("unresolved", 0), ("no_location", 0),
             ("initial_running", 0), ("final_continue_error", 2 if delayed else 1)]
    if delayed:
        cases += [("disable_error", 0), ("delay_continue_error", 1),
                  ("short_delay", 1), ("early_stop", 1), ("stop_error", 1),
                  ("stop_still_running", 1), ("enable_error", 1)]
    for fault, expected_continues in cases:
        events = []
        clock = SimpleNamespace(now=0.0)
        bp = SimpleNamespace(enabled=True)
        process = SimpleNamespace(state=1 if fault == "initial_running" else 0)
        debugger = SimpleNamespace(async_mode=False)

        def set_enabled(enabled):
            events.append("enable" if enabled else "disable")
            if fault != ("enable_error" if enabled else "disable_error"):
                bp.enabled = enabled

        def set_async(enabled):
            events.append("async" if enabled else "sync")
            debugger.async_mode = enabled

        def resume():
            events.append("continue")
            assert process.state == 0
            if debugger.async_mode:
                assert not bp.enabled
                process.state = 1
                success = fault != "delay_continue_error"
            else:
                assert bp.enabled
                success = fault != "final_continue_error"
            return SimpleNamespace(Success=lambda: success)

        def stop():
            events.append("stop")
            assert not debugger.async_mode and process.state == 1
            if fault != "stop_still_running":
                process.state = 0
            return SimpleNamespace(Success=lambda: fault != "stop_error")

        def sleep(seconds):
            events.append("delay")
            assert seconds == 8 and not bp.enabled and debugger.async_mode
            clock.now += seconds / 2 if fault == "short_delay" else seconds
            if fault == "early_stop":
                process.state = 0

        bp.SetEnabled = set_enabled
        bp.IsEnabled = lambda: bp.enabled
        bp.GetNumLocations = lambda: 0 if fault == "no_location" else 1
        process.GetState = lambda: process.state
        process.Continue = resume
        process.Stop = stop
        debugger.SetAsync = set_async
        target = SimpleNamespace(
            GetNumBreakpoints=lambda: 2 if fault == "unresolved" else 1,
            GetBreakpointAtIndex=lambda i: bp,
        )
        lldb = SimpleNamespace(target=target, process=process, debugger=debugger,
                               eStateStopped=0, eStateRunning=1)
        sys.modules["time"] = SimpleNamespace(monotonic=lambda: clock.now, sleep=sleep)
        namespace = {"lldb": lldb}
        try:
            exec(script, namespace)
            assert fault == "ok", fault
        except AssertionError:
            assert fault != "ok", (fault, events)
        assert events.count("continue") == expected_continues, (fault, events)
        assert namespace["gdb_capture_continue_ok"] == (fault == "ok"), fault
        if fault == "ok":
            expected = ["sync", "continue"]
            if delayed:
                expected = ["sync", "disable", "async", "continue", "delay",
                            "sync", "stop", "enable", "continue"]
            assert events == expected, events
            assert namespace["gdb_capture_delay_elapsed_ms"] == (8000 if delayed else 0)
        else:
            # The real producer must reject before touching a frame or opening
            # a file, even if LLDB runs its next command after the exception.
            try:
                exec(payload["capture"], namespace)
                raise RuntimeError("failed continuation published an observation")
            except AssertionError as error:
                assert str(error) == "GDB_CAPTURE_CONTINUE_INCOMPLETE"

# Publication is causally after successful detach; incomplete captures keep the
# guest stopped. Failure must not be masked by LLDB continuing its batch file.
for continued, observed, detached in [(True, True, True), (True, True, False),
                                       (False, False, True), (True, False, True)]:
    events = []

    def detach(keep_stopped):
        events.append(("detach", keep_stopped))
        return SimpleNamespace(Success=lambda: detached)

    namespace = {
        "lldb": SimpleNamespace(process=SimpleNamespace(Detach=detach)),
        "gdb_capture_continue_ok": continued,
        "gdb_capture_publish": (lambda: events.append("publish")) if observed else None,
    }
    succeeded = continued and observed and detached
    try:
        exec(payload["finish"], namespace)
        assert succeeded
    except AssertionError:
        assert not succeeded
    assert events == [("detach", not (continued and observed))] + (["publish"] if succeeded else [])

# The service code-only producer has no register, variable or memory API.
# A foreign frame must be discarded, and detach failure cannot publish it.
for fault in ["ok", "foreign_frame", "wrong_pc", "detach_error"]:
    events = []
    output = io.StringIO()

    def frame_at(index):
        pc = 0x1400000 + 4 * index
        if fault == "wrong_pc" and index == 0:
            pc += 4
        if fault == "foreign_frame" and index == 1:
            pc = 0x40200000
        return SimpleNamespace(IsValid=lambda: index < 2, GetPC=lambda: pc)

    thread = SimpleNamespace(
        GetFrameAtIndex=frame_at, GetStopReason=lambda: 1,
        GetStopReasonDataAtIndex=lambda i: 1, GetThreadID=lambda: 1)
    bp = SimpleNamespace(GetID=lambda: 1, GetNumLocations=lambda: 1,
                         GetLocationAtIndex=lambda i: SimpleNamespace(
                             GetAddress=lambda: SimpleNamespace(GetLoadAddress=lambda target: 0x1400000)))

    def detach(keep_stopped):
        events.append(("detach", keep_stopped))
        return SimpleNamespace(Success=lambda: fault != "detach_error")

    class ServicePublication:
        def __enter__(self):
            assert events[-1] == ("detach", False)
            events.append("publish")
            return output
        def __exit__(self, *unused):
            pass

    def open_service_stop(path, mode):
        assert path == "/unused/service-stop.json" and mode == "x"
        return ServicePublication()

    namespace = {
        "lldb": SimpleNamespace(
            process=SimpleNamespace(GetSelectedThread=lambda: thread, Detach=detach),
            target=SimpleNamespace(GetBreakpointAtIndex=lambda i: bp),
            eStopReasonBreakpoint=1),
        "gdb_capture_continue_ok": True, "gdb_capture_publish": None,
        "gdb_capture_delay_ms": 0, "gdb_capture_delay_elapsed_ms": 0,
        "open": open_service_stop,
    }
    try:
        exec(payload["service_capture"], namespace)
        assert fault != "wrong_pc", fault
    except AssertionError:
        assert fault == "wrong_pc", fault
    assert output.getvalue() == "", fault
    try:
        exec(payload["finish"], namespace)
        assert fault in ["ok", "foreign_frame"], fault
    except AssertionError:
        assert fault in ["wrong_pc", "detach_error"], fault
    if fault in ["ok", "foreign_frame"]:
        value = json.loads(output.getvalue())
        assert set(value) == {"observation_kind", "role", "acceptance_eligible",
                              "release_proof", "direct_merge", "stop_reason",
                              "cpu_thread_id", "stack_pcs", "stack_end",
                              "breakpoint_delay_ms", "breakpoint_delay_elapsed_ms"}
        assert value["observation_kind"] == "code_addresses_only"
        assert value["stack_pcs"] == (["0x0000000001400000"] if fault == "foreign_frame"
                                       else ["0x0000000001400000", "0x0000000001400004"])
        assert value["stack_end"] == ("outside_bound_code" if fault == "foreign_frame"
                                      else "end_of_stack")
        assert not any(value[k] for k in ["acceptance_eligible", "release_proof", "direct_merge"])
    else:
        assert output.getvalue() == "", fault

# Execute the exact target-match producer. Only a checked width-32 w0 read is
# available; arbitrary register/memory APIs deliberately do not exist here.
for fault in ["match", "nonmatch", "unavailable", "register_error", "wrong_width",
              "unsigned_error", "overflow", "negative", "not_int", "bool_value",
              "wrong_reason", "wrong_breakpoint", "wrong_pc", "detach_error"]:
    events = []
    output = io.StringIO()

    class Error:
        ok = True
        def Success(self):
            return self.ok

    def unsigned(error):
        events.append("read_w0")
        error.ok = fault != "unsigned_error"
        return {"nonmatch": 3, "overflow": 1 << 32, "negative": -1,
                "not_int": 2.0, "bool_value": True}.get(fault, 2)

    def register(name):
        assert name == "w0", name
        events.append("find_w0")
        return SimpleNamespace(
            IsValid=lambda: fault != "unavailable",
            GetError=lambda: SimpleNamespace(Success=lambda: fault != "register_error"),
            GetByteSize=lambda: 8 if fault == "wrong_width" else 4,
            GetValueAsUnsigned=unsigned,
        )

    frame = SimpleNamespace(IsValid=lambda: True,
                            GetPC=lambda: 0x40200004 if fault == "wrong_pc" else 0x40200000,
                            FindRegister=register)
    thread = SimpleNamespace(
        GetFrameAtIndex=lambda i: frame if i == 0 else SimpleNamespace(IsValid=lambda: False),
        GetStopReason=lambda: 2 if fault == "wrong_reason" else 1,
        GetStopReasonDataAtIndex=lambda i: 2 if fault == "wrong_breakpoint" else 1,
        GetThreadID=lambda: 1,
    )
    bp = SimpleNamespace(GetID=lambda: 1, GetNumLocations=lambda: 1,
                         GetLocationAtIndex=lambda i: SimpleNamespace(
                             GetAddress=lambda: SimpleNamespace(GetLoadAddress=lambda target: 0x40200000)))

    def detach(keep_stopped):
        events.append(("detach", keep_stopped))
        return SimpleNamespace(Success=lambda: fault != "detach_error")

    class Publication:
        def __enter__(self):
            assert events[-1] == ("detach", False)
            events.append("publish")
            return output
        def __exit__(self, *unused):
            pass

    def open_stop(path, mode):
        assert path == "/unused/stop.json" and mode == "x"
        return Publication()

    namespace = {
        "lldb": SimpleNamespace(
            process=SimpleNamespace(GetSelectedThread=lambda: thread, Detach=detach),
            target=SimpleNamespace(GetBreakpointAtIndex=lambda i: bp),
            eStopReasonBreakpoint=1, SBError=Error),
        "gdb_capture_continue_ok": True, "gdb_capture_publish": None,
        "gdb_capture_delay_ms": 0, "gdb_capture_delay_elapsed_ms": 0,
        "open": open_stop,
    }
    observed = fault in ["match", "nonmatch", "detach_error"]
    try:
        exec(payload["target_capture"], namespace)
        assert observed, fault
    except AssertionError:
        assert not observed, fault
    assert output.getvalue() == "", (fault, events)
    try:
        exec(payload["finish"], namespace)
        assert fault in ["match", "nonmatch"], fault
    except AssertionError:
        assert fault not in ["match", "nonmatch"], fault
    if fault in ["match", "nonmatch"]:
        value = json.loads(output.getvalue())
        assert type(value["target_pid_matches_expected"]) is bool
        assert value["target_pid_matches_expected"] == (fault == "match")
        assert value["expected_target_pid"] == 2
        assert value["observation_kind"] == "initial_image_copy_target_match"
        assert set(value) == {"observation_kind", "role", "acceptance_eligible",
                              "release_proof", "direct_merge", "stop_reason",
                              "cpu_thread_id", "stack_pcs", "stack_end",
                              "breakpoint_delay_ms", "breakpoint_delay_elapsed_ms",
                              "expected_target_pid", "target_pid_matches_expected"}
        assert "target_value" not in namespace and "target" not in namespace
    else:
        assert output.getvalue() == "", fault
    assert events.count("read_w0") <= 1 and events.count("find_w0") <= 1
