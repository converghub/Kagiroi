#!/usr/bin/env python3
"""Compile and run fixed production-observer fixtures, never a QEMU guest."""
from pathlib import Path
import json
import subprocess
import importlib.util

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("native_build_fixed", HERE / "build-fixed.py")
build = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build)
build.validate()
source = build.OUT / "sources/virglrenderer"
output = build.OUT / "native-corpus"
output.mkdir(exist_ok=True)
binary = output / "observer-fixtures"
subprocess.run(["/usr/bin/clang", "-std=c11", "-Wall", "-Wextra", "-Werror", "-pthread",
    "-I" + str(source / "src"), "-I" + str(source / "src/gallium/auxiliary"),
    "-I" + str(source / "src/gallium/include"), "-I" + str(build.OUT / "build/virglrenderer"),
    "-I" + str(source / "src/mesa"), "-I" + str(source / "src/mesa/compat"),
    "-imacros", str(build.OUT / "build/virglrenderer/config.h"), "-DHAVE_CONFIG_H=1",
    "-I" + str(build.PREFIX / "include"), str(HERE / "native-corpus.c"),
    str(source / "src/vrend/vrend_native_observation.c"), "-o", str(binary)], check=True)
for case in range(15):
    subprocess.run([str(binary), str(case)], timeout=3, check=True)
    print("observer_fixture_pass=" + str(case), flush=True)
build.validate()
record = {"schema": "kagiroi.native_observer_corpus.v1", "cases_passed": 15,
          "observer_sha256": build.sha(source / "src/vrend/vrend_native_observation.c"),
          "binary_sha256": build.sha(binary), "actual_gpu_work": False,
          "acceptance_eligible": False, "release_proof": False, "direct_merge": False}
(output / "result.json").write_text(json.dumps(record, indent=2) + "\n")
