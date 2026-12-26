#!/usr/bin/env python3
"""Synthetic same-run artifacts for the input VM capture verifier; no VM authority.

Every artifact is regenerated, with all digests and bindings recomputed, after
each selected semantic mutation. A rejection therefore tests the contract, not
a stale file/hash wrapper. Run with `python3 -I -S -B`; no broker is needed.
"""
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import struct
import tempfile
import types
import unittest
import importlib.util

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('input_render', ROOT / 'scripts/kagiroi_input_render_verifier.py')
v = importlib.util.module_from_spec(spec)
spec.loader.exec_module(v)

SOURCE = '1' * 64
ACTION = '2' * 64
SEMANTIC = 'sha256:' + '3' * 64
EPISODE = 'sha256:' + '4' * 64
EXPORT = '5a' * 32
STREAM = bytes(range(1, 17))


def h(blob): return hashlib.sha256(blob).digest()
def label(blob): return 'sha256:' + hashlib.sha256(blob).hexdigest()


def stable(path, limit, mode, payload=False):
    """The broker loader's reader: exact mode, owner, single link, bounded size."""
    path = os.path.abspath(path)
    before = os.lstat(path)
    if (not stat.S_ISREG(before.st_mode) or before.st_uid != os.geteuid() or before.st_nlink != 1
            or stat.S_IMODE(before.st_mode) != mode or not 0 < before.st_size <= limit):
        raise ValueError('fixture_reader_file_shape')
    data = Path(path).read_bytes()
    return label(data), len(data), data if payload else b''


PRODUCER = types.SimpleNamespace(stable=stable, validate=lambda *_args: None,
                                 digest=lambda value: isinstance(value, str) and re.fullmatch('sha256:[0-9a-f]{64}', value) is not None)


def klog_chunk(index, first_event, events, producer=2, gap=False):
    body = b''
    for n in range(events):
        payload = bytes([index, n]) * 4
        header = bytearray(48)
        struct.pack_into('<Q', header, 8, first_event + n + (1 if gap and n == events - 1 else 0))
        struct.pack_into('<H', header, 32, len(payload))
        record = bytes(header) + payload
        body += record + bytes((-len(record)) % 8)
    head = bytearray(64)
    head[:4] = b'KLG2'
    struct.pack_into('<H', head, 4, 1)
    struct.pack_into('<Q', head, 8, index)
    struct.pack_into('<I', head, 16, producer)
    struct.pack_into('<III', head, 36, 64 + len(body), events, 0)
    return bytes(head) + body


