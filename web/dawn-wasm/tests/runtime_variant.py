"""Build and exercise a private, loopback-only pair of Wasm code variants."""
import argparse
from functools import partial
import hashlib
import json
from pathlib import Path
import runpy
import shutil
import subprocess
import tempfile
import threading

ROOT = Path(__file__).resolve().parents[3]
WEB = ROOT / 'web/dawn-wasm'
PACKAGE = runpy.run_path(str(ROOT/'scripts/package_dawn_web.py'))
SERVER = runpy.run_path(str(ROOT/'scripts/serve_dawn_web.py'))
FLAGS = dict(role='diagnostic_fallback', acceptance_eligible=False, release_proof=False, direct_merge=False)
PASSES = ['--optimize-instructions', '--local-cse', '--simplify-locals', '--coalesce-locals', '--vacuum']
TESTS = ['runtime_variant.py','city-continuity.mjs','city-kernel-live-browser.mjs',
         'city-kernel-failover-browser.mjs','city-faults.mjs','city-write-loss-browser.mjs']


def trial_sources():
    return {name: PACKAGE['digest'](WEB/'tests'/name) for name in TESTS}


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def build(original, directory, optimizer):
    # Never mutate a retained bundle. Bind current site sources and the exact
    # retained provision of Wasm in a new private inventory.
    require(not any(p.is_symlink() for p in original.rglob('*')), 'linked package member')
    inventory = PACKAGE['inventory']
    assets = inventory(original)
    require(assets.pop('assets.json') == original.name and
            json.loads((original/'assets.json').read_bytes()) == assets, 'invalid package inventory')
    version = subprocess.check_output([optimizer,'--version'], timeout=10, text=True)
    require(version.split()[:3] == ['wasm-opt','version','132'], 'expected Binaryen 132')
    modules = json.loads((original/'modules.json').read_bytes())
    require(modules['linux_userland'] is False and 'local_handoff' not in modules, 'expected unmodified lite bundle')
    site = WEB/'site'
    overlay = inventory(site)
    require(not any(name.endswith(('.wasm','.pack')) or name in ('modules.json','assets.json')
                    for name in overlay), 'unexpected build output in site')
    stage = directory/'private'
    shutil.copytree(original, stage)
    shutil.copytree(site, stage, dirs_exist_ok=True)
    (stage/'assets.json').unlink()
    require(inventory(stage) == {**assets,**overlay}, 'staging changed the inputs')
    profile = dict(schema='kagiroi.web.local_handoff.v1', compiler='binaryen-132-local')
    for name in ('kernel','orchestrator','display','storage'):
        parent = stage/(name+'.wasm')
        child = stage/(name+'-local.wasm')
        identity = PACKAGE['describe_file'](parent)
        require(all(modules[name][k] == v for k,v in identity.items()) and not child.exists(),
                'wrong boot module')
        subprocess.run([optimizer, parent, *PASSES, '-o', child], check=True, timeout=60)
        PACKAGE['check_public_module'](child)
        profile[name] = dict(parent=identity['integrity'], **PACKAGE['describe_file'](child))
        require(profile[name]['integrity'] != identity['integrity'], 'unchanged executable')
    modules['local_handoff'] = profile
    (stage/'modules.json').write_text(json.dumps(modules, sort_keys=True))
    manifest = json.dumps(inventory(stage), sort_keys=True).encode()
    generation = hashlib.sha256(manifest).hexdigest()
    (stage/'assets.json').write_bytes(manifest)
    stage.rename(directory/generation)
    return dict(**FLAGS, generation=generation, retained=original.name, profile=profile, tests=trial_sources(),
                optimizer_sha256=PACKAGE['digest'](optimizer), passes=PASSES, site=overlay)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--lite', required=True, type=Path)
    parser.add_argument('--wasm-opt', required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path)
    parser.add_argument('--record', action='store_true',
                        help='Record the failover trial at a readable pace in continuity.webm')
    args = parser.parse_args()
    args.out.mkdir(mode=0o700, parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory() as scratch:
        record = build(args.lite.resolve(strict=True), Path(scratch), args.wasm_opt.resolve(strict=True))
        (args.out/'source.json').write_text(json.dumps(record, indent=2))
        handler = partial(SERVER['BrowserFiles'], directory=scratch)
        with SERVER['BrowserServer'](('127.0.0.1',0), handler) as server:
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            url = f"http://127.0.0.1:{server.server_port}/{record['generation']}/"
            try:
                with (args.out/'result.json').open('x') as report:
                    subprocess.run(['node', WEB/'tests/city-kernel-live-browser.mjs', url, 'optimized'],
                                   stdout=report, check=True, timeout=150)
                with (args.out/'failover.json').open('x') as report:
                    subprocess.run(['node', WEB/'tests/city-kernel-failover-browser.mjs', url,
                                    *([args.out] if args.record else [])],
                                   stdout=report, check=True, timeout=150)
                with (args.out/'loss.json').open('x') as report:
                    subprocess.run(['node', WEB/'tests/city-write-loss-browser.mjs', url],
                                   stdout=report, check=True, timeout=90)
            finally:
                server.shutdown()
                thread.join()
    result = json.loads((args.out/'result.json').read_bytes())
    require(result['completed'] is True and result['bundle'] == record['generation']
            and result['optimized'] is True and len(result['exchanges']) == 2, 'incomplete run')
    require([(s['name'],s['generation']) for s in result['services']] == [
        (name, g) for g in range(1,5) for name in (
            ('storage','display') if g % 2 else ('display','storage'))], 'missing service handoff')
    require(result['persisted']['writes'] == result['persisted']['resumedRevision'] == 2 and
            result['persisted']['previousPreserved'] is True, 'unexpected write history')
    for event in [*result['exchanges'], result['persisted']['active'], result['persisted']['returned']]:
        require(event['sameBinary'] is False and all(
            event['variants'][name] == {'to':record['profile'][name]['integrity'],
                                       'from':record['profile'][name]['parent']}
            for name in ('kernel','orchestrator','display','storage')), 'different compilation')
        require(event['continuity']['recovered'] == 0 and
                event['continuity']['mirrored'] == (event['action'] == 'replace'),
                'unplanned failover or missing standby')
    trial = json.loads((args.out/'failover.json').read_bytes())
    require(trial['completed'] is True and trial['bundle'] == record['generation'] and
            trial['boot'] != result['boot'] and trial['recording'] is args.record and
            [r['operation'] for r in trial['frames']] == ['udp','edit','save'] and
            trial['writes'] == 2 and trial['downloads'] == 1 and
            trial['outside'] == 0 and trial['work']['failed'] == 0 and
            trial['work']['acknowledged'] == trial['work']['sent'] > 0 and
            trial['work']['writeUnconfirmed'] and trial['work']['downloadUnconfirmed'],
            'incomplete failover trial')
    require([item['generation'] for item in trial['replacements']] == [1,3,5,7] and
            all(item['variants'] == result['exchanges'][0]['variants'] for item in trial['replacements']),
            'different standby compilation')
    snapshots = [item['snapshot'] for item in trial['recoveries']]
    require([(s['generation'],s['lastRecovery']['operation']) for s in snapshots] ==
            [(2,'domain_authorized'),(4,'consume_reply'),(6,'consume_reply')] and
            all(s['boot'] == trial['boot'] and s['sequence'] == s['matched'] + s['recovered']
                and s['recovered']*2 == s['generation'] and s['blocked'] is False for s in snapshots),
            'standby trial lineage')
    loss = json.loads((args.out/'loss.json').read_bytes())
    require(loss['completed'] is True and loss['bundle'] == record['generation'] and
            loss['boot'] not in [result['boot'],trial['boot']] and
            loss['revision'] == 2 and loss['events'] == dict(writes=2,received=2,released=2,restores=1) and
            loss['downloads'] == 1 and loss['outside'] == 0 and loss['lossObservedMs'] >= 15000 and
            loss['udp']['sent'] == loss['udp']['replies'] == 2 and
            loss['udp']['withheld'] == loss['udp']['stops'] == 1,
            'missing write response trial')
    require(record['tests'] == trial_sources() and record['site'] == PACKAGE['inventory'](WEB/'site'),
            'trial inputs changed')
    require(all(report[key] == value for report in (trial,loss) for key,value in FLAGS.items()) and
            loss['chromium'] == trial['chromium'], 'wrong browser trial or diagnostic scope')
    files = ['source.json','result.json','failover.json','loss.json']
    if args.record:
        require((args.out/'continuity.webm').stat().st_size > 0, 'empty recording')
        files.append('continuity.webm')
    manifest = dict(**FLAGS, schema='kagiroi.web.continuity_trial.v1', generation=record['generation'],
                    boot=trial['boot'], recording=args.record, chromium=trial['chromium'],
                    sha256={name: PACKAGE['digest'](args.out/name) for name in files})
    (args.out/'trial.json').write_text(json.dumps(manifest,indent=2))


if __name__ == '__main__':
    main()
