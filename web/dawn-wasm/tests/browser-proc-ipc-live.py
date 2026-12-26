"""Run the packaged Wasm process/IPC tests on a private copy of the current build."""
import base64
import hashlib
import json
import re
import runpy
import shutil
import subprocess
import sys
import tempfile
from html.parser import HTMLParser
from pathlib import Path
from uuid import UUID

ROOT = Path(__file__).resolve().parents[3]
ENGINES = ('chromium', 'webkit')
packaged_path = runpy.run_path(str(ROOT / 'scripts/kagiroi_browser_full_boot.py'))['packaged_path']


def check(ok, reason):
    if not ok:
        raise ValueError(reason)


def read(path):
    return json.loads(path.read_bytes())


def sha(path):
    h = hashlib.sha256()
    with path.open('rb') as source:
        for block in iter(lambda: source.read(1024 * 1024), b''):
            h.update(block)
    return h.hexdigest()


class Entry(HTMLParser):
    def __init__(self):
        super().__init__()
        self.redirects = []

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == 'meta' and attrs.get('http-equiv', '').lower() == 'refresh':
            self.redirects.append(attrs.get('content', ''))


def snapshot(wasm, dest, source):
    site = wasm / 'dawn'
    entry = Entry()
    page = (site / 'index.html').read_bytes()
    entry.feed(page.decode())
    check(len(entry.redirects) == 1, 'expected one public entry')
    match = re.fullmatch(r'0;url=\./([a-f0-9]{64})/', entry.redirects[0], re.I)
    check(match, 'unbound public entry')
    generation = match[1]
    root = (site / generation).resolve()
    check(root == site.resolve() / generation, 'indirect browser generation')
    target = dest / generation
    target.mkdir()
    (dest / 'index.html').write_bytes(page)
    inventory = root / 'assets.json'
    check(inventory.resolve() == inventory and sha(inventory) == generation, 'wrong browser inventory')
    shutil.copyfile(inventory, target / 'assets.json')
    check(sha(target / 'assets.json') == generation, 'changed browser inventory')
    for name, expected in read(target / 'assets.json').items():
        parts = name.split('/')
        check(all(p not in ('', '.', '..') for p in parts) and name != 'assets.json', 'invalid inventory path')
        path = root / name
        check(path == path.resolve() and path.is_file(), 'missing or indirect browser asset')
        saved = target / name
        saved.parent.mkdir(exist_ok=True, parents=True)
        shutil.copyfile(path, saved)
        check(sha(saved) == expected, 'wrong packaged bytes: ' + name)

    report = read(wasm / 'browser-system/build-report.json')
    system = read(target / 'system.json')
    revision = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
    check(system['source_revision'] == revision and system['source_generation'] == report['source_generation'] == source,
          'stale browser package or compiler source')
    check(report['target'] == 'wasm32-unknown-unknown' and report['compiled_all'] is True
          and system['compiled_all'] is True and system['full_boot_verified'] is False, 'incomplete browser build')
    images = {r['image']: r for r in system['targets']}
    expected_images = [r['image'] for r in report['targets']]
    check(len(images) == len(system['targets']) == len(expected_images) == len(set(expected_images))
          and set(images) == set(expected_images) and {'kagiroi_kernel','orchestratoros','proc_ipc_demo'} <= set(images),
          'missing or duplicate browser build target')
    for row in report['targets']:
        name = row['image']
        check(name.isidentifier() and row['state'] == images[name]['state'] == 'compiled_with_entry'
              and row['entry'] == images[name]['entry'], 'uncompiled browser target')
        obj = wasm / 'browser-system/objects' / Path(row['artifact']).name
        check(obj.resolve() == Path(row['artifact']) and obj == obj.resolve(), 'compiler object outside the local store')
        digest = sha(obj)
        packed = target / packaged_path(name)
        desc = images[name]['module']
        check(obj.name == digest + '.wasm' and sha(packed) == digest and desc['size'] == packed.stat().st_size
              and desc['integrity'] == 'sha256-' + base64.b64encode(bytes.fromhex(digest)).decode(),
              'compiler object differs from package: ' + name)
    return generation, set(images), revision


def observe(record, generation, images):
    check(record['role'] == 'diagnostic_fallback' and record['acceptance_eligible'] is False
          and record['release_proof'] is False and set(record['compiled_targets']) == images, 'incorrect runtime target roster')
    ipc = record['proc_ipc']
    check(ipc['generation'] == generation and str(UUID(ipc['boot'])) == ipc['boot'] and len(ipc['runs']) == 2,
          'wrong runtime generation or number of process observations')
    rows = [run[-1] for run in ipc['runs']]
    for row in rows:
        check(row['schema'] == 'kagiroi.proc_ipc_run.v1' and row['app'] == 'proc_ipc_demo'
              and row['boot'] == ipc['boot'] and row['generation'] == generation and row['reply'] == 'pong'
              and row['receiver_adopted'] == 1 and row['app_returns'] == [0]
              and row['exit'] == {'code': 0, 'reaped': True, 'reaped_again': -2}, 'missing process reply or reap')
    a, b = rows
    check(a['pid'] != b['pid'] and a['slot'] == b['slot'] and a['pid_generation'] != b['pid_generation']
          and a['request'] != b['request'] and (a['kernel_accepted'], a['kernel_refused']) == (2,0)
          and (b['kernel_accepted'], b['kernel_refused']) == (1,1), 'stale or repeated notification was not exercised')
    return ipc['boot']


