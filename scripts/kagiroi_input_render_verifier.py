#!/usr/bin/env python3
"""Bounded verification of the dedicated input VM capture; no execution or authority.

The input worker boots the standard image with the standard PCI input set and
runs the fixed shell keyboard program, reading DisplayOS's single initial
export with the shell keyboard window. This module checks the same-run binding
of what was persisted: the exact broker command, workload manifest v3, request
v2, the Containerization lifecycle receipt, worker result v2 with its key-port
receipt, the window diagnostic (verdict and every criterion pass) and every
persisted chunk against its digest, durable record and ACK progress.

The step semantics (which KLog2 event closes which step) are the Rust window's;
this module does not re-derive them. A QMP reply, serial text or a screenshot
is never evidence here. The caller supplies its retained, identity-checking
file reader. This module never launches a process, writes ACKs, changes a
cursor, or changes acceptance/release flags.
"""
import hashlib
import json
import os
import re

MANIFEST_SCHEMA = 'kagiroi.input.workload_input.v3'
REQUEST_SCHEMA = 'kagiroi.input.vm_input.v2'
WORKER_SCHEMA = 'kagiroi.input.vm_worker_result.v2'
KEY_PORT_SCHEMA = 'kagiroi.input.vm_key_port.v1'
WINDOW_SCHEMA = 'kagiroi.displayos.shell_keyboard_input_live.v3'
PROGRAM_ID = 'kagiroi.displayos.shell_keyboard_input_program.v3'
OPERATION = 'fixed_shell_keyboard_input'
WINDOW_FILE = 'shell_keyboard_input-window-diagnostic.json'
KEYBOARD = 'virtio-keyboard-pci behind virtio-iommu-pci (standard PCI input set)'
# The standard PCI input set; the same constant as
# kagiroi_artifact_stream_host::shell_keyboard_input::PCI_INPUT_QEMU_ARGS_V1.
PCI_INPUT_QEMU_ARGS_V1 = [
    '-device', 'virtio-iommu-pci,addr=0x2,boot-bypass=off,granule=4k',
    '-fw_cfg', 'name=opt/kagiroi/iommu_on,string=1',
    '-fw_cfg', 'name=opt/kagiroi/iommu_backend_virtio,string=1',
    '-device', 'virtio-keyboard-pci,id=virtio-kbd0,addr=0x3,iommu_platform=on,disable-legacy=on',
    '-device', 'virtio-mouse-pci,id=virtio-mouse0,addr=0x4,iommu_platform=on,disable-legacy=on',
]
# The display of the fixed-surface profile the worker boots: the default
# display (libos_common's DisplaySize::DEFAULT). The capture is compared with
# fixed records, so a worker that started another size is refused below.
PROFILE_DISPLAY = (1280, 720)
GPU_DEVICE = 'virtio-gpu-device,id=video0,bus=virtio-mmio-bus.2,edid=off,xres=%d,yres=%d' % PROFILE_DISPLAY
QEMU_SHA256 = 'fc7839aef356e0875174dceb127637abaaa3f48090c4344e734673dbc2922925'
RAM_BYTES = 2048 * 1024 * 1024
DISPLAY_PRODUCER = 2
DISPLAY_PID = 2
MAX_CHUNKS = 4096
JSON_LIMIT = 4 * 1024 * 1024
ZERO = bytes(32)


def require_condition(condition, reason):
    if not condition:
        raise ValueError('INPUT_RENDER_' + reason)


def device_display(device):
    """The (width, height) a display device argument asks for, or None."""
    if not isinstance(device, str):
        return None
    found = {name: re.findall(r'(?:^|,)%s=([0-9]{1,5})(?=,|$)' % name, device) for name in ('xres', 'yres')}
    if any(len(values) != 1 for values in found.values()):
        return None
    return int(found['xres'][0]), int(found['yres'][0])


def read_unsigned_le(blob, at, size):
    require_condition(0 <= at and at + size <= len(blob), 'TRUNCATED_WIRE')
    return int.from_bytes(blob[at:at + size], 'little')


