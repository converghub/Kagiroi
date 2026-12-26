"""Execute the exact timed-code producer with no debugger, values, or real clock."""
import io
import json
import sys
from types import SimpleNamespace

payload = json.loads(sys.argv[1])
successes = {"ok", "foreign_frame", "outside_kernel", "depth_limit", "g_fallback"}
for fault in [*sorted(successes), "initial_running", "breakpoint", "continue_error",
              "short_delay", "early_stop", "stop_error", "stop_still_running",
              "zero_threads", "excess_threads", "invalid_thread", "invalid_id",
              "duplicate_id", "missing_frame", "census_changed", "detach_error",
              "setting_error", "setting_mismatch", "stale_stop_id", "stop_id_changed",
              "invalid_pc", "negative_pc", "unaligned_pc", "noninteger_pc", "boolean_pc"]:
    events = []
    clock = SimpleNamespace(now=0.0)
    process = SimpleNamespace(state=1 if fault == "initial_running" else 0,
                              count_reads=0, stop_id=1)
    debugger = SimpleNamespace(async_mode=False)
    output = io.StringIO()

    def set_async(enabled):
        events.append("async" if enabled else "sync")
        debugger.async_mode = enabled

    def resume():
        events.append("continue")
        assert debugger.async_mode and process.state == 0
        process.state = 1
        return SimpleNamespace(Success=lambda: fault != "continue_error")

    def sleep(seconds):
        events.append("delay")
        assert seconds == 30 and debugger.async_mode and process.state == 1
        clock.now += seconds / 2 if fault == "short_delay" else seconds
        if fault == "early_stop":
            process.state = 0

    def stop():
        events.append("stop")
        assert not debugger.async_mode and process.state == 1
        if fault != "stop_still_running":
            process.state = 0
        if fault != "stale_stop_id":
            process.stop_id = 2
        return SimpleNamespace(Success=lambda: fault != "stop_error")

    def count_threads():
        assert process.state == 0
        process.count_reads += 1
        if fault == "stop_id_changed" and process.count_reads > 1:
            process.stop_id = 3
        if fault == "census_changed" and process.count_reads > 1:
            return 3
        return {"zero_threads": 0, "excess_threads": 5}.get(fault, 4)

    def thread(index):
        assert events[-1] == "stop" and process.state == 0

        def frame(depth):
            valid = depth < (17 if fault == "depth_limit" else 2)
            if fault == "missing_frame" and index == 0:
                valid = False
            pc = (0x40200020 if fault == "g_fallback" else 0x40200000) + depth * 4
            pc = {"invalid_pc": 0xffffffffffffffff, "negative_pc": -1,
                  "unaligned_pc": 0x40200001, "noninteger_pc": "unavailable",
                  "boolean_pc": True}.get(fault, pc)
            if fault == "outside_kernel" or (fault == "foreign_frame" and depth == 1):
                pc = 0x1400000
            return SimpleNamespace(IsValid=lambda: valid, GetPC=lambda: pc)

        identity = index + 1
        if fault == "invalid_id":
            identity = 0
        if fault == "duplicate_id":
            identity = 1
        return SimpleNamespace(IsValid=lambda: fault != "invalid_thread",
                               GetThreadID=lambda: identity, GetFrameAtIndex=frame)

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
        assert path == "/unused/sample-stop.json" and mode == "x"
        return Publication()

    process.GetState = lambda: process.state
    process.GetStopID = lambda: process.stop_id
    process.Continue = resume
    process.Stop = stop
    process.GetNumThreads = count_threads
    process.GetThreadAtIndex = thread
    process.Detach = detach
    debugger.SetAsync = set_async
    debugger.GetInstanceName = lambda: "fixture"

    def configure(command, result):
        assert command == "settings set plugin.process.gdb-remote.use-g-packet-for-reading true"
        events.append("configure")
        result.ok = fault != "setting_error"

    def setting(name, instance):
        assert name == "plugin.process.gdb-remote.use-g-packet-for-reading" and instance == "fixture"
        return SimpleNamespace(GetSize=lambda: 1,
                               GetStringAtIndex=lambda index: "false" if fault == "setting_mismatch" else "true")

    class CommandResult:
        ok = False
        def Succeeded(self):
            return self.ok

    debugger.GetCommandInterpreter = lambda: SimpleNamespace(HandleCommand=configure)
    sys.modules["time"] = SimpleNamespace(monotonic=lambda: clock.now, sleep=sleep)
    namespace = {"lldb": SimpleNamespace(process=process, debugger=debugger,
        target=SimpleNamespace(GetNumBreakpoints=lambda: int(fault == "breakpoint")),
        eStateStopped=0, eStateRunning=1, SBCommandReturnObject=CommandResult,
        SBDebugger=SimpleNamespace(GetInternalVariableValue=setting)), "open": open_stop}
    try:
        exec(payload["setup"], namespace)
        assert fault not in {"setting_error", "setting_mismatch"}, fault
    except AssertionError:
        assert fault in {"setting_error", "setting_mismatch"}, fault
    captured = fault in successes or fault == "detach_error"
    try:
        exec(payload["script"], namespace)
        assert captured, fault
    except AssertionError:
        assert not captured, (fault, events)
    assert namespace["gdb_capture_continue_ok"] is captured, fault
    assert output.getvalue() == "", fault
    try:
        exec(payload["finish"], namespace)
        assert fault in successes, fault
    except AssertionError:
        assert fault not in successes, fault
    assert ("publish" in events) == (fault in successes), fault
    if fault not in successes:
        assert output.getvalue() == "", fault
        assert events[-1] == ("detach", not captured), (fault, events)
        continue
    assert events[:6] == ["configure", "async", "continue", "delay", "sync", "stop"]
    value = json.loads(output.getvalue())
    assert value["observation_kind"] == "timed_kernel_code_sample"
    assert value["sample_after_ms"] == value["sample_elapsed_ms"] == 30000
    assert value["stop_reason"] == "host_interrupt"
    assert value["register_read_policy"] == "prefer_g"
    assert value["register_freshness_verified"] is False
    assert value["initial_stop_id"] == 1 and value["sample_stop_id"] == 2
    assert not any(value[k] for k in ["acceptance_eligible", "release_proof", "direct_merge"])
    assert len(value["threads"]) == 4 and len(output.getvalue().encode()) < 4096
    for row in value["threads"]:
        assert set(row) == {"cpu_thread_id", "stack_pcs", "stack_end"}
        assert len(row["stack_pcs"]) == {"ok": 2, "g_fallback": 2, "foreign_frame": 1,
                                        "outside_kernel": 0, "depth_limit": 16}[fault]
        assert row["stack_end"] == {"ok": "end_of_stack", "g_fallback": "end_of_stack", "foreign_frame": "outside_bound_code",
                                   "outside_kernel": "outside_bound_code", "depth_limit": "depth_limit"}[fault]
        assert all(0x40200000 <= int(pc, 16) < 0x40200100 for pc in row["stack_pcs"])
    assert "01400000" not in output.getvalue()
