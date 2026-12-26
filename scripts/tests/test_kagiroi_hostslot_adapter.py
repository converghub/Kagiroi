import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / 'kagiroi_hostslot_adapter.py'
spec = importlib.util.spec_from_file_location('hostslot_adapter', SCRIPT)
adapter = importlib.util.module_from_spec(spec)
spec.loader.exec_module(adapter)


class AdapterTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name).resolve()
        entry = self.root / 'out/broker/bin/kagiroi-broker'
        entry.parent.mkdir(parents=True)
        entry.write_bytes(b'fixture pinned broker, never executed')
        entry.chmod(0o700)
        self.entry = entry
        self.lock = self.root / 'out/broker/entry-lock.v1.json'
        self.lock.write_text(json.dumps({'schema': 'kagiroi.build_broker.entry_lock.v1',
            'checkout_root': str(self.root), 'entry': 'out/broker/bin/kagiroi-broker',
            'binary_sha256': 'sha256:' + hashlib.sha256(entry.read_bytes()).hexdigest(),
            'binary_size': entry.stat().st_size}))
        self.lock.chmod(0o600)
        self.contract = {'schema': adapter.ENTRY_SCHEMA, 'ledger_schema': adapter.LEDGER_SCHEMA,
                         'owner_phase_admission': True, 'outer_reservation_required': False,
                         'acceptance_eligible': False, 'release_proof': False}

    def tearDown(self):
        self.temp.cleanup()

    def query(self, argv, **kwargs):
        self.assertEqual(argv, [str(self.entry), '--print-host-admission-contract'])
        return subprocess.CompletedProcess(argv, 0, json.dumps(self.contract).encode(), b'')

    def test_only_the_exact_pinned_entry_with_its_capability_is_accepted(self):
        entry, pinned = adapter.verify_entry(self.root, self.query)
        self.assertEqual(entry, self.entry)
        self.assertEqual(pinned, adapter.identity(entry.lstat()))
        good, alias = self.entry.read_bytes(), self.entry.with_name('alias')

        def replaced(argv, **kwargs):
            done = self.query(argv, **kwargs)
            self.entry.write_bytes(b'other bytes')
            return done
        for defect in ('digest', 'hardlink', 'capability', 'replaced while querying'):
            self.contract['owner_phase_admission'] = defect != 'capability'
            if defect == 'digest':
                self.entry.write_bytes(bytes(len(good)))
            if defect == 'hardlink':
                os.link(self.entry, alias)
            with self.subTest(defect=defect), self.assertRaises(adapter.Blocked):
                adapter.verify_entry(self.root, replaced if defect.startswith('replaced') else self.query)
            self.contract['owner_phase_admission'] = True
            alias.unlink(missing_ok=True)
            self.entry.write_bytes(good)
            adapter.verify_entry(self.root, self.query)

    def test_older_ledgers_are_refused_and_left_as_they_are(self):
        path = self.root / '.kagiroi/host-ram/ledger.v1.json'
        self.assertEqual(adapter.verify_ledger(path), 'unbound')
        self.assertFalse((self.root / '.kagiroi').exists())
        path.parent.mkdir(parents=True)
        # Everything but the version is what the adapter accepts.
        for schema, contract in (('kagiroi.host_ram.ledger.v2', adapter.POLICY_CONTRACT),
                                 ('kagiroi.host_ram.ledger.v3', adapter.POLICY_CONTRACT),
                                 (adapter.LEDGER_SCHEMA, 'kagiroi.host_ram.policy.v1')):
            raw = json.dumps({'schema': schema, 'policy': {'contract': contract, 'max_root_grants': 4}})
            path.write_text(raw)
            path.chmod(0o600)
            with self.subTest(schema=schema), self.assertRaises(adapter.Blocked):
                adapter.verify_ledger(path)
            self.assertEqual(path.read_text(), raw)
            self.assertEqual(list(path.parent.iterdir()), [path])
        path.write_text(raw.replace('kagiroi.host_ram.policy.v1', adapter.POLICY_CONTRACT))
        self.assertEqual(adapter.verify_ledger(path), 'v4-present')

    def test_config_absence_cannot_fall_back_to_unmanaged(self):
        with self.assertRaises(OSError):
            adapter.verify_checkout_config(self.root, self.root)
        path = self.root / '.git/kagiroi/host-admission.json'
        path.parent.mkdir(parents=True)
        value = {'schema': 'kagiroi.host_ram.checkout_config.v1', 'mode': 'shared',
                 'ledger_dir': str(self.root / 'another-ledger'),
                 'policy': {'contract': adapter.POLICY_CONTRACT, 'max_root_grants': 4},
                 'admission_wait_ms': 10, 'delegating_resident_bytes': 268435456,
                 'acceptance_eligible': False, 'release_proof': False}
        path.write_text(json.dumps(value))
        path.chmod(0o600)
        with self.assertRaises(adapter.Blocked):
            adapter.verify_checkout_config(self.root, self.root)
        value['mode'] = 'isolated_fixture'
        path.write_text(json.dumps(value))
        self.assertEqual(adapter.verify_checkout_config(self.root, self.root), value)
        self.assertFalse((self.root / 'another-ledger').exists())
        value['storage_parent'] = None
        path.write_text(json.dumps(value))
        self.assertEqual(adapter.verify_checkout_config(self.root, self.root), value)
        value['policy']['max_root_grants'] = 6
        path.write_text(json.dumps(value))
        self.assertEqual(adapter.verify_checkout_config(self.root, self.root), value)
        value['policy']['max_root_grants'] = 65
        path.write_text(json.dumps(value))
        with self.assertRaises(adapter.Blocked):
            adapter.verify_checkout_config(self.root, self.root)

    def test_explicit_class_bounded_timeout_and_exact_argv_are_required(self):
        valid = ['--', '--scope', 'fixture', '--execution-class', 'authority-free-local-diagnostic',
                 '--timeout-secs', '30', '--', 'cargo', 'test', '--package', 'fixture']
        self.assertEqual(adapter.broker_arguments(valid), valid[1:])
        for bad in (valid[1:], ['--', '--scope', 'fixture', '--', 'cargo'],
                    [*valid[:6], '0', *valid[7:]],
                    [*valid[:6], '999999', *valid[7:]]):
            with self.assertRaises(adapter.Blocked):
                adapter.broker_arguments(bad)