def read_u16_le(blob, at): return read_unsigned_le(blob, at, 2)
def read_u32_le(blob, at): return read_unsigned_le(blob, at, 4)
def read_u64_le(blob, at): return read_unsigned_le(blob, at, 8)
def sha(blob): return hashlib.sha256(blob).digest()
def is_int(value): return type(value) is int
def is_hex64(value): return isinstance(value, str) and re.fullmatch('[0-9a-f]{64}', value) is not None
def is_digest(value): return isinstance(value, str) and re.fullmatch('sha256:[0-9a-f]{64}', value) is not None


def require_non_proof_posture(value):
    require_condition(isinstance(value, dict)
         and all(value.get(key) is False for key in ('acceptance_eligible', 'release_proof', 'direct_merge')), 'PROOF_POSTURE')


def read_json(reader, path, limit=JSON_LIMIT):
    digest, _, blob = reader(path, limit, 0o600, True)
    return digest, json.loads(blob)


def read_durable_record(reader, prefix, sequence, kind, length):
    stem = os.path.join(prefix, f'record-{sequence:020}')
    observed, size, blob = reader(stem + '.bin', 4096, 0o600, True)
    _, receipt = read_json(reader, stem + '.json', 65536)
    require_condition(len(blob) == 16 + length and read_u16_le(blob, 0) == kind and read_u16_le(blob, 2) == 1
         and read_u32_le(blob, 4) == length and read_u64_le(blob, 8) == sequence, 'DURABLE_RECORD_WIRE')
    require_condition(receipt.get('schema') == 'kagiroi.initial_export.durable_record.v1'
         and receipt.get('role') == 'diagnostic_fallback' and receipt.get('record_seq') == sequence
         and receipt.get('record_sha256') == observed[7:] and receipt.get('ack_published') is False
         and receipt.get('export_identity_digest') == os.path.basename(prefix)
         and receipt.get('acceptance_eligible') is False and receipt.get('release_proof') is False, 'DURABLE_RECORD_RECEIPT')
    return blob[16:], receipt, size


def verify_capture_lifecycle(receipt):
    require_non_proof_posture(receipt)
    states = {('stopped', 'running', 'stopped'), ('stopped', 'starting', 'running', 'stopped'),
              ('stopped', 'running', 'stopping', 'stopped'), ('stopped', 'starting', 'running', 'stopping', 'stopped')}
    require_condition(receipt.get('schema') == 'kagiroi.containerization.input_capture.v1'
         and receipt.get('role') == 'diagnostic_input_vm_capture' and receipt.get('execution_class') == 'descendant-contained'
         and tuple(receipt.get('observed_states', [])) in states and receipt.get('status') == 'stopped_observed'
         and receipt.get('input_tree_changes') == [] and receipt.get('quarantined') is False
         and all(receipt.get(k) is True for k in ('agent_close_returned', 'process_delete_returned', 'operation_task_terminal',
                 'input_trees_unchanged', 'workspace_cleanup_observed', 'capture_valid', 'passed', 'runtime'))
         and all(is_int(receipt.get(k)) and receipt[k] == 1 for k in ('start_call_count', 'stop_call_count', 'agent_close_call_count',
                 'process_create_call_count', 'process_start_call_count', 'process_wait_call_count', 'process_reap_observed_count', 'process_delete_call_count'))
         and is_int(receipt.get('process_kill_call_count')) and receipt['process_kill_call_count'] == 0
         and is_int(receipt.get('process_exit_code')) and receipt['process_exit_code'] == 0, 'OUTER_LIFECYCLE_CLEAN')


def verify_manifest(manifest, manifest_sha, expected_sha, source):
    require_non_proof_posture(manifest)
    require_condition(manifest_sha == expected_sha and manifest.get('schema') == MANIFEST_SCHEMA
         and manifest.get('role') == 'diagnostic_build_provenance'
         and manifest.get('source_generation') == 'sha256:' + source
         and manifest.get('operation') == OPERATION and manifest.get('timeout_secs') == 180
         and 'gpu_pci_module' not in manifest and 'hello_hotload' not in manifest, 'CURRENT_MANIFEST_V3')


