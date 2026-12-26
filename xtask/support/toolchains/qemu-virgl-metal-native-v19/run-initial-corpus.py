#!/usr/bin/env python3
"""Compile the production initial-identity helper; no GL/EGL/guest work."""
from pathlib import Path
import importlib.util
import json
import subprocess

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("native_build_fixed", HERE / "build-fixed.py")
build = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build)
build.validate()
directory = build.OUT / "sources/qemu/ui"
output = build.OUT / "initial-corpus"
output.mkdir(exist_ok=False)
binary = output / "initial-fixtures"
argv = ["/usr/bin/clang", "-std=c11", "-Wall", "-Wextra", "-Werror",
        "-I" + str(directory), str(HERE / "initial-corpus.c"), "-o", str(binary)]
subprocess.run(argv, check=True)
for case in range(8):
    subprocess.run([str(binary), str(case)], timeout=3, check=True)
    print("initial_fixture_pass=" + str(case), flush=True)
build.validate()
record = {"schema": "kagiroi.cocoa_native_shared_initial_identity_corpus.v1",
          "role": "diagnostic_fallback", "cases_passed": 8,
          "production_headers_sha256": {
              name: build.sha(directory / name) for name in
              ("cocoa-native-initial-identity.h", "cocoa-native-context-ledger.h")},
          "binary_sha256": build.sha(binary),
          "fixture_sha256": build.sha(HERE / "initial-corpus.c"), "compiler_argv": argv,
          "egl_gl_calls_made": False, "same_original_short_circuit_and_call_order_tested": True,
          "actual_gpu_work": False, "guest_started": False,
          "acceptance_eligible": False, "release_proof": False, "direct_merge": False}
(output / "result.json").write_text(json.dumps(record, indent=2) + "\n")
