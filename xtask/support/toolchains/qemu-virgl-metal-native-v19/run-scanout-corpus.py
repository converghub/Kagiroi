#!/usr/bin/env python3
"""Compile the CREATE_2D args before and after the scanout fix, without a renderer or GPU."""
from pathlib import Path
import importlib.util
import json
import subprocess

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('native_build_fixed', HERE / 'build-fixed.py')
build = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build)

def creator_statements(path):
    text = path.read_text()
    marker = 'static void virgl_cmd_create_resource_2d('
    if text.count(marker) != 1:
        raise ValueError('scanout_actual_creator_missing_or_duplicate')
    function = text.split(marker, 1)[1].split('static void virgl_cmd_create_resource_3d(', 1)[0]
    begin = function.index('    args')
    end = function.index('    virgl_renderer_resource_create(&args, NULL, 0);', begin)
    statements = function[begin:end]
    if not statements.strip() or 'return' in statements:
        raise ValueError('scanout_actual_args_block_invalid')
    return statements

def shim(name, statements):
    return ('#define VIRGL_RENDERER_UNSTABLE_APIS\n'
            '#include <virglrenderer.h>\n'
            '#include "hw/virtio/virtio-gpu-2d-scanout.h"\n'
            '#define VIRTIO_GPU_RESOURCE_FLAG_Y_0_TOP 1\n'
            'struct virgl_renderer_resource_create_args ' + name +
            '(uint32_t resource, uint32_t format, uint32_t width, uint32_t height) {\n'
            '    struct {uint32_t resource_id, format, width, height;} c2d = '
            '{resource, format, width, height};\n'
            '    struct virgl_renderer_resource_create_args args;\n' + statements +
            '    return args;\n}\n')

def main():
    build.validate()
    source = build.OUT / 'sources/qemu'
    actual = source / 'hw/display/virtio-gpu-virgl.c'
    latest = json.loads((HERE / 'content-corrections.json').read_text())
    actual_binding = next(row for row in latest['files'] if row['relative_path'] == 'hw/display/virtio-gpu-virgl.c')
    if build.sha(actual) != actual_binding['postimage_sha256']:
        raise ValueError('scanout_actual_source_binding_mismatch')
    output = build.OUT / 'scanout-corpus'
    output.mkdir(exist_ok=False)
    old = build.before_correction('scanout-corrections', 'hw/display/virtio-gpu-virgl.c',
                                  output / 'before-scanout')
    new_shim = output / 'production-args.c'
    old_shim = output / 'before-args.c'
    new_shim.write_text(shim('production_2d_args', creator_statements(actual)))
    old_shim.write_text(shim('before_2d_args', creator_statements(old)))
    binary = output / 'scanout-fixtures'
    header = source / 'include/hw/virtio/virtio-gpu-2d-scanout.h'
    virgl_header = build.PREFIX / 'include/virgl/virglrenderer.h'
    version_header = virgl_header.with_name('virgl-version.h')
    argv = ['/usr/bin/clang', '-std=c11', '-Wall', '-Wextra', '-Werror',
            '-I' + str(source / 'include'), '-I' + str(virgl_header.parent),
            str(HERE / 'scanout-corpus.c'), str(new_shim), str(old_shim), '-o', str(binary)]
    subprocess.run(argv, check=True, timeout=30)
    for case in range(4):
        subprocess.run([str(binary), str(case)], check=True, timeout=3)
    build.validate()
    paths = [actual, old, header, virgl_header, version_header, HERE / 'scanout-corpus.c',
             Path(__file__), new_shim, old_shim, binary]
    record = {'schema': 'kagiroi.qemu_actual_2d_native_scanout_args_corpus.v1',
              'cases_passed': 4, 'render_target_only_rejected': True,
              'actual_creator_statements_compiled': True, 'compiler_argv': argv,
              'other_resource_fields_preserved': True,
              'files': {str(p.relative_to(build.ROOT)): build.sha(p) for p in paths},
              'actual_renderer_or_gpu_work': False, 'guest_started': False,
              'acceptance_eligible': False, 'release_proof': False, 'direct_merge': False}
    with (output / 'result.json').open('x') as stream:
        json.dump(record, stream, indent=2)
        stream.write('\n')
    print(json.dumps({'cases_passed': 4, 'render_target_only_rejected': True}))

if __name__ == '__main__':
    main()
