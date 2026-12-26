#!/usr/bin/env python3
"""Actual GPU checks of the exact production scanout helper, without a window."""
from pathlib import Path
import importlib.util, json, subprocess, time
HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('native_build_fixed', HERE / 'build-fixed.py')
build = importlib.util.module_from_spec(spec); spec.loader.exec_module(build)
build.validate()
source = build.OUT / 'sources/qemu/ui'
out = build.OUT / 'metal-corpus'; out.mkdir(exist_ok=False)
paths = [source / 'cocoa-metal-scanout.h', HERE / 'metal-scanout-corpus.m', Path(__file__)]
initial = {str(p.relative_to(build.ROOT)): build.sha(p) for p in paths}
argv = ['/usr/bin/clang', '-std=c11', '-fblocks', '-Wall', '-Wextra', '-Werror',
        '-I' + str(source), str(HERE / 'metal-scanout-corpus.m'),
        '-framework', 'Foundation', '-framework', 'Metal', '-o', str(out / 'metal-fixtures')]
started=time.monotonic_ns()
subprocess.run(argv,check=True,timeout=30)
result=subprocess.run([str(out/'metal-fixtures')],stdout=subprocess.PIPE,check=False,timeout=15)
with (out/'actual-gpu.json').open('xb') as stream:stream.write(result.stdout)
if result.returncode:raise SystemExit(result.returncode)
actual=json.loads(result.stdout)
if actual.get('cases_passed') != 12 or actual.get('device_registry_id') != 4294968567 or any(actual.get(k) is not False for k in ('acceptance_eligible','release_proof','direct_merge','guest_started')):
    raise SystemExit('metal_scanout_gpu_result_binding_invalid')
build.validate()
if initial != {str(p.relative_to(build.ROOT)):build.sha(p) for p in paths}:
    raise SystemExit('metal_scanout_gpu_inputs_changed')
paths += [out/'metal-fixtures', out/'actual-gpu.json']
record={'schema':'kagiroi.cocoa_metal_scanout_shared_gpu_corpus.v1','cases_passed':actual['cases_passed'],
        'compiler_argv':argv,'elapsed_ns':time.monotonic_ns()-started,'device_registry_id':actual['device_registry_id'],
        'full_rgba_output_exact':True,'full_output_dimensions':[1280,720],'both_y0_top_flags':True,
        'nonzero_crop':[3,2,4,3],'crop_backing_dimensions':[9,7],'old_straight_blit_rejected':True,
        'files':{str(p.relative_to(build.ROOT)):build.sha(p) for p in paths},
        'actual_display_gpu_work':True,'guest_started':False,'acceptance_eligible':False,'release_proof':False,'direct_merge':False}
with (out/'result.json').open('x') as stream:json.dump(record,stream,indent=2);stream.write('\n')
print(json.dumps({'cases_passed':actual['cases_passed'],'actual_gpu':True,'result':str(out/'result.json')}))
