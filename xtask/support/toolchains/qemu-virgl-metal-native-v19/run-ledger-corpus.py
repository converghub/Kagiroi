#!/usr/bin/env python3
"""Exercise the same private ledger header compiled by production Cocoa."""
from pathlib import Path
import importlib.util
import json
import subprocess

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("native_build_fixed", HERE / "build-fixed.py")
build = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build)
build.validate()
source = build.OUT / "sources/qemu/ui/cocoa-native-context-ledger.h"
output = build.OUT / "ledger-corpus"
output.mkdir(exist_ok=False)
binary = output / "ledger-fixtures"
argv = ["/usr/bin/clang", "-std=c11", "-Wall", "-Wextra", "-Werror",
        "-I" + str(source.parent), str(HERE / "ledger-corpus.c"), "-o", str(binary)]
subprocess.run(argv, check=True)
for case in range(20):
    subprocess.run([str(binary), str(case)], timeout=3, check=True)
    print("ledger_fixture_pass=" + str(case), flush=True)
old_header = build.before_correction("retire-corrections", "ui/cocoa-native-context-ledger.h",
                                     output / "before-retire")
old_binary = output / "old-ledger-negative-control"
old_argv = ["/usr/bin/clang", "-std=c11", "-Wall", "-Wextra", "-Werror",
            "-I" + str(old_header.parent), str(HERE / "ledger-corpus.c"), "-o", str(old_binary)]
subprocess.run(old_argv, check=True)
old_result = subprocess.run([str(old_binary), "15"], timeout=3, capture_output=True, text=True)
old_state = json.loads(old_result.stdout)
if old_result.returncode != 41 or old_state != {"case": 15, "invalid": True, "cookie": 1, "lookup_cookie": 0, "state_unchanged": False}:
    raise SystemExit("old_null_retire_negative_control_did_not_reject")
new_result = subprocess.run([str(binary), "15"], timeout=3, capture_output=True, text=True, check=True)
new_state = json.loads(new_result.stdout)
if new_state != {"case": 15, "invalid": False, "cookie": 1, "lookup_cookie": 1, "state_unchanged": True}:
    raise SystemExit("new_null_retire_control_did_not_preserve")
build.validate()
record = {"schema": "kagiroi.cocoa_native_shared_ledger_corpus.v1",
          "role": "diagnostic_fallback", "cases_passed": 20,
          "production_header_sha256": build.sha(source), "binary_sha256": build.sha(binary),
          "fixture_sha256": build.sha(HERE / "ledger-corpus.c"), "compiler_argv": argv,
          "old_header_negative_control": {"header_path": str(old_header), "header_sha256": build.sha(old_header),
              "compiler_argv": old_argv, "binary_sha256": build.sha(old_binary),
              "expected_exit_code": 41, "actual_exit_code": old_result.returncode, "state": old_state},
          "new_header_same_sequence": {"exit_code": new_result.returncode, "state": new_state},
          "caller_path": "modeled unused-blitter reset; production private ledger body compiled",
          "actual_qemu_reset_call_observed": False,
          "actual_gpu_work": False, "guest_started": False,
          "acceptance_eligible": False, "release_proof": False, "direct_merge": False}
(output / "result.json").write_text(json.dumps(record, indent=2) + "\n")
