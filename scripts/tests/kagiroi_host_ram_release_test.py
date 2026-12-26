import importlib.util
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / 'kagiroi_host_ram_release.py'
spec = importlib.util.spec_from_file_location('host_ram_release', SCRIPT)
tool = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tool)

GIB = 1 << 30


def birth(pid):
    return tool.identity.process_observation(pid)['start_token'].removeprefix('sha256:')


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        base = Path(self.temp.name).resolve()
        self.dir = base / 'host-ram'
        self.dir.mkdir(mode=0o700)
        (self.dir / tool.LOCK_FILE).touch(mode=0o600)
        self.checkouts = base / 'checkouts'
        self.checkouts.mkdir()
        self.boot = tool.boot()[0]
        self.children = []
        self.ledger = {'schema': tool.LEDGER_SCHEMA, 'revision': 7,
                       'policy': {'contract': tool.POLICY_CONTRACT}, 'next_ticket': 9,
                       'entries': [], 'waiters': [], 'released': [], 'removed_waiters': [],
                       'managed_roots': [], 'managed_waiters': [], 'child_grants': [],
                       'managed_history': []}

    def tearDown(self):
        for child in self.children:
            child.kill()
            child.wait()
        self.temp.cleanup()

    def spawn(self, cwd=None, session=False):
        child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(600)'], cwd=cwd,
                                 start_new_session=session, stdin=subprocess.DEVNULL)
        self.children.append(child)
        for _ in range(500):
            if tool.identity.process_observation(child.pid) is not None:
                return child
            time.sleep(0.01)
        self.fail('child was not observable')

    def gone(self, session=False):
        """A process that ran and ended: its number and birth, as a ledger owner keeps them."""
        child = self.spawn(session=session)
        observed = (child.pid, birth(child.pid))
        child.kill()
        child.wait()
        return observed

    def owner(self, name, pid, process_birth, boot=None):
        checkout = self.checkouts / name
        checkout.mkdir(exist_ok=True)
        checkout = Path(os.path.realpath(checkout))
        return {'checkout': str(checkout), 'checkout_identity': [1, 2], 'action_digest': 'a' * 64,
                'source_generation': 'b' * 64, 'epoch': 1, 'nonce': 'c' * 64, 'pid': pid,
                'process_birth': process_birth, 'boot_session': boot or self.boot,
                'scope': 'broker-test', 'phase': 'host_gate',
                'execution_class': 'authority-free-local-diagnostic'}

    def root(self, name, process, children=(), boot=None, admitted=None):
        grant = f'root-{name}'
        self.ledger['managed_roots'].append({
            'grant_id': grant, 'owner': self.owner(name, *process, boot=boot), 'bytes': 12 * GIB,
            'resident_bytes': 4 * GIB, 'work': {'kind': 'heavy'}, 'ticket': 5,
            'state': {'state': 'started'},
            'admitted_unix_ms': admitted or int(time.time() * 1000), 'max_execution_ms': None})
        for index, child in enumerate(children):
            self.ledger['child_grants'].append({
                'grant_id': f'child-{name}-{index}', 'root_id': grant, 'parent_id': grant,
                'owner': self.owner(name, *child, boot=boot), 'bytes': 8 * GIB,
                'resident_bytes': GIB, 'state': {'state': 'started'}})
        return grant

    def store(self):
        (self.dir / tool.LEDGER_FILE).write_text(json.dumps(self.ledger, indent=2))
        (self.dir / tool.LEDGER_FILE).chmod(0o600)

    def stored(self):
        return json.loads((self.dir / tool.LEDGER_FILE).read_text())

    def run_tool(self, *argv):
        done = subprocess.run([sys.executable, '-I', '-S', str(SCRIPT), '--dir', str(self.dir), *argv],
                              capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=60)
        return done.returncode, json.loads(done.stdout)

    def verdicts(self):
        code, result = self.run_tool('status')
        self.assertEqual(code, 0)
        return {root['grant_id']: root['verdict'] for root in result['roots']}

    def test_release_lost_ends_only_roots_whose_processes_are_all_gone(self):
        live = self.spawn()
        lost = self.root('lost', self.gone(), children=[self.gone()])
        kept = self.root('live', (live.pid, birth(live.pid)))
        half = self.root('child-live', self.gone(), children=[(live.pid, birth(live.pid))])
        self.store()
        self.assertEqual(self.verdicts(), {lost: 'lost', kept: 'live', half: 'live'})
        code, result = self.run_tool('release-lost')
        self.assertEqual(code, 0)
        self.assertEqual([r['grant_id'] for r in result['released']], [lost])
        self.assertEqual(result['held_bytes_before'] - result['held_bytes_after'], 12 * GIB)
        self.assertFalse(result['acceptance_eligible'] or result['release_proof'])
        after = self.stored()
        self.assertEqual(after['revision'], 8)
        self.assertEqual([r['grant_id'] for r in after['managed_roots']], [kept, half])
        self.assertEqual([c['root_id'] for c in after['child_grants']], [half])
        self.assertEqual([(h['grant_id'], h['ticket'], h['reason'], h['terminal'])
                          for h in after['managed_history']],
                         [('child-lost-0', None, tool.LOST_REASON, None),
                          (lost, 5, tool.LOST_REASON, None)])
        self.assertEqual(sorted(os.listdir(self.dir)), sorted([tool.LEDGER_FILE, tool.LOCK_FILE]))
        # Nothing left to end: the ledger is not rewritten.
        self.assertEqual(self.run_tool('release-lost')[1]['released'], [])
        self.assertEqual(self.stored()['revision'], 8)

    def test_survivors_need_force_and_a_live_owner_is_never_released(self):
        inside = self.root('inside', self.gone())
        self.spawn(cwd=self.checkouts / 'inside')
        live = self.spawn()
        running = self.root('running', (live.pid, birth(live.pid)))
        self.store()
        self.assertEqual(self.verdicts(), {inside: 'survivors', running: 'live'})
        self.assertEqual(self.run_tool('release-lost')[1]['released'], [])
        code, result = self.run_tool('release', inside)
        self.assertEqual((code, result['released']), (75, []))
        self.assertEqual(len(result['kept'][0]['checkout_processes']), 1)
        code, result = self.run_tool('release', running, '--force')
        self.assertEqual((code, result['released']), (75, []))
        code, result = self.run_tool('release', inside, '--force')
        self.assertEqual((code, result['released'][0]['reason']), (0, tool.FORCED_REASON))
        self.assertEqual([r['grant_id'] for r in self.stored()['managed_roots']], [running])
        self.assertEqual(self.run_tool('release', 'root-absent')[1]['blocked'],
                         'host_ram_root_grant_absent')

    def test_a_number_a_boot_or_a_checkout_shared_with_an_older_process_is_told_apart(self):
        now = int(time.time() * 1000)
        live = self.spawn()
        process = (live.pid, birth(live.pid))
        other = '00000000-0000-4000-8000-000000000000'
        expected = {
            self.root('reused', (live.pid, 'd' * 64)): 'lost',
            # Another boot is gone only when the grant is older than this one.
            self.root('old-boot', process, boot=other, admitted=1): 'lost',
            self.root('mislabeled', process, boot=other): 'unknown',
            # A process in the checkout is the flight's unless it is older than the admission.
            self.root('during', self.gone(), admitted=now): 'survivors',
            self.root('later', self.gone(), admitted=now + tool.BIRTH_SLACK_MS + 60_000):
                'lost' if sys.platform == 'darwin' else 'survivors',
        }
        for name in ('during', 'later'):
            self.spawn(cwd=self.checkouts / name)
        self.store()
        self.assertEqual(self.verdicts(), expected)

    def test_a_member_of_a_gone_owners_session_is_a_survivor(self):
        # The leader ends; a process it started stays in its session.
        program = ('import subprocess,sys,time\n'
                   'c=subprocess.Popen([sys.executable,"-c","import time; time.sleep(600)"])\n'
                   'print(c.pid,flush=True)\ntime.sleep(600)')
        leader = subprocess.Popen([sys.executable, '-c', program], start_new_session=True,
                                  stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True)
        member = int(leader.stdout.readline())
        try:
            owner = (leader.pid, birth(leader.pid))
            leader.kill()
            leader.wait()
            leader.stdout.close()
            grant = self.root('session', owner)
            self.store()
            code, result = self.run_tool('status')
            self.assertEqual((result['roots'][0]['verdict'], result['roots'][0]['session_members']),
                             ('survivors', [member]))
        finally:
            # This is a grandchild. A second kill after it exits could hit a reused PID.
            os.kill(member, signal.SIGKILL)
        for _ in range(500):
            if self.verdicts() == {grant: 'lost'}:
                break
            time.sleep(0.01)
        self.assertEqual(self.verdicts(), {grant: 'lost'})

    def test_other_contract_and_unsafe_paths_are_refused(self):
        self.ledger['schema'] = 'kagiroi.host_ram.ledger.v5'
        self.store()
        self.assertEqual(self.run_tool('release-lost'), (78, {
            'schema': tool.SCHEMA, **tool.PROOF, 'blocked': 'host_ram_contract_mismatch'}))
        self.ledger['schema'] = tool.LEDGER_SCHEMA
        self.store()
        self.dir.chmod(0o755)
        self.assertEqual(self.run_tool('release-lost')[1]['blocked'],
                         'host_ram_ledger_path_not_private')


if __name__ == '__main__':
    unittest.main()