def verify_key_port(port, steps):
    require_non_proof_posture(port)
    require_condition(port.get('schema') == KEY_PORT_SCHEMA and port.get('role') == 'diagnostic_fallback'
         and port.get('keyboard') == KEYBOARD and port.get('devices') == PCI_INPUT_QEMU_ARGS_V1
         and port.get('program_steps') == steps and port.get('sent_steps') == steps
         and port.get('poisoned') is None and isinstance(port.get('batches'), list), 'KEY_PORT_COMPLETE_UNPOISONED')
    # Every step exactly once, in order, each batch answered exactly
    # {"return":{}}. This is emulator delivery only, never guest evidence.
    expected_step, expected_batch = 0, 0
    for batch in port['batches']:
        require_condition(isinstance(batch, dict) and set(batch) == {'step', 'batch', 'arguments_sha256', 'response'}
             and is_int(batch['step']) and is_int(batch['batch']) and is_hex64(batch['arguments_sha256'])
             and batch['response'] == {'return': {}}, 'KEY_PORT_BATCH_EXACT')
        if batch['step'] != expected_step:
            require_condition(batch['step'] == expected_step + 1 and expected_batch > 0, 'KEY_PORT_STEP_ORDER')
            expected_step, expected_batch = batch['step'], 0
        require_condition(batch['batch'] == expected_batch, 'KEY_PORT_BATCH_ORDER')
        expected_batch += 1
    require_condition(port['batches'] and expected_step == steps - 1 and expected_batch > 0, 'KEY_PORT_EVERY_STEP_SENT')
    return len(port['batches'])


def verify_window(window, chunks_seen):
    require_non_proof_posture(window)
    require_condition(window.get('schema') == WINDOW_SCHEMA and window.get('role') == 'local_runtime_diagnostic'
         and window.get('evidence_class') == 'klog2_initial_export_artifact_stream'
         and window.get('verdict') == 'pass' and window.get('window') == 'descriptor_to_stop_report_ack'
         and window.get('keyboard') == KEYBOARD and isinstance(window.get('expected_operation'), dict), 'WINDOW_VERDICT')
    program = window.get('program')
    require_condition(isinstance(program, dict) and program.get('program_id') == PROGRAM_ID
         and is_digest(program.get('program_digest')) and is_int(program.get('key_events'))
         and program['key_events'] > 0, 'WINDOW_PROGRAM')
    milestones = window.get('milestones')
    require_condition(isinstance(milestones, dict) and milestones.get('shell_ready') is True
         and milestones.get('input_ready') is True and milestones.get('failure') is None
         and milestones.get('awaiting_stop_report') is False and milestones.get('search_session_open') is False
         and isinstance(milestones.get('stop_report'), dict)
         and is_int(milestones.get('completed_steps')) and milestones['completed_steps'] > 0
         and milestones.get('released_steps') == milestones['completed_steps']
         and milestones.get('observed_chunk_count') == chunks_seen
         and milestones.get('acknowledged_chunk_count') == chunks_seen, 'WINDOW_MILESTONES')
    steps = milestones['completed_steps']
    # The window's own source-fixed operation: every step of the program.
    require_condition(window['expected_operation'] == dict(
        kind=OPERATION, program_id=PROGRAM_ID, program_digest=program['program_digest'], producer_id=DISPLAY_PRODUCER,
        window='descriptor_to_stop_report_ack', keyboard=KEYBOARD, step_count=steps, key_events=program['key_events'],
        chunk_seq_start=0, maximum_chunks=MAX_CHUNKS), 'WINDOW_EXPECTED_OPERATION_COMPLETE')
    criteria = window.get('criteria')
    require_condition(isinstance(criteria, dict) and criteria, 'WINDOW_CRITERIA_PRESENT')
    covered = []
    for criterion in criteria.values():
        require_condition(isinstance(criterion, dict) and criterion.get('verdict') == 'pass'
             and isinstance(criterion.get('steps'), list) and criterion['steps'], 'WINDOW_CRITERION_PASS')
        for step in criterion['steps']:
            require_condition(isinstance(step, dict) and is_int(step.get('step')) and isinstance(step.get('step_id'), str)
                 and isinstance(step.get('evidence'), list) and step['evidence'], 'WINDOW_STEP_EVIDENCE')
            covered.append(step['step'])
    require_condition(sorted(covered) == list(range(steps)), 'WINDOW_EVERY_STEP_ONCE')
    transitions = window.get('transitions')
    require_condition(isinstance(transitions, list), 'WINDOW_TRANSITIONS')
    released = [t.get('step') for t in transitions if isinstance(t, dict) and t.get('kind') == 'step_released']
    completed = [t.get('step') for t in transitions if isinstance(t, dict) and t.get('kind') == 'step_completed']
    require_condition(released == list(range(steps)) and completed == list(range(steps)), 'WINDOW_RELEASE_COMPLETE_ORDER')
    return steps, sorted(criteria)


