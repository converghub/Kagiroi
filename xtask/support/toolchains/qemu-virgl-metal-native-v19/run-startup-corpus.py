#!/usr/bin/env python3
"""The actual shared one-shot startup predicate; no app or guest is launched."""
from pathlib import Path
import importlib.util
import json
import subprocess

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('native_build_fixed', HERE / 'build-fixed.py')
build = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build)
build.validate()
source = build.OUT / 'sources/qemu/ui'
manifest = json.loads((HERE / 'visible-startup-corrections.json').read_text())
latest={(row['project'],row['relative_path']):row for row in manifest['files'] + json.loads((HERE/'front-regardless-corrections.json').read_text())['files']}
for row in latest.values():
    if build.sha(build.OUT / 'sources' / row['project'] / row['relative_path']) != row['postimage_sha256']:
        raise SystemExit('startup_actual_source_binding_mismatch')
out = build.OUT / 'startup-corpus'
out.mkdir(exist_ok=False)
binary = out / 'startup-fixtures'
prior = build.before_correction('visible-startup-corrections', 'ui/cocoa-startup-window.h',
                                out / 'before-visible-startup')
argv = ['/usr/bin/clang', '-std=c11', '-Wall', '-Wextra', '-Werror',
        '-DPRIOR_STARTUP_HEADER="' + str(prior) + '"', '-I' + str(source), str(HERE / 'startup-corpus.c'), '-o', str(binary)]
subprocess.run(argv, check=True, timeout=20)
for case in range(5):
    subprocess.run([str(binary), str(case)], check=True, timeout=3)
build.validate()
files = [source/'cocoa.m', source/'cocoa-startup-window.h', HERE/'startup-corpus.c',
         Path(__file__), prior, binary]
result = {'schema':'kagiroi.cocoa_owned_startup_ordering_corpus.v1', 'cases_passed':5,
          'compiler_argv':argv,'files':{str(p.relative_to(build.ROOT)):build.sha(p) for p in files},
          'request_is_not_activation_or_visibility_proof':True,'inactive_old_control_rejected':True,'display_independent_of_activation':True,'no_app_launched':True,
          'guest_started':False,'acceptance_eligible':False,'release_proof':False,'direct_merge':False}
with (out/'result.json').open('x') as stream:
    json.dump(result, stream, indent=2)
    stream.write('\n')
print(json.dumps({'cases_passed':5,'result':str(out/'result.json')}))