INSTALL_SCRIPT = Path(__file__).resolve().parents[1] / 'kagiroi_admission_install.py'
install_spec = importlib.util.spec_from_file_location('admission_install', INSTALL_SCRIPT)
installer = importlib.util.module_from_spec(install_spec)
install_spec.loader.exec_module(installer)


class AdmissionInstallTests(unittest.TestCase):
    """#239: the installer seals the bootstrap entry only for the ledger
    version its admission crate writes (v4), and publishes nothing otherwise."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name).resolve()
        git = ['/usr/bin/git', '-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid']
        subprocess.run(git + ['init', '--quiet', '--template='], cwd=self.root, check=True)
        supervisor = self.root / 'crates/kagiroi_task_runtime/src/supervisor_tree.py'
        supervisor.parent.mkdir(parents=True)
        supervisor.write_text('# fixture supervisor, never executed\n')
        (self.root / '.gitignore').write_text('/out/\n')
        subprocess.run(git + ['add', '.'], cwd=self.root, check=True)
        subprocess.run(git + ['commit', '--quiet', '-m', 'fixture'], cwd=self.root, check=True)
        self.supervisor_sha256 = hashlib.sha256(supervisor.read_bytes()).hexdigest()

    def tearDown(self):
        self.temp.cleanup()

    def built(self, ledger_schema):
        built = self.root / installer.BUILT
        built.parent.mkdir(parents=True, exist_ok=True)
        contract = {'schema': 'kagiroi.host_admission.bootstrap.v1', 'ledger_schema': ledger_schema,
                    'entry': installer.ENTRY, 'supervisor_sha256': self.supervisor_sha256,
                    'acceptance_eligible': False, 'release_proof': False}
        built.write_text("#!/bin/sh\ntest \"$1\" = --contract || exit 64\n"
                         f"printf '%s\\n' '{json.dumps(contract)}'\n")
        built.chmod(0o700)

    def test_current_ledger_version_is_installed_with_its_lock(self):
        self.built(installer.LEDGER_SCHEMA)
        result = installer.install(self.root)
        self.assertEqual(result['status'], 'installed')
        entry = self.root / installer.ENTRY
        self.assertEqual(entry.stat().st_nlink, 1)
        self.assertEqual(entry.stat().st_mode & 0o777, 0o700)
        lock = json.loads((self.root / installer.LOCK).read_text())
        self.assertEqual(lock['binary_sha256'], hashlib.sha256(entry.read_bytes()).hexdigest())

    def test_other_ledger_versions_are_refused_before_anything_is_published(self):
        for ledger_schema in ('kagiroi.host_ram.ledger.v3', 'kagiroi.host_ram.ledger.v5'):
            with self.subTest(ledger_schema=ledger_schema):
                self.built(ledger_schema)
                with self.assertRaisesRegex(installer.Blocked, 'admission_contract_mismatch'):
                    installer.install(self.root)
                self.assertFalse((self.root / installer.ENTRY).exists())
                self.assertFalse((self.root / installer.LOCK).exists())
                self.assertFalse((self.root / 'out/admission').exists())


if __name__ == '__main__':
    unittest.main()