def verify_binding(binding, operation, worker, request):
    require_condition(isinstance(binding, dict) and binding.get('acceptance_eligible') is False
         and binding.get('release_proof') is False and binding.get('point_observation_only') is True
         and binding.get('target_full_pid') == DISPLAY_PID and is_hex64(binding.get('export_identity_digest'))
         and bytes.fromhex(binding['export_identity_digest']) != ZERO
         and is_int(binding.get('export_generation')) and binding['export_generation'] > 0, 'DISPLAY_EXPORT_BINDING')
    start = operation.get('qemu_start_identity')
    require_condition(is_int(operation.get('qemu_process_id')) and operation['qemu_process_id'] > 1 and isinstance(start, str) and start
         and binding.get('qemu_process_id') == operation['qemu_process_id']
         and binding.get('qemu_process_start_identity_digest') == sha(start.encode()).hex()
         and binding.get('endpoint_binding_digest') == sha((worker['run_id'] + ':' + start + ':fd5').encode()).hex()
         and binding.get('kernel_sha256') == request['kernel_sha256'][7:]
         and binding.get('host_ram_backend_len') == RAM_BYTES
         and all(is_int(binding.get(k)) and binding[k] > 0 for k in ('host_ram_backend_dev', 'host_ram_backend_ino', 'mapping_lease_id'))
         and all(is_hex64(binding.get(k)) and bytes.fromhex(binding[k]) != ZERO
                 for k in ('host_ram_backend_generation_id', 'host_ram_backend_generation_digest', 'mapping_receipt_digest')),
         'LOADED_KERNEL_PROCESS_RAM_BINDING')
    require_condition(binding['host_ram_backend_generation_id'] == sha((worker['run_id'] + ':' + str(binding['host_ram_backend_dev'])
         + ':' + str(binding['host_ram_backend_ino'])).encode()).hex(), 'FRESH_RAM_GENERATION_RUN_JOIN')
    return binding['export_identity_digest']