class Fixture:
    STEPS = 2

    def __init__(self, mode='valid'):
        self.mode = mode
        self.temp = tempfile.TemporaryDirectory(prefix='input-vm-verifier-')
        self.root = os.path.realpath(self.temp.name)
        self.workload = os.path.join(self.root, 'out', 'run', 'input-workload-input-v1-' + SOURCE)
        self.evidence = os.path.join(self.root, 'out', 'run', 'containerization-input-vm-capture-v1-' + SOURCE)
        self.output = os.path.join(self.evidence, 'input-output')
        self.prefix = os.path.join(self.output, 'klog2', 'initial-export', EXPORT)
        os.makedirs(self.workload)
        os.makedirs(self.prefix)
        os.makedirs(os.path.join(self.evidence, 'input-inputs'))
        self.build()

    def close(self): self.temp.cleanup()

    def write(self, path, data, mode=0o600):
        if os.path.exists(path):
            os.chmod(path, 0o600)
        Path(path).write_bytes(data if isinstance(data, bytes) else json.dumps(data, sort_keys=True).encode())
        os.chmod(path, mode)
        return label(Path(path).read_bytes())

    def record(self, sequence, kind, wire, receipt):
        stem = os.path.join(self.prefix, f'record-{sequence:020}')
        blob = struct.pack('<HHIQ', kind, 1, len(wire), sequence) + wire
        self.write(stem + '.bin', blob)
        self.write(stem + '.json', dict(schema='kagiroi.initial_export.durable_record.v1', role='diagnostic_fallback',
                                        acceptance_eligible=False, release_proof=False, export_identity_digest=EXPORT,
                                        record_seq=sequence, record_sha256=h(blob).hex(), ack_published=False, **receipt))
        return len(blob)

    def build(self):
        mode = self.mode
        manifest = dict(schema='kagiroi.input.workload_input.v2' if mode == 'manifest_v2' else v.MANIFEST_SCHEMA,
                        role='diagnostic_build_provenance', source_generation='sha256:' + SOURCE,
                        producer_action_id='sha256:' + ACTION, git_commit='a' * 40, spec_loader_pa=0x40200000,
                        spec_hash='sha256:' + '6' * 64, unix_epoch_seconds=1791316889,
                        operation='fixed keyboard pointer input delivery' if mode == 'manifest_old_operation' else v.OPERATION,
                        timeout_secs=180, acceptance_eligible=False, release_proof=False, direct_merge=False,
                        worker=dict(path='worker', bytes=1, sha256='sha256:' + '7' * 64),
                        kernel=dict(path='kernel.elf', bytes=1, sha256='sha256:' + '8' * 64),
                        raw_kernel=dict(path='kernel.bin', bytes=1, sha256='sha256:' + '9' * 64),
                        spec_loader=dict(path='spec-loader.bin', bytes=1, sha256='sha256:' + 'a' * 64),
                        gpu_module=dict(path='qemu-hw-display-virtio-gpu-9.1.2-r1.apk', bytes=1, sha256='sha256:' + 'b' * 64))
        if mode == 'manifest_pci_gpu':
            manifest['gpu_pci_module'] = dict(path='qemu-hw-display-virtio-gpu-pci-9.1.2-r1.apk', bytes=1, sha256='sha256:' + 'c' * 64)
        self.manifest_sha = self.write(os.path.join(self.workload, 'manifest.json'), manifest, 0o400)
        producer_sha = self.write(os.path.join(self.workload, 'producer.json'), {'schema': 'kagiroi.input.workload_producer.v2'}, 0o400)
        # Keep the stored capture format independent of the reader under test.
        request = dict(schema='kagiroi.input.vm_input.v1' if mode == 'request_v1' else 'kagiroi.input.vm_input.v2',
                       run_nonce='sha256:' + 'd' * 64, git_commit=manifest['git_commit'], source_generation='sha256:' + SOURCE,
                       broker_action_id='sha256:' + ACTION, owner_episode_digest=EPISODE,
                       kernel_sha256=manifest['kernel']['sha256'], raw_kernel_sha256=manifest['raw_kernel']['sha256'],
                       spec_loader_sha256=manifest['spec_loader']['sha256'], spec_loader_pa=manifest['spec_loader_pa'],
                       spec_hash=manifest['spec_hash'], unix_epoch_seconds=manifest['unix_epoch_seconds'], timeout_secs=180)
        request_sha = self.write(os.path.join(self.evidence, 'input-inputs', 'request.json'), request)
        run_id = 'input-vm-' + request_sha
        start = 'linux-pid:77:start:4242'

        # Chunks, durable records and the window's ACK entries.
        descriptor = bytearray(104)
        struct.pack_into('<H', descriptor, 0, 1)
        descriptor[4:20] = STREAM
        struct.pack_into('<IH', descriptor, 20, 2, 9)
        descriptor[72:104] = h(b'descriptor')
        cursor = self.record(1, 1, bytes(descriptor), dict(payload_path=None, payload_sha256=None, host_commit_seq=None))
        chunks, hashes, payload, event = [], [], b'', 0
        for index in range(3):
            data = klog_chunk(index, event + 1, 2, producer=7 if mode == 'chunk_producer' and index == 1 else 2,
                              gap=mode == 'event_gap' and index == 2)
            event += 2
            sha = h(data).hex()
            name = f'chunk-{index:020}-{sha}.klog'
            self.write(os.path.join(self.prefix, name), data)
            digest = h(b'kagiroi.artifact_stream.chunk.v1\0' + data)
            frame = bytearray(96)
            frame[:16] = STREAM
            struct.pack_into('<I', frame, 16, 3 if mode == 'frame_producer' and index == 0 else 2)
            struct.pack_into('<QIII', frame, 24, index, 0, len(data), len(data))
            struct.pack_into('<QQ', frame, 48, 0, 2)
            frame[64:96] = digest
            cursor += self.record(index + 2, 2, bytes(frame), dict(
                payload_path=f'/kagiroi-output/klog2/initial-export/{EXPORT}/{name}', payload_sha256=sha,
                host_commit_seq=index + 1))
            chunks.append(dict(record_seq=index + 2, record_consumer_cursor=cursor, chunk_seq=index, payload_len=len(data),
                               payload_digest=digest.hex(), host_commit_seq=index + 1,
                               guest_ack_consumer_cursor=(index + 1) * 96 if not (mode == 'ack_regress' and index == 2) else 96,
                               status_publication_seq=2 * (index + 1)))
            hashes.append('sha256:' + sha)
            payload += data
        if mode == 'chunk_file_changed':
            path = os.path.join(self.prefix, f'chunk-{1:020}-{hashes[1][7:]}.klog')
            changed = bytearray(Path(path).read_bytes()); changed[-1] ^= 0xff
            self.write(path, bytes(changed))
        if mode == 'record_missing':
            os.unlink(os.path.join(self.prefix, f'record-{3:020}.json'))

        program = dict(program_id=v.PROGRAM_ID, program_digest='sha256:' + 'e' * 64, key_events=5)
        steps = self.STEPS
        criteria = {
            'typed_line_reaches_parser': dict(verdict='pass', steps=[dict(step=0, step_id='kbd-01', evidence=[{'line_seq': 1}])]),
            'driver_stop_report': dict(verdict='fail' if mode == 'criterion_fail' else 'pass',
                                       steps=[dict(step=1, step_id='poweroff', evidence=[] if mode == 'step_evidence_missing' else [{'effect_code': 0x494e0001}])]),
        }
        if mode == 'step_gap':
            criteria['driver_stop_report']['steps'][0]['step'] = 2
        transitions = []
        for step in range(steps):
            transitions.append(dict(kind='step_released', step=step))
            transitions.append(dict(kind='step_completed', step=step))
        binding = dict(qemu_process_id=77, qemu_process_start_identity_digest=h(start.encode()).hex(),
                       endpoint_binding_digest=h((run_id + ':' + start + ':fd5').encode()).hex(),
                       kernel_sha256=request['kernel_sha256'][7:], host_ram_backend_generation_id=h((run_id + ':11:12').encode()).hex(),
                       host_ram_backend_generation_digest='f' * 64, host_ram_backend_dev=11, host_ram_backend_ino=12,
                       host_ram_backend_len=v.RAM_BYTES, export_identity_digest=EXPORT, export_generation=1,
                       target_full_pid=5 if mode == 'diagnostics_export' else 2, mapping_lease_id=3,
                       mapping_receipt_digest='1f' * 32, point_observation_only=True, acceptance_eligible=False, release_proof=False)
        window = dict(schema=v.WINDOW_SCHEMA, role='local_runtime_diagnostic', evidence_class='klog2_initial_export_artifact_stream',
                      execution_class='authority-free-local-diagnostic', acceptance_eligible=mode == 'window_acceptance',
                      release_proof=False, direct_merge=False, verdict='fail' if mode == 'verdict_fail' else 'pass',
                      shows='fixture', does_not_show='fixture', criteria=criteria, program=program, keyboard=v.KEYBOARD,
                      transitions=transitions, raw_chunk_sha256=hashes, payload_digest=label(payload), payload_bytes=len(payload),
                      durable_chunk_count=len(chunks),
                      milestones=dict(shell_ready=True, input_ready=True, released_steps=steps, completed_steps=steps,
                                      awaiting_stop_report=False, stop_report=None if mode == 'stop_report_missing' else {'effect_code': 0x494e0001},
                                      last_dispatch_line_seq=1, last_editor_seq=0, last_pointer_seq=0, pointer_geometry=None,
                                      search_session_open=False, observed_chunk_count=len(chunks), acknowledged_chunk_count=len(chunks),
                                      last_producer_event_seq=event, input_path_observations=[],
                                      failure='SHELL_KEYBOARD_INPUT_FIXTURE' if mode == 'window_failure' else None),
                      binding=binding,
                      expected_operation=dict(kind=v.OPERATION, program_id=v.PROGRAM_ID, program_digest=program['program_digest'],
                                              producer_id=2, window='descriptor_to_stop_report_ack', keyboard=v.KEYBOARD,
                                              step_count=steps + 1 if mode == 'program_incomplete' else steps,
                                              key_events=program['key_events'], chunk_seq_start=0, maximum_chunks=4096),
                      stream_descriptor=dict(stream_id=STREAM.hex(), producer_id=2, descriptor_digest=label(b'descriptor')),
                      chunks=chunks, window='descriptor_to_stop_report_ack',
                      unpublished_status_observations=0, pending_status_observations=0)
        persisted = json.loads(json.dumps(window))
        if mode == 'window_differs':
            persisted['shows'] = 'another report'
        self.write(os.path.join(self.prefix, v.WINDOW_FILE), persisted)
        batches = [dict(step=0, batch=0, arguments_sha256='0a' * 32, response={'return': {}}),
                   dict(step=0, batch=1, arguments_sha256='0b' * 32, response={'return': {}}),
                   dict(step=1, batch=0, arguments_sha256='0c' * 32,
                        response={'return': {}, 'id': 9} if mode == 'key_response' else {'return': {}})]
        if mode == 'key_step_missing':
            batches = batches[:2]
        key_port = dict(schema='kagiroi.input.vm_key_port.v2' if mode == 'key_port_v2' else 'kagiroi.input.vm_key_port.v1',
                        role='diagnostic_fallback', acceptance_eligible=False, release_proof=False,
                        direct_merge=False, keyboard=v.KEYBOARD, devices=list(v.PCI_INPUT_QEMU_ARGS_V1), program_steps=steps,
                        sent_steps=steps, poisoned='INPUT_KEY_PORT_DEADLINE_UNKNOWN_EFFECT' if mode == 'key_poisoned' else None,
                        batches=batches)
        devices = list(v.PCI_INPUT_QEMU_ARGS_V1)
        if mode == 'tablet':
            devices[-1] = devices[-1].replace('virtio-mouse-pci', 'virtio-tablet-pci')
        operation = dict(capture=window, capture_mode=v.OPERATION, devices=devices,
                         gpu_device='virtio-gpu-pci,id=video0,addr=05.0' if mode == 'pci_gpu'
                         else v.GPU_DEVICE.replace('xres=1280,yres=720', 'xres=1920,yres=1080') if mode == 'other_display'
                         else v.GPU_DEVICE,
                         qemu_process_id=77, qemu_start_identity=start, qemu_main_executable_sha256=v.QEMU_SHA256,
                         kvm={'present': True, 'enabled': True}, loaded_image_bytes_verified=True, qemu_exit_code=0,
                         qmp_quit_acknowledged=mode != 'quit_unknown', qmp_shutdown_event_observed=False)
        if mode == 'contract_vm':
            operation['contract_vm'] = {'verdict': 'pass'}
        worker = dict(schema='kagiroi.input.vm_worker_result.v1' if mode == 'worker_v1' else 'kagiroi.input.vm_worker_result.v2',
                      role='diagnostic_fallback', acceptance_eligible=False, release_proof=False, direct_merge=False,
                      request_sha256=request_sha[7:], request=request, run_id=run_id, operation=v.OPERATION,
                      succeeded=mode != 'not_succeeded', qemu_observation_ms=1, serial_bytes_read=1, stderr_bytes_read=0,
                      operation_result=operation, error=None, fixed_key_input=key_port,
                      cleanup=dict(qemu_terminal_observed=True, serial_drain_joined=True, stderr_drain_joined=True,
                                   forced_cleanup=mode == 'forced_cleanup', ram_location_scope='worker_private_filesystem',
                                   ram_bytes_before=v.RAM_BYTES, ram_bytes_after=4096 if mode == 'ram_not_reclaimed' else 0,
                                   ram_exact_fd_reclaimed=True),
                      outer_vm_stop_required=True)
        worker_sha = self.write(os.path.join(self.output, 'input-worker-result.json'), worker)
        receipt = dict(schema='kagiroi.containerization.input_capture.v1', role='diagnostic_input_vm_capture',
                       execution_class='descendant-contained', action_id='sha256:' + ACTION,
                       source_generation='sha256:' + ('0' * 64 if mode == 'foreign_source' else SOURCE),
                       owner_episode_digest=EPISODE, semantic_env_digest=SEMANTIC,
                       execution_binding_receipt_sha256='sha256:' + 'c' * 64, workload_manifest_sha256=self.manifest_sha,
                       workload_producer_sha256=producer_sha, request_sha256=request_sha, worker_result_sha256=worker_sha,
                       run_id=run_id, operation='fixed keyboard pointer input delivery' if mode == 'receipt_old_operation' else v.OPERATION,
                       observed_states=['stopped', 'starting', 'running', 'stopping', 'stopped'],
                       start_call_count=1, stop_call_count=1, process_create_call_count=1, process_start_call_count=1,
                       process_wait_call_count=1, process_kill_call_count=0, process_reap_observed_count=1,
                       process_delete_call_count=1, process_delete_returned=True, process_exit_code=0,
                       agent_close_call_count=1, agent_close_returned=True, operation_task_terminal=True,
                       status='stopped_observed', quarantined=False, input_trees_unchanged=True, input_tree_changes=[],
                       workspace_cleanup_observed=True, capture_valid=True, passed=True, runtime=True,
                       acceptance_eligible=False, release_proof=False, direct_merge=False)
        self.write(os.path.join(self.evidence, 'input-capture.json'), receipt)

    def command(self):
        return ['bash', 'scripts/tests/kagiroi_mac_vz_containerization_controller_test.sh', '--input-vm-capture',
                '/runner', 'sha256:' + 'a' * 64, '/boot', 'sha256:' + 'a' * 64, '/kernel', 'sha256:' + 'a' * 64,
                '/builder', 'sha256:' + 'a' * 64, self.workload, self.manifest_sha, self.evidence]

    def verify(self):
        return v.verify(self.root, self.command(), SOURCE, ACTION, SEMANTIC, PRODUCER)