def handover(record, generation):
    modes = {}
    services = ['storage', 'display.core', 'display.interactive', 'wayland.session', 'diagnostics', 'network']
    for mode, field in [('normal', 'boot_record'), ('recovery', 'recovery_boot_record')]:
        row = record[field]
        steps, page = row['steps'], row['page']
        check(page['mode'] == mode and page['generation'] == generation and row['failed_stage'] is None
              and row['operable'] is True and row['units_live'] == 7 and page['halted'] is None
              and page['workers_created'] == ['storage', 'display'] and page['workers_live'] == 2
              and steps[0]['step'] == 'handover' and steps[0]['first_unit'] == 1
              and [s['service'] for s in steps if s['step'] == 'started'] == services
              and any(s.get('name') == 'wayland_window_mapped' for s in steps)
              and any(s['step'] == 'session_client_ended' and s.get('outcome') == 0 for s in steps),
              'incomplete browser boot handover: ' + mode)
        expected = [('handover', None)]
        for service in services:
            expected.append(('requested', service))
            if service == 'display.interactive':
                expected.append(('milestone', 'storage_mounted'))
            if service == 'wayland.session':
                expected.append(('session_client', 'wayland_probe_xdg_toplevel'))
            expected.append(('started', service))
            if service == 'wayland.session':
                expected.extend([('milestone','wayland_window_mapped'),('session_client_ended',None)])
        if mode == 'normal':
            expected.extend([('first_app','wayland_probe_xdg_toplevel'),('first_app_ended',None)])
        check([(s['step'],s.get('service') or s.get('name') or s.get('app')) for s in steps] == expected
              and [s['seq'] for s in steps] == list(range(1,len(expected)+1)), 'incorrect browser handover order')
        if mode == 'normal':
            check(steps[-2]['step'] == 'first_app' and steps[-1]['step'] == 'first_app_ended'
                  and steps[-2]['unit'] == steps[-1]['unit'] and steps[-1]['outcome'] == 0,
                  'first browser application did not exit')
        modes[mode] = page['kernel_boot']
        check(str(UUID(modes[mode])) == modes[mode], 'invalid browser boot ID')
    check(modes['normal'] != modes['recovery'], 'reused normal and recovery boot')
    return modes


def capture(wasm, out, source):
    out.mkdir()
    observations = {}
    with tempfile.TemporaryDirectory(prefix='browser-live-', dir=out) as temp:
        snapshot_dir = Path(temp)
        generation, images, revision = snapshot(wasm, snapshot_dir, source)
        with (out/'server.log').open('x') as log:
            server = subprocess.Popen([sys.executable, '-I', '-S', ROOT/'scripts/serve_dawn_web.py',
                                       '--directory', snapshot_dir, '--port', '0'], stdout=subprocess.PIPE, stderr=log, text=True)
            try:
                url = server.stdout.readline().strip()
                check(re.fullmatch(r'http://127\.0\.0\.1:[0-9]+/', url), 'no loopback browser server')
                for engine in ENGINES:
                    record = out/(engine + '.json')
                    with record.open('x') as dest, (out/(engine+'.log')).open('x') as errors:
                        subprocess.run(['node', ROOT/'scripts/dawn_web_browser_test.mjs', url, engine],
                                       cwd=ROOT, stdout=dest, stderr=errors, check=True, timeout=360)
                    observed = read(record)
                    boot = observe(observed, generation, images)
                    observations[engine] = {'boot': boot, 'record_sha256': sha(record),
                                            'handover': handover(observed, generation)}
            finally:
                server.terminate()
                server.wait(timeout=10)
    check(len({r['boot'] for r in observations.values()}) == len(ENGINES), 'reused browser boot')
    return {'schema':'kagiroi.browser_proc_ipc_live.v1','source_generation':source,'source_revision':revision,
            'package_generation':generation,'browsers':observations,'compiled_images':sorted(images),
            'role':'diagnostic_fallback','acceptance_eligible':False,'release_proof':False}


if __name__ == '__main__':
    wasm, out, source = sys.argv[1:]
    result = capture(Path(wasm).resolve(), Path(out).resolve(), source)
    with (Path(out)/'witness.json').open('x') as f:
        json.dump(result, f, sort_keys=True)