def verify_chunks(output, window, export, reader):
    """Every chunk the window ACKed is the persisted file, record and frame."""
    chunks, hashes = window.get('chunks'), window.get('raw_chunk_sha256')
    require_condition(isinstance(chunks, list) and isinstance(hashes, list)
         and 1 <= len(chunks) == len(hashes) <= MAX_CHUNKS
         and window.get('durable_chunk_count') == len(chunks), 'CHUNK_COUNT')
    prefix = os.path.join(output, 'klog2', 'initial-export', export)
    descriptor = window.get('stream_descriptor')
    require_condition(isinstance(descriptor, dict) and descriptor.get('producer_id') == DISPLAY_PRODUCER
         and isinstance(descriptor.get('stream_id'), str) and re.fullmatch('[0-9a-f]{32}', descriptor['stream_id']) is not None
         and is_digest(descriptor.get('descriptor_digest')), 'STREAM_DESCRIPTOR_REPORT')
    desc_wire, desc_receipt, _ = read_durable_record(reader, prefix, 1, 1, 104)
    require_condition(read_u16_le(desc_wire, 0) == 1 and desc_wire[4:20].hex() == descriptor['stream_id']
         and desc_wire[4:20] != bytes(16) and read_u32_le(desc_wire, 20) == DISPLAY_PRODUCER
         and read_u64_le(desc_wire, 48) == 0 and desc_wire[72:104].hex() == descriptor['descriptor_digest'][7:]
         and desc_receipt.get('payload_path') is None and desc_receipt.get('payload_sha256') is None
         and desc_receipt.get('host_commit_seq') is None, 'DESCRIPTOR_RECORD_BINDING')
    payload, total, event_seq = hashlib.sha256(), 0, 0
    record_cursor = guest_cursor = publication = None
    for index, (chunk, expected) in enumerate(zip(chunks, hashes)):
        require_condition(isinstance(chunk, dict) and is_digest(expected)
             and all(is_int(chunk.get(k)) and chunk[k] >= 0 for k in ('chunk_seq', 'host_commit_seq', 'record_seq',
                     'record_consumer_cursor', 'payload_len', 'guest_ack_consumer_cursor', 'status_publication_seq'))
             and chunk['chunk_seq'] == index and chunk['host_commit_seq'] == index + 1 and chunk['record_seq'] == index + 2
             and chunk['status_publication_seq'] % 2 == 0, 'ACK_SEQUENCE')
        require_condition((guest_cursor is None or chunk['guest_ack_consumer_cursor'] > guest_cursor)
             and (publication is None or chunk['status_publication_seq'] > publication), 'ACK_CONSUMED_CAUSAL_PROGRESS')
        frame, receipt, size = read_durable_record(reader, prefix, index + 2, 2, 96)
        require_condition(record_cursor is None or chunk['record_consumer_cursor'] == record_cursor + size, 'RECORD_CURSOR_PROGRESS')
        record_cursor, guest_cursor, publication = (chunk['record_consumer_cursor'], chunk['guest_ack_consumer_cursor'],
                                                    chunk['status_publication_seq'])
        name = f'chunk-{index:020}-{expected[7:]}.klog'
        observed, chunk_size, data = reader(os.path.join(prefix, name), 1024 * 1024, 0o600, True)
        chunk_digest = sha(b'kagiroi.artifact_stream.chunk.v1\0' + data)
        require_condition(observed == expected and chunk_size == chunk['payload_len'] and len(data) >= 64
             and chunk.get('payload_digest') == chunk_digest.hex()
             and receipt.get('payload_sha256') == expected[7:] and receipt.get('host_commit_seq') == index + 1
             and receipt.get('payload_path') == f'/kagiroi-output/klog2/initial-export/{export}/{name}', 'RAW_PAYLOAD_DIGEST')
        require_condition(frame[:16] == desc_wire[4:20] and read_u32_le(frame, 16) == DISPLAY_PRODUCER
             and frame[20:24] == bytes(4) and read_u64_le(frame, 24) == index and read_u32_le(frame, 32) == 0
             and read_u32_le(frame, 36) == read_u32_le(frame, 40) == chunk_size and frame[64:96] == chunk_digest, 'CHUNK_FRAME_BINDING')
        seq, producer, flags = read_u64_le(data, 8), read_u32_le(data, 16), read_u16_le(data, 22)
        committed, count, dropped = read_u32_le(data, 36), read_u32_le(data, 40), read_u32_le(data, 44)
        require_condition(data[:4] == b'KLG2' and read_u16_le(data, 4) == 1 and seq == index and producer == DISPLAY_PRODUCER
             and committed == len(data) and dropped == 0 and flags & ~1 == 0, 'KLOG_CHUNK_HEADER')
        offset, found, header = 64, 0, 64 if flags & 1 else 48
        while offset + header <= len(data):
            sequence = read_u64_le(data, offset + 8)
            length = read_u16_le(data, offset + (48 if flags & 1 else 32))
            end = offset + ((header + length + 7) & ~7)
            require_condition(sequence == event_seq + 1 and end <= len(data), 'KLOG_EVENT_SEQUENCE')
            event_seq, found, offset = sequence, found + 1, end
        require_condition(offset == len(data) and found == count and found > 0, 'KLOG_UNPARSED_BYTES')
        payload.update(data)
        total += len(data)
    require_condition(window.get('payload_bytes') == total and window.get('payload_digest') == 'sha256:' + payload.hexdigest()
         and window['milestones'].get('last_producer_event_seq') == event_seq, 'WINDOW_PAYLOAD_DIGEST')
    return dict(chunks=len(chunks), bytes=total, events=event_seq, guest_ack_cursor=guest_cursor,
                payload_digest='sha256:' + payload.hexdigest())