class InputVmCaptureVerifierTests(unittest.TestCase):
    def test_complete_standard_path_capture_verifies_with_false_posture(self):
        fixture = Fixture()
        try:
            result = fixture.verify()
            window = result['verified_window']
            self.assertEqual((window['chunks'], window['events'], window['steps'], window['key_port_batches']), (3, 6, 2, 3))
            self.assertEqual(window['criteria'], ['driver_stop_report', 'typed_line_reaches_parser'])
            self.assertEqual(window['window'], 'kagiroi.displayos.shell_keyboard_input_live.v3')
            for key in ('acceptance_eligible', 'release_proof', 'direct_merge'):
                self.assertIs(result[key], False)
                self.assertIs(window[key], False)
            self.assertEqual(result['owner_episode_digest'], EPISODE)
        finally:
            fixture.close()

    def test_a_capture_of_another_contract_run_or_outcome_is_rejected(self):
        for mode in (
                # another contract or device
                'manifest_v2', 'manifest_pci_gpu', 'manifest_old_operation', 'request_v1', 'worker_v1', 'key_port_v2',
                'receipt_old_operation', 'pci_gpu', 'tablet', 'contract_vm', 'diagnostics_export',
                # every step and criterion of the program
                'verdict_fail', 'criterion_fail', 'step_evidence_missing', 'step_gap', 'window_failure',
                'stop_report_missing', 'program_incomplete', 'window_acceptance', 'window_differs',
                # the keys were sent once
                'key_poisoned', 'key_response', 'key_step_missing',
                # chunks, durable records and acknowledgements
                'chunk_producer', 'event_gap', 'frame_producer', 'ack_regress', 'chunk_file_changed', 'record_missing',
                # source, cleanup and success of the same run
                'foreign_source', 'not_succeeded', 'forced_cleanup', 'ram_not_reclaimed', 'quit_unknown'):
            fixture = Fixture(mode)
            try:
                with self.subTest(mode), self.assertRaises((ValueError, FileNotFoundError)):
                    fixture.verify()
            finally:
                fixture.close()

    def test_the_profile_display_is_one_pair_and_another_size_is_named(self):
        self.assertEqual(v.PROFILE_DISPLAY, (1280, 720))
        self.assertEqual(v.GPU_DEVICE, 'virtio-gpu-device,id=video0,bus=virtio-mmio-bus.2,edid=off,xres=1280,yres=720')
        self.assertEqual(v.device_display(v.GPU_DEVICE), v.PROFILE_DISPLAY)
        for device in (None, 'virtio-gpu-pci,id=video0,addr=05.0', 'xres=1280', 'xres=1280,yres=720,yres=720'):
            self.assertIsNone(v.device_display(device))
        fixture = Fixture('other_display')
        try:
            with self.assertRaisesRegex(ValueError, '^INPUT_RENDER_WORKER_DISPLAY_SIZE_FIXED$'):
                fixture.verify()
        finally:
            fixture.close()

    def test_verifier_constants_match_the_rust_sources(self):
        rust = (ROOT / 'crates/kagiroi_artifact_stream_host/src/shell_keyboard_input.rs').read_text()
        array = rust.split('pub const PCI_INPUT_QEMU_ARGS_V1: [&str; 10] = [', 1)[1].split('];', 1)[0]
        self.assertEqual(re.findall(r'"([^"]*)"', array), v.PCI_INPUT_QEMU_ARGS_V1)
        for name, value in (('SCHEMA', v.WINDOW_SCHEMA), ('PROGRAM_ID', v.PROGRAM_ID), ('OPERATION_KIND', v.OPERATION),
                            ('KEYBOARD', v.KEYBOARD)):
            self.assertIn(f'pub const {name}: &str = "{value}";', rust.replace('\n    ', ' ').replace('=\n', '= '))
        self.assertIn(f'"{v.WINDOW_FILE.split("-window-diagnostic.json")[0]}"', rust)

if __name__ == '__main__':
    unittest.main()
