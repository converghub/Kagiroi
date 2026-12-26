#!/usr/bin/env python3
"""Compile actual content/viewport helpers; no guest or display effects."""
from pathlib import Path
import importlib.util,json,subprocess
HERE=Path(__file__).resolve().parent
spec=importlib.util.spec_from_file_location("native_build_fixed",HERE/"build-fixed.py")
build=importlib.util.module_from_spec(spec);spec.loader.exec_module(build)
build.validate()
source=build.OUT/"sources/qemu"
out=build.OUT/"content-corpus";out.mkdir(exist_ok=False)
argv=["/usr/bin/clang","-std=c11","-Wall","-Wextra","-Werror","-I"+str(source/"include"),
      str(HERE/"content-corpus.c"),"-o",str(out/"content-fixtures")]
subprocess.run(argv,check=True,timeout=30)
for case in range(13):subprocess.run([str(out/"content-fixtures"),str(case)],check=True,timeout=3)
build.validate()
paths=[HERE/"content-corpus.c",Path(__file__),source/"include/ui/cocoa-window-content.h",
       source/"include/ui/cocoa-guest-viewport.h",out/"content-fixtures"]
result={"schema":"kagiroi.cocoa_window_content_shared_corpus.v1","cases_passed":13,"compiler_argv":argv,
        "files":{str(p.relative_to(build.ROOT)):build.sha(p) for p in paths},
        "actual_display_gpu_work":False,"guest_started":False,"acceptance_eligible":False,"release_proof":False,"direct_merge":False}
(out/"result.json").write_text(json.dumps(result,indent=2)+"\n")
print(json.dumps({"cases_passed":13}))