def verify_worker(worker, worker_sha, receipt, request, request_sha):
    require_non_proof_posture(worker)
    require_condition(worker.get('schema') == WORKER_SCHEMA and worker.get('role') == 'diagnostic_fallback'
         and worker_sha == receipt.get('worker_result_sha256') and worker.get('request') == request
         and worker.get('request_sha256') == request_sha[7:] and worker.get('run_id') == receipt['run_id']
         and worker.get('operation') == OPERATION and worker.get('succeeded') is True and worker.get('error') is None
         and worker.get('outer_vm_stop_required') is True, 'WORKER_SAME_REQUEST_RUN')
    operation, cleanup = worker.get('operation_result'), worker.get('cleanup')
    # Say why, instead of only that the backend differs: the records of this
    # capture are compared with fixed ones taken at the profile's display.
    require_condition(not isinstance(operation, dict)
         or device_display(operation.get('gpu_device')) in (None, PROFILE_DISPLAY), 'WORKER_DISPLAY_SIZE_FIXED')
    require_condition(isinstance(operation, dict) and isinstance(cleanup, dict)
         and operation.get('kvm') == {'present': True, 'enabled': True} and operation.get('loaded_image_bytes_verified') is True
         and is_int(operation.get('qemu_exit_code')) and operation['qemu_exit_code'] == 0
         and operation.get('qmp_quit_acknowledged') is True and operation.get('qemu_main_executable_sha256') == QEMU_SHA256
         and operation.get('capture_mode') == OPERATION and operation.get('devices') == PCI_INPUT_QEMU_ARGS_V1
         and operation.get('gpu_device') == GPU_DEVICE and 'contract_vm' not in operation and 'input_gpu' not in operation
         and isinstance(operation.get('capture'), dict)
         and all(cleanup.get(k) is True for k in ('qemu_terminal_observed', 'serial_drain_joined', 'stderr_drain_joined', 'ram_exact_fd_reclaimed'))
         and cleanup.get('forced_cleanup') is False and is_int(cleanup.get('ram_bytes_before')) and cleanup['ram_bytes_before'] == RAM_BYTES
         and is_int(cleanup.get('ram_bytes_after')) and cleanup['ram_bytes_after'] == 0
         and cleanup.get('ram_location_scope') == 'worker_private_filesystem', 'WORKER_COMPLETE_CLEANUP_AND_BACKEND')
    return operation


