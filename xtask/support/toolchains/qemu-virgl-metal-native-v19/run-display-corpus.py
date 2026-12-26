#!/usr/bin/env python3
"""Compile the same selector header used by actual Cocoa EGL initialization."""
from pathlib import Path
import importlib.util
import json
import subprocess
HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("native_build_fixed", HERE / "build-fixed.py")
build = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build)
build.validate()
header = build.OUT / "sources/qemu/ui/cocoa-native-display-selection.h"
output = build.OUT / "display-corpus"
output.mkdir(exist_ok=False)
binary = output / "display-fixtures"
argv = ["/usr/bin/clang", "-std=c11", "-Wall", "-Wextra", "-Werror",
        "-I" + str(header.parent), "-I" + str(build.PREFIX / "include"), "-I" + str(build.ANGLE_INCLUDE),
        str(HERE / "display-corpus.c"), "-o", str(binary)]
subprocess.run(argv, check=True)
for case in range(2):
    subprocess.run([str(binary), str(case)], timeout=3, check=True)
build.validate()
record = {"schema": "kagiroi.cocoa_native_display_selector_corpus.v1",
          "role": "diagnostic_fallback", "cases_passed": 2,
          "production_header_sha256": build.sha(header), "binary_sha256": build.sha(binary),
          "fixture_sha256": build.sha(HERE / "display-corpus.c"), "compiler_argv": argv,
          "platform_api_calls_per_case": 1, "default_display_calls_per_case": 0,
          "failure_returns_no_display": True, "actual_egl_execution": False,
          "actual_gpu_work": False, "guest_started": False,
          "acceptance_eligible": False, "release_proof": False, "direct_merge": False}
(output / "result.json").write_text(json.dumps(record, indent=2) + "\n")
