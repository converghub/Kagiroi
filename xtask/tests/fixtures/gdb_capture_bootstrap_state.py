"""Execute the actual fixed-mode layout/producer against a bounded fake transport.

This is a host behavioral fixture, not QEMU/LLDB or guest acceptance evidence.
No inferior expression, register-cache read or aggregate memory read is modeled.
"""
import copy
import builtins
import hashlib
import json
import os
import pathlib
import sys
import tempfile
from types import SimpleNamespace

payload = json.loads(sys.argv[1])
successes = {"ok", "counts_unavailable", "irrelevant_driver_type"}
finish_failures = {"detach_error", "deadline", "deadline_before_finish", "deadline_at_publish",
                   "finish_running", "finish_restop", "finish_selection_drift",
                   "keep_stopped_unsupported", "restop_keep_stopped_unsupported", "detach_exception",
                   "publish_close_failure", "publish_and_failure_io_failure"}
faults = sorted(successes) + [
    "wrong_source", "wrong_function", "missing_global", "ambiguous_global",
    "wrong_global", "global_symbol_mismatch", "bad_array", "phase_layout", "partial_count_layout",
    "driver_types_missing", "driver_types_ambiguous", "driver_types_duplicate",
    "driver_type_wrong_qualified", "driver_type_unsupported", "driver_type_alias_foreign",
    "wrong_breakpoint", "continue_error", "wrong_reason", "stale_stop",
    "wrong_thread", "duplicate_threads", "missing_threads", "host_thread_id",
    "empty_g", "short_g", "error_g", "nonhex_g", "wrong_pc", "el1", "aarch32",
    "physical_mode", "sysreg_missing", "sysreg_duplicate", "sysreg_width",
    "wrong_pid", "index_only_pid", "wrong_root", "zero_revision", "writer_active",
    "wrong_incarnation", "slot_busy", "slot_generation", "wrong_stack",
    "kernel_elf", "instruction_span", "bad_self", "saved_self_mismatch", "bad_phase",
    "census_partial", "census_wrong_token", "census_changed", "stop_changed",
    "register_changed", "phase_changed", "span_changed", "deadline", "detach_error", "deadline_before_finish", "deadline_at_publish",
    "finish_running", "finish_restop", "finish_selection_drift",
    "keep_stopped_unsupported", "restop_keep_stopped_unsupported", "detach_exception",
    "publish_close_failure", "publish_and_failure_io_failure",
]
expected_reasons = {}
for reason, names in {
    "layout_unavailable": ["wrong_source", "wrong_function", "missing_global", "ambiguous_global", "wrong_global", "global_symbol_mismatch", "bad_array", "phase_layout",
                           "driver_types_missing", "driver_types_ambiguous", "driver_types_duplicate",
                           "driver_type_wrong_qualified", "driver_type_unsupported", "driver_type_alias_foreign",
                           "keep_stopped_unsupported"],
    "state_location_unavailable": ["partial_count_layout", "bad_self", "saved_self_mismatch"],
    "wrong_stop": ["wrong_breakpoint", "wrong_reason"],
    "continue_failed": ["continue_error"],
    "stop_changed": ["stale_stop", "stop_changed"],
    "wrong_thread": ["wrong_thread", "duplicate_threads", "missing_threads", "host_thread_id"],
    "packet_unavailable": ["empty_g", "error_g"],
    "register_unavailable": ["short_g", "nonhex_g"],
    "wrong_execution_state": ["wrong_pc", "el1", "aarch32"],
    "physical_memory_mode_forbidden": ["physical_mode"],
    "sysreg_unavailable": ["sysreg_missing", "sysreg_duplicate", "sysreg_width"],
    "wrong_pid": ["wrong_pid", "index_only_pid"],
    "address_identity_unavailable": ["wrong_root", "zero_revision", "writer_active", "wrong_incarnation"],
    "proc_slot_unavailable": ["slot_busy", "slot_generation", "wrong_stack"],
    "kernel_code_mismatch": ["kernel_elf"],
    "instruction_mismatch": ["instruction_span", "span_changed"],
    "phase_unavailable": ["bad_phase", "phase_changed"],
    "census_unavailable": ["census_partial", "census_wrong_token"],
    "census_changed": ["census_changed"],
    "register_changed": ["register_changed"],
    "deadline_exhausted": ["deadline"],
}.items():
    for name in names:
        assert name not in expected_reasons
        expected_reasons[name] = reason