def verify(root, command, source, action, semantic, producer):
    require_condition(isinstance(command, list) and len(command) == 14
         and command[:3] == ['bash', 'scripts/tests/kagiroi_mac_vz_containerization_controller_test.sh', '--input-vm-capture']
         and command[11] == os.path.join(root, 'out', 'run', 'input-workload-input-v1-' + source)
         and command[13] == os.path.join(root, 'out', 'run', 'containerization-input-vm-capture-v1-' + source), 'EXACT_INPUT_COMMAND')
    producer.validate(root, source, command[12], 'input')
    reader, workload, evidence = producer.stable, command[11], command[13]
    manifest_sha, _, manifest_blob = reader(os.path.join(workload, 'manifest.json'), 65536, 0o400, True)
    manifest = json.loads(manifest_blob)
    verify_manifest(manifest, manifest_sha, command[12], source)
    receipt_path = os.path.join(evidence, 'input-capture.json')
    receipt_sha, receipt = read_json(reader, receipt_path, 1024 * 1024)
    verify_capture_lifecycle(receipt)
    require_condition(receipt.get('source_generation') == 'sha256:' + source and receipt.get('action_id') == 'sha256:' + action
         and receipt.get('semantic_env_digest') == semantic and receipt.get('workload_manifest_sha256') == manifest_sha
         and receipt.get('operation') == OPERATION, 'SOURCE_ACTION_SEMANTIC_BINDING')
    producer_sha, _, _ = reader(os.path.join(workload, 'producer.json'), 65536, 0o400, True)
    require_condition(producer_sha == receipt.get('workload_producer_sha256'), 'ACTUAL_PRODUCER_RECEIPT')
    request_sha, request = read_json(reader, os.path.join(evidence, 'input-inputs', 'request.json'), 16384)
    expected = dict(schema=REQUEST_SCHEMA, run_nonce=request.get('run_nonce'), git_commit=manifest['git_commit'],
                    source_generation='sha256:' + source, broker_action_id='sha256:' + action, owner_episode_digest=receipt['owner_episode_digest'],
                    kernel_sha256=manifest['kernel']['sha256'], raw_kernel_sha256=manifest['raw_kernel']['sha256'],
                    spec_loader_sha256=manifest['spec_loader']['sha256'], spec_loader_pa=manifest['spec_loader_pa'], spec_hash=manifest['spec_hash'],
                    unix_epoch_seconds=manifest['unix_epoch_seconds'], timeout_secs=180)
    require_condition(request == expected and producer.digest(request.get('run_nonce'))
         and request_sha == receipt.get('request_sha256') and receipt.get('run_id') == 'input-vm-' + request_sha,
         'FRESH_REQUEST_EXACT_SOURCE_RUN')
    output = os.path.join(evidence, 'input-output')
    worker_sha, worker = read_json(reader, os.path.join(output, 'input-worker-result.json'))
    operation = verify_worker(worker, worker_sha, receipt, request, request_sha)
    capture = operation['capture']
    export = verify_binding(capture.get('binding'), operation, worker, request)
    window_path = os.path.join(output, 'klog2', 'initial-export', export, WINDOW_FILE)
    window_sha, window = read_json(reader, window_path)
    # The persisted window diagnostic is exactly the report the worker returned.
    require_condition(window == capture, 'WINDOW_DIAGNOSTIC_IS_WORKER_CAPTURE')
    steps, criteria = verify_window(window, len(window.get('chunks') or []))
    batches = verify_key_port(worker.get('fixed_key_input'), steps)
    verified = verify_chunks(output, window, export, reader)
    verified.update(window=WINDOW_SCHEMA, program_id=PROGRAM_ID, program_digest=window['program']['program_digest'],
                    steps=steps, criteria=criteria, key_port_batches=batches, export_identity_digest=export,
                    acceptance_eligible=False, release_proof=False, direct_merge=False)
    result = {'path': receipt_path, 'digest': receipt_sha, 'schema': receipt['schema'], 'role': receipt['role'],
              **{k: receipt[k] for k in ('observed_states', 'start_call_count', 'stop_call_count', 'agent_close_call_count',
                 'process_create_call_count', 'process_start_call_count', 'process_wait_call_count', 'process_kill_call_count',
                 'process_reap_observed_count', 'process_delete_call_count', 'process_exit_code', 'operation_task_terminal',
                 'workspace_cleanup_observed', 'status', 'quarantined', 'input_trees_unchanged', 'workload_manifest_sha256',
                 'workload_producer_sha256', 'request_sha256', 'worker_result_sha256', 'run_id', 'owner_episode_digest', 'capture_valid')},
              'verified_window': verified, 'window_diagnostic_sha256': window_sha,
              'acceptance_eligible': False, 'release_proof': False, 'direct_merge': False}
    return result
