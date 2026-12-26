#!/usr/bin/env python3
"""Compile the actual shared tracker/Blocks helpers without GPU/display work."""
from pathlib import Path
import importlib.util, json, subprocess
HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('native_build_fixed', HERE / 'build-fixed.py')
build = importlib.util.module_from_spec(spec); spec.loader.exec_module(build)
build.validate()
source = build.OUT / 'sources/qemu'
out = build.OUT / 'present-corpus'; out.mkdir(exist_ok=False)
common = ['/usr/bin/clang', '-std=c11', '-Wall', '-Wextra', '-Werror',
          '-I'+str(source/'include'), '-I'+str(source/'ui')]
argv = common + [str(HERE/'present-corpus.c'), '-o', str(out/'tracker-fixtures')]
subprocess.run(argv, check=True)
for case in range(40):
    subprocess.run([str(out/'tracker-fixtures'), str(case)], timeout=3, check=True)
blocks_argv = common + ['-fblocks', '-fsanitize=address',
    str(HERE/'present-blocks-corpus.m'), '-framework', 'Foundation',
    '-framework', 'Metal', '-framework', 'QuartzCore', '-o', str(out/'blocks-fixtures')]
subprocess.run(blocks_argv, check=True)
subprocess.run([str(out/'blocks-fixtures')], timeout=10, check=True)
build.validate()
paths = [source/'include/ui/cocoa-window-present.h', source/'ui/cocoa-window-present-blocks.h',
         HERE/'present-corpus.c', HERE/'present-blocks-corpus.m',
         out/'tracker-fixtures', out/'blocks-fixtures']
record = {'schema':'kagiroi.cocoa_window_present_shared_corpus.v1',
    'cases_passed':42,'tracker_cases':40,'production_blocks_callback_orders':2,
    'compiler_argv':[argv,blocks_argv],
    'files':{str(p.relative_to(build.ROOT)):build.sha(p) for p in paths},
    'actual_display_gpu_work':False,'guest_started':False,
    'acceptance_eligible':False,'release_proof':False,'direct_merge':False}
(out/'result.json').write_text(json.dumps(record,indent=2)+'\n')
print(json.dumps(record))