assert set(expected_reasons) | successes | finish_failures == set(faults)


class Type:
    def __init__(self, name, size, fields=(), element=None, valid=True):
        self.name, self.size, self.fields, self.element, self.valid = name, size, list(fields), element, valid

    def GetCanonicalType(self): return self
    def IsValid(self): return self.valid
    def GetName(self): return self.name
    def GetByteSize(self): return self.size
    def GetNumberOfFields(self): return len(self.fields)
    def GetFieldAtIndex(self, index): return self.fields[index]
    def IsArrayType(self): return self.element is not None
    def GetArrayElementType(self): return self.element
    def IsPointerType(self): return False
    def IsReferenceType(self): return False


def field(name, offset, value):
    return SimpleNamespace(GetName=lambda: name, GetOffsetInBytes=lambda: offset, GetType=lambda: value)


def array(value, count):
    return Type("array", value.size * count, element=value)


def file_spec(path):
    return SimpleNamespace(GetDirectory=lambda: str(pathlib.Path(path).parent),
                           GetFilename=lambda: pathlib.Path(path).name)


def address(value):
    return SimpleNamespace(GetLoadAddress=lambda target: value, GetFileAddress=lambda: value)


for fault in faults:
    events, reads = [], []
    clock = SimpleNamespace(now=0.0)
    process = SimpleNamespace(state=0, stop_id=1, count_reads=0)
    plan = copy.deepcopy(payload["plan"])
    layout_input = {"plan": plan, "user_elf": "/fixture/orchestratoros"}
    a8, a4, ab = Type("core::sync::atomic::AtomicU64", 8), Type("AtomicU32", 4), Type("AtomicBool", 1)
    u8, u4, u2, u1 = Type("u64", 8), Type("u32", 4), Type("u16", 2), Type("bool", 1)
    slots = plan["slot_count"]
    mirror = Type("ExecutionAddressIdentityMirrorV1", slots * 28, [
        field("pids", 0, array(a4, slots)), field("roots", slots * 4, array(a8, slots)),
        field("incarnations", slots * 12, array(a8, slots)), field("controls", slots * 20, array(a8, slots)),
    ])
    entry = Type("ProcEntry", 32, [field("cr3_phys", 0, u8), field("entry", 8, u8),
        field("stack", 16, u8), field("creation_phase", 24, u1)])
    slot = Type("ProcSlot", 64, [field("used", 0, u1), field("generation", 2, u2),
        field("registration_reserved", 4, u1), field("retirement_reserved", 5, u1), field("entry", 8, entry)])
    table = Type("kagiroi_kernel::proc::arch::aarch64::ProcTable", slots * 64 + 8,
                 [field("slots", 0, array(slot, slots)), field("next_hint", slots * 64, u8)])
    cell = Type("UnsafeCell", table.size, [field("value", 0, table)])
    inner = Type("SpinMutex", table.size + 8, [field("lock", 0, ab), field("data", 8, cell)])
    mutex = Type("Mutex", inner.size, [field("phantom", 0, Type("PhantomData", 0)), field("inner", 0, inner)])
    vector = Type("Vec", 24, [field("len", 16, u8)])
    driver_name = "orchestratoros::spawn_server::native_bootstrap::NativeBootstrapDriverV1"
    driver = Type(driver_name, 128,
                  [field("targets", 0, vector), field("phase", 24, Type("NativeBootstrapPhaseV1", 24)), field("next", 48, u8)])
    if fault == "phase_layout":
        driver.fields[1] = field("phase", 32, Type("NativeBootstrapPhaseV1", 24))
    if fault in {"counts_unavailable", "partial_count_layout"}:
        vector.fields = []

    cpu_prefix = "kagiroi_kernel::arch::aarch64::cpu::"
    proc_prefix = "kagiroi_kernel::proc::arch::aarch64::"
    globals_map = {
        cpu_prefix + "CORE_MPIDR": (0x50000000, array(a8, 4)),
        cpu_prefix + "ONLINE_CPU_BITMAP": (0x50000040, a8),
        cpu_prefix + "ONLINE_CPU_TOPOLOGY_SEQUENCE": (0x50000048, a8),
        proc_prefix + "CORE_CURRENT_PID": (0x50000060, array(a4, 4)),
        proc_prefix + "CORE_CURRENT_PID_INITIALIZED": (0x50000080, array(ab, 4)),
        proc_prefix + "PROC_TABLE": (0x50100000, mutex),
        "kagiroi_kernel::proc::execution_address_identity::IDENTITIES": (0x50200000, mirror),
        "kagiroi_kernel::memory::mapping_lease::EXECUTION_ADDRESS_IDENTITIES": (0x50300000, mirror),
    }
    if fault == "bad_array":
        globals_map[cpu_prefix + "CORE_MPIDR"] = (0x50000000, array(a8, 3))
    if fault == "wrong_global":
        globals_map[cpu_prefix + "CORE_MPIDR"] = (0x9000, array(a8, 4))

    class Module:
        def __init__(self, path): self.path = path
        def IsValid(self): return True
        def GetFileSpec(self): return file_spec(self.path)
        def FindSymbols(self, name, kind):
            assert kind == 7
            addr, value_type = globals_map[name]
            if fault == "global_symbol_mismatch": addr += 8
            symbol = SimpleNamespace(IsValid=lambda: True, GetStartAddress=lambda: address(addr),
                                     GetEndAddress=lambda: address(addr + value_type.size))
            return SimpleNamespace(GetSize=lambda: 1,
                GetContextAtIndex=lambda index: SimpleNamespace(GetSymbol=lambda: symbol))
        def FindTypes(self, name):
            assert self.path == "/fixture/orchestratoros"
            assert name == driver_name
            candidates = [driver]
            foreign = Type("foreign::NativeBootstrapDriverV1", driver.size, driver.fields)
            if fault == "driver_types_missing": candidates = []
            elif fault == "driver_types_ambiguous":
                different = Type(driver_name, 160, [field("targets", 0, vector),
                    field("phase", 24, Type("NativeBootstrapPhaseV1", 24)), field("next", 64, u8)])
                candidates = [driver, different]
            elif fault == "driver_types_duplicate": candidates = [driver, driver]
            elif fault == "driver_type_wrong_qualified": candidates = [foreign]
            elif fault == "driver_type_unsupported": candidates = [Type(driver_name, 128, valid=False)]
            elif fault == "driver_type_alias_foreign":
                alias = Type(driver_name, driver.size, driver.fields)
                alias.GetCanonicalType = lambda: foreign
                candidates = [alias]
            elif fault == "irrelevant_driver_type": candidates = [foreign, driver]
            events.append(("driver_type_candidates", len(candidates)))
            return SimpleNamespace(GetSize=lambda: len(candidates), GetTypeAtIndex=lambda index: candidates[index])
        def FindGlobalVariables(self, target, name, limit):
            assert self.path == plan["kernel_path"] and limit == 2
            addr, value_type = globals_map[name]
            size = 0 if fault in {"missing_global", "keep_stopped_unsupported"} else 2 if fault == "ambiguous_global" else 1
            value = SimpleNamespace(IsValid=lambda: True, GetName=lambda: name,
                                    GetAddress=lambda: address(addr), GetType=lambda: value_type)
            return SimpleNamespace(GetSize=lambda: size, GetValueAtIndex=lambda index: value)
        def ResolveFileAddress(self, value):
            assert value == plan["site"]
            line = SimpleNamespace(IsValid=lambda: True, GetLine=lambda: 142,
                GetFileSpec=lambda: file_spec("/foreign/source.rs" if fault == "wrong_source" else plan["source_path"]))
            function = SimpleNamespace(IsValid=lambda: True,
                GetName=lambda: "foreign" if fault == "wrong_function" else "NativeBootstrapDriverV1::service_with",
                GetStartAddress=lambda: address(plan["instruction_address"]),
                GetEndAddress=lambda: address(plan["instruction_address"] + len(bytes.fromhex(plan["instruction_hex"]))))
            return SimpleNamespace(IsValid=lambda: True, GetLineEntry=lambda: line, GetFunction=lambda: function)

    memory = {}
    def put(addr, value, width): memory[addr] = int(value).to_bytes(width, "little")
    for index in range(4):
        put(0x50000000 + index * 8, index, 8)
        put(0x50000060 + index * 4, 1 if index == 0 else 0, 4)
        put(0x50000080 + index, 1, 1)
    put(0x50000040, 15, 8)
    put(0x50000048, 4, 8)
    root = 0x60000000
    for base, revision in [(0x50200000, 3), (0x50300000, 7)]:
        put(base + 4, 1, 4)
        put(base + slots * 4 + 8, root, 8)
        put(base + slots * 12 + 8, revision, 8)
        put(base + slots * 20 + 8, 0, 8)
    put(0x50100000, 0, 1)
    row = 0x50100000 + 8 + 64
    for offset, value, width in [(0,1,1),(2,0,2),(4,0,1),(5,0,1),
                                 (8,root,8),(16,plan["entry"],8),(24,plan["stack_top"],8),(32,plan["committed_phase"],1)]:
        put(row + offset, value, width)
    sp, driver_ptr = plan["stack_base"] + 0x1000, plan["stack_base"] + 0x1100
    put(sp + 8, driver_ptr, 8)
    put(driver_ptr + 24, 6, 4)
    put(driver_ptr + 48, 4, 8)
    put(driver_ptr + 16, 4, 8)
    memory[plan["kernel_code_address"]] = bytes.fromhex(plan["kernel_code_hex"])
    memory[plan["instruction_address"]] = bytes.fromhex(plan["instruction_hex"])
    if fault == "wrong_pid": put(0x50000060, 2, 4)
    if fault == "index_only_pid": put(0x50000060, 4097, 4)
    if fault == "wrong_root": put(0x50200000 + slots * 4 + 8, root + 4096, 8)
    if fault == "zero_revision": put(0x50200000 + slots * 12 + 8, 0, 8)
    if fault == "writer_active": put(0x50200000 + slots * 20 + 8, 1 << 63, 8)
    if fault == "wrong_incarnation": put(0x50300000 + slots * 12 + 8, 0, 8)
    if fault == "slot_busy": put(0x50100000, 1, 1)
    if fault == "slot_generation": put(row + 2, 1, 2)
    if fault == "wrong_stack": put(row + 24, plan["stack_top"] - 16, 8)
    if fault == "kernel_elf": memory[plan["kernel_code_address"]] = b"\x00" * len(memory[plan["kernel_code_address"]])
    if fault == "instruction_span": memory[plan["instruction_address"]] = b"\xff" * len(memory[plan["instruction_address"]])
    if fault == "saved_self_mismatch": put(sp + 8, driver_ptr + 8, 8)
    if fault == "bad_phase": put(driver_ptr + 24, 7, 4)

    core_reads = 0
    def core_packet():
        global core_reads
        core_reads += 1
        if fault == "empty_g": return ""
        if fault == "error_g": return "E14"
        if fault == "short_g": return "00"
        if fault == "nonhex_g": return "x" * 536
        raw = bytearray(268)
        raw[72:80] = (0xdead if fault == "bad_self" else driver_ptr).to_bytes(8, "little")
        raw[248:256] = sp.to_bytes(8, "little")
        pc = plan["site"] + (4 if fault == "wrong_pc" or fault == "register_changed" and core_reads > 1 else 0)
        raw[256:264] = pc.to_bytes(8, "little")
        raw[264:268] = (5 if fault == "el1" else 16 if fault == "aarch32" else 0).to_bytes(4, "little")
        return raw.hex()

    cpu_rows = [{"cpu_index": index, "qom_path": "/machine/cpu[" + str(index) + "]", "mp_affinity": index} for index in range(4)]
    real_link, real_exit = os.link, os._exit
    class DebuggerExit(BaseException):
        pass

    def exit_debugger(code):
        events.append(("exit", code))
        raise DebuggerExit(code)

    class CloseFailure:
        def __init__(self, output): self.output = output
        def __enter__(self): return self.output
        def __exit__(self, *args):
            self.output.close()
            raise OSError("fixture completed write/close failure")

    def output_open(path, *args, **kwargs):
        name = pathlib.Path(path).name
        if name == "failure.json" and fault == "publish_and_failure_io_failure":
            raise OSError("fixture failure channel unavailable")
        output = builtins.open(path, *args, **kwargs)
        if name == "stop.pending.json" and fault in {"publish_close_failure", "publish_and_failure_io_failure"}:
            return CloseFailure(output)
        return output
    def link_request(source, destination, **kwargs):
        result = real_link(source, destination, **kwargs)
        if pathlib.Path(destination).name.startswith("bootstrap-census-request-"):
            request = json.loads(pathlib.Path(destination).read_text())
            stage = request["stage"]
            events.append(("census", stage, process.stop_id))
            reply = dict(request, schema="kagiroi.gdb.bootstrap_census_reply.v1", cpus=copy.deepcopy(cpu_rows),
                         role="diagnostic_fallback", acceptance_eligible=False, release_proof=False)
            if fault == "census_partial": del reply["cpus"]
            if fault == "census_wrong_token": reply["token"] = "foreign"
            if fault == "census_changed" and stage == 2: reply["cpus"][0]["mp_affinity"] = 9
            target = pathlib.Path(destination).with_name("bootstrap-census-reply-" + str(stage) + ".json")
            target.write_text(json.dumps(reply))
            target.chmod(0o600)
            if fault == "stop_changed" and stage == 2: process.stop_id += 1
            if fault == "phase_changed" and stage == 2: put(driver_ptr + 24, 5, 4)
            if fault == "span_changed" and stage == 2: memory[plan["instruction_address"]] = b"\xff" * len(memory[plan["instruction_address"]])
        return result

    class CommandResult:
        def Succeeded(self): return True
        def GetOutput(self): return self.output

    def command(command, result):
        assert command.startswith("process plugin packet send ")
        packet = command[len("process plugin packet send "):]
        events.append(("packet", packet.split(",")[0] if packet.startswith("m") else packet))
        if packet == "?": response = "T05thread:2;" if fault == "wrong_thread" else "T05thread:1;"
        elif packet == "qfThreadInfo":
            response = {"duplicate_threads":"m1,1,3,4", "missing_threads":"m1,2,3", "host_thread_id":"m400,401,402,403"}.get(fault, "m1,2,3,4")
        elif packet == "qsThreadInfo": response = "l"
        elif packet == "Hg1": response = "OK"
        elif packet == "qC": response = "QC1"
        elif packet == "g": response = core_packet()
        elif packet == "qqemu.PhyMemMode": response = "1" if fault == "physical_mode" else "0"
        elif packet.startswith("qXfer:features:read:system-registers.xml:"):
            assert packet == "qXfer:features:read:system-registers.xml:0,400"
            regs = '<reg name="TTBR0_EL1" bitsize="64" regnum="100"/><reg name="TCR_EL1" bitsize="64" regnum="101"/>'
            if fault == "sysreg_missing": regs = ""
            if fault == "sysreg_duplicate": regs += '<reg name="TCR_EL1" bitsize="64" regnum="102"/>'
            if fault == "sysreg_width": regs = regs.replace('bitsize="64"', 'bitsize="32"')
            response = 'l<feature name="org.qemu.gdb.arm.sys.regs">' + regs + '</feature>'
        elif packet == "p64": response = root.to_bytes(8, "little").hex()
        elif packet == "p65": response = (0x80000000).to_bytes(8, "little").hex()
        elif packet.startswith("m"):
            addr, width = (int(part, 16) for part in packet[1:].split(","))
            assert addr in memory and len(memory[addr]) == width, (fault, hex(addr), width)
            reads.append((addr, width))
            response = memory[addr].hex()
        else:
            raise AssertionError((fault, "unadmitted packet", packet))
        result.output = "  packet: " + packet + "\nresponse: " + response + "\n"

    def resume():
        events.append("continue")
        if fault != "stale_stop": process.stop_id = 2
        if fault == "deadline": clock.now = 100000.0
        return SimpleNamespace(Success=lambda: fault != "continue_error")

    def detach(keep_stopped):
        events.append(("detach", keep_stopped))
        if fault == "deadline_at_publish": clock.now = 100000.0
        if fault == "detach_exception": raise RuntimeError("fixture API exception")
        failed = fault == "detach_error" or keep_stopped and fault in {"keep_stopped_unsupported", "restop_keep_stopped_unsupported"}
        return SimpleNamespace(Success=lambda: not failed, GetType=lambda: 1, GetError=lambda: 1)

    breakpoint = SimpleNamespace(GetID=lambda: 1, GetNumLocations=lambda: 1,
        GetLocationAtIndex=lambda index: SimpleNamespace(GetAddress=lambda: address(plan["site"] + (4 if fault == "wrong_breakpoint" else 0))))
    thread = SimpleNamespace(IsValid=lambda: True, GetThreadID=lambda: 1,
        GetStopReason=lambda: 9 if fault == "wrong_reason" else 2,
        GetStopReasonDataAtIndex=lambda index: 1)
    process.GetState = lambda: process.state
    process.GetStopID = lambda: process.stop_id
    process.GetNumThreads = lambda: 4
    process.GetSelectedThread = lambda: thread
    process.Continue = resume
    process.Detach = detach
    lldb = SimpleNamespace(process=process, eStateStopped=0, eStopReasonBreakpoint=2, eSymbolTypeData=7,
        SBFileSpec=lambda value: value, SBCommandReturnObject=CommandResult,
        target=SimpleNamespace(FindModule=lambda path: Module(path), GetNumBreakpoints=lambda: 1,
                               GetBreakpointAtIndex=lambda index: breakpoint),
        debugger=SimpleNamespace(SetAsync=lambda value: None,
                                 GetCommandInterpreter=lambda: SimpleNamespace(HandleCommand=command)))
    fake_time = SimpleNamespace(monotonic=lambda: clock.now, sleep=lambda value: setattr(clock, "now", clock.now + value))
    real_time = sys.modules.get("time")
    sys.modules["time"] = fake_time
    os.link = link_request
    os._exit = exit_debugger
    try:
        with tempfile.TemporaryDirectory(prefix="bootstrap-state-fixture-") as directory:
            namespace = {"lldb":lldb, "gdb_bootstrap_input":layout_input, "open":output_open}
            exec(payload["layout"], namespace)
            if fault == "partial_count_layout" and namespace["gdb_bootstrap_layout"] is not None:
                # A malformed partial optional family must not produce a value.
                namespace["gdb_bootstrap_layout"]["counts"] = [48]
            namespace["gdb_bootstrap_runtime"] = {"root":directory, "plan":plan, "capture_id":"fixture", "remaining_ms":1000}
            exec(payload["observe"], namespace)
            assert not pathlib.Path(directory, "stop.json").exists(), fault
            observed = fault in successes or fault in finish_failures - {"deadline", "keep_stopped_unsupported"}
            assert namespace["gdb_bootstrap_observed"] is observed, (fault, namespace["bootstrap_result"], events)
            if fault in expected_reasons:
                assert namespace["bootstrap_result"]["reason"] == expected_reasons[fault], (fault, namespace["bootstrap_result"], events)
            if expected_reasons.get(fault) == "layout_unavailable":
                assert "continue" not in events and reads == [], fault
            if fault == "deadline_before_finish": clock.now = 100000.0
            if fault == "finish_running": process.state = 1
            if fault in {"finish_restop", "restop_keep_stopped_unsupported"}: process.stop_id += 1
            if fault == "finish_selection_drift": thread.GetThreadID = lambda: 2
            try:
                exec(payload["finish"], namespace)
                assert fault not in finish_failures, fault
            except DebuggerExit as error:
                assert fault in finish_failures and error.args == (78,), (fault, error.args)
            assert namespace["gdb_bootstrap_observed"] is False, fault
            assert namespace["gdb_bootstrap_publish"] is None, fault
            path = pathlib.Path(directory, "stop.json")
            if fault in finish_failures:
                assert not path.exists(), fault
                failure_path = pathlib.Path(directory, "failure.json")
                assert events[-1] == ("exit", 78), fault
                if fault in {"publish_close_failure", "publish_and_failure_io_failure"}:
                    assert json.loads(pathlib.Path(directory, "stop.pending.json").read_text())["status"] == "observed", fault
                if fault == "publish_and_failure_io_failure":
                    assert not failure_path.exists(), fault
                    assert len([event for event in events if isinstance(event, tuple) and event[0] == "detach"]) == 1, fault
                    continue
                failure = json.loads(failure_path.read_text())
                assert len(failure_path.read_bytes()) <= 4096, fault
                assert set(failure) == {"schema", "status", "stage", "reason", "observation_reason", "detach_keep_stopped",
                                       "error_type", "error_code", "role", "acceptance_eligible", "release_proof",
                                       "direct_merge", "runtime_admission_validated"}, (fault, failure)
                assert failure["schema"] == "kagiroi.gdb.bootstrap_service_failure.v1" and failure["status"] == "failed", fault
                assert failure["stage"] == "finish" and failure["role"] == "diagnostic_fallback", fault
                assert not any(failure[name] for name in ["acceptance_eligible", "release_proof", "direct_merge", "runtime_admission_validated"]), fault
                if fault in {"detach_error", "keep_stopped_unsupported", "restop_keep_stopped_unsupported"}:
                    assert failure["reason"] == "detach_failed" and failure["error_type"] == failure["error_code"] == 1, (fault, failure)
                else:
                    reason = "publish_failed" if fault in {"deadline_at_publish", "publish_close_failure"} else "finish_exception" if fault == "detach_exception" else "finish_observation_unavailable"
                    assert failure["reason"] == reason and failure["error_type"] is failure["error_code"] is None, (fault, failure)
                if fault in {"deadline", "deadline_before_finish", "finish_running", "finish_restop", "finish_selection_drift",
                             "keep_stopped_unsupported", "restop_keep_stopped_unsupported"}:
                    assert events[-2] == ("detach", True), fault
                    assert failure["detach_keep_stopped"] is True, fault
                assert len([event for event in events if isinstance(event, tuple) and event[0] == "detach"]) == 1, fault
                assert failure["observation_reason"] == namespace["bootstrap_result"]["reason"], fault
                continue
            assert not pathlib.Path(directory, "failure.json").exists(), fault
            result = json.loads(path.read_text())
            assert len(path.read_bytes()) <= 4096
            assert result["status"] == ("observed" if fault in successes else "unavailable"), (fault, result)
            assert not any(result[name] for name in ["acceptance_eligible", "release_proof", "direct_merge", "runtime_admission_validated", "guest_loaded_code_attested"])
            if fault in successes:
                assert result["capture_family_complete"] and result["register_transport_verified"] and result["same_stop_census_verified"]
                assert result["process"] == {"full_pid":1, "root":root, "address_revision":3, "address_space_incarnation":7}
                assert result["state"]["phase"] == "FinishedWithRejectedTargets"
                assert result["state"]["next"] == result["state"]["len"] == (None if fault == "counts_unavailable" else 4)
                assert [(event[0], event[1]) for event in events if isinstance(event, tuple) and event[0] == "census"] == [("census",1),("census",2)]
                assert core_reads == 2 and events[-1] == ("detach", False)
                assert result["memory_bytes_read"] == sum(width for _, width in reads) <= 4096
            else:
                assert all(result[name] is None for name in ["cpu", "process", "instruction", "state", "stop_id"])
                assert result["capture_family_complete"] is False and events[-1] == ("detach", True)
                assert (driver_ptr + 100, 8) not in reads
                if fault in {"wrong_pid", "index_only_pid", "wrong_root", "writer_active", "kernel_elf", "instruction_span"}:
                    assert not any(plan["stack_base"] <= addr < plan["stack_top"] for addr, _ in reads), (fault, reads)
    finally:
        os.link = real_link
        os._exit = real_exit
        if real_time is None: sys.modules.pop("time", None)
        else: sys.modules["time"] = real_time
