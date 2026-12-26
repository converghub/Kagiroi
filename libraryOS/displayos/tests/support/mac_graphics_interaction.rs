//! Shared synthetic hardware, GTK and input fixtures for the host contract tests.
use super::input_target_window::{self as target, Device, Input, InputEvent, Ready, Scope};
use super::mac_graphics_gtk_surface::{GTK_APP_ID, GTK_ENTRY_SHA256, GtkSurfaceV1, ShmSpanV1};
use super::mac_graphics_interaction::{ActionV1, FocusV1, InputCycleV1, SeatBindingV1};
use super::mac_graphics_keymap::{self as keymap, OutcomeV1, RequestV1};
use super::{input_bootstrap_export, spawn_policy};
use abi::{endpoint_dma as native_dma, pci_irq as irq, proof::Digest256};
use sha2::{Digest, Sha256};

pub(super) fn hash(bytes: &[u8]) -> Digest256 {
    Digest256(Sha256::digest(bytes).into())
}

pub(super) fn ready() -> Ready {
    let scope = Scope {
        target_pid: 2,
        namespace: spawn_policy::display_bootstrap_pid_namespace_v1().raw(),
        export_generation: 1,
        nonce: 1,
        domain_epoch: 1,
        grant_generation: 1,
        export_identity: Digest256([1; 32]),
        pages_digest: Digest256([2; 32]),
        commit_digest: Digest256([3; 32]),
        address_root: 4096,
        prior_host_commit: 3,
        prior_record_cursor: 456,
        prior_guest_ack_cursor: 288,
        expected_gpu: input_bootstrap_export::CohortBindingV1 {
            binding_resource: 0xf0000023,
            endpoint: 40,
            binding_generation: 1,
            hardware_domain: 3,
            purpose: abi::iommu_bootinfo::PURPOSE_DISPLAY,
            domain_generation: 1,
        },
    };
    Ready {
        scope,
        binding_digest: Digest256([4; 32]),
        devices: core::array::from_fn(|i| {
            let irq = irq::LineObservation {
                version: 1,
                size: 64,
                operation: irq::OBSERVE_LINE,
                phase: irq::BOUND,
                owner_pid: 2,
                intid: 48 + i as u32,
                trigger: 4,
                resource_incarnation: 5 + i as u64,
                address_root: 4096,
                ring_generation: 2,
                delivered: 0,
                lost: 0,
            };
            Device {
                dma: native_dma::Observation {
                    phase: native_dma::ENABLED,
                    owner_pid: 2,
                    dma_resource: 0x40000001 + i as u32,
                    mapping_generation: 10 + i as u64,
                    binding_resource: 0xf0000002 + i as u32 * 2,
                    endpoint_resource: 0xf0000003 + i as u32 * 2,
                    binding_incarnation: 20 + i as u64,
                    endpoint_incarnation: 30 + i as u64,
                    domain_epoch: 1,
                    backend: 1,
                    address_root: 4096,
                    address_incarnation: 2,
                    endpoint: 24 + i as u32 * 8,
                    namespace: spawn_policy::display_bootstrap_pid_namespace_v1().raw(),
                    irq_resource: 0x10000000 | irq.intid,
                    irq_incarnation: irq.resource_incarnation,
                    irq_ring_generation: irq.ring_generation,
                },
                irq,
                queue_size: 64,
                used_baseline: 0,
                role: i as u32 + 1,
            }
        }),
    }
}

pub(super) fn surface() -> GtkSurfaceV1 {
    GtkSurfaceV1 {
        source_namespace: spawn_policy::USER_NAMESPACE_OCI_STAGING_ID,
        pid: 4103,
        client_tag: 1,
        peer_pid: 4103,
        peer_uid: 0,
        peer_gid: 0,
        window_id: 2,
        surface_id: 12,
        xdg_surface_id: 13,
        toplevel_id: 14,
        buffer_id: 15,
        pool_id: 16,
        format: 0,
        span: ShmSpanV1 {
            offset: 0,
            width: 448,
            height: 309,
            stride: 1792,
            pool_len: 553728,
        },
        configured_serial: 2,
        acked_serial: 2,
        commit_sequence: 2,
        owned_revision: 1,
        request_seq: 9,
        request_trace: 18,
        launch_digest: [1; 32],
        entry_digest: GTK_ENTRY_SHA256,
        pixels_bgra_digest: [2; 32],
        app_id_digest: Sha256::digest(GTK_APP_ID.as_bytes()).into(),
    }
}

pub(super) fn binding(inside: bool) -> SeatBindingV1 {
    let request = RequestV1::new(hash(&ready().scope.encode()).0, 1, 4103, 1, 33, 0).unwrap();
    let mut outcome = OutcomeV1::new(&request, 8206, 3, 4);
    outcome.gtk_peer_pid = 4103;
    outcome.keymap_fd = 5;
    outcome.attempted_mask = 255;
    outcome.raw_results = [
        0,
        5,
        keymap::US_KEYMAP.len() as i64,
        0,
        keymap::KEYMAP_SEALS,
        16,
        0,
        0,
    ];
    SeatBindingV1 {
        focus: FocusV1 {
            gtk_pid: 4103,
            client_tag: 1,
            window_id: 2,
            surface_id: 12,
            epoch: 1,
            keyboard_object: 33,
            pointer_object: 34,
        },
        request_seq: 7,
        request_trace: 11,
        helper_pid: 8206,
        helper_exit_status: 0,
        keymap_written_end: 16,
        focus_written_end: 64,
        sender_closed: true,
        pointer_route: if inside { 2 } else { 1 },
        request,
        outcome,
    }
}

pub(super) fn input(cycle: u32, prior_frame: Digest256, prior_prefix: Digest256) -> InputCycleV1 {
    let ready = ready();
    let action = ActionV1::for_cycle(cycle).unwrap();
    let mut input = Input {
        scope: ready.scope,
        ready_digest: target::record_digest(1, target::READY, &ready.encode()),
        count: 6,
        events: [InputEvent::default(); 16],
        irqs: ready.devices.map(|d| d.irq),
    };
    let mut used = [((cycle - 1) * 3) as u16; 2];
    for (index, (slot, kind, code, value)) in [
        (0, 1, action.evdev(), 1),
        (0, 1, action.evdev(), 0),
        (0, 0, 0, 0),
        (1, 3, 0, 8192),
        (1, 3, 1, 16384),
        (1, 0, 0, 0),
    ]
    .into_iter()
    .enumerate()
    {
        input.events[index] = InputEvent {
            sequence: index as u32 + 1,
            slot,
            irq_delivery: cycle as u64,
            used_index: used[slot as usize],
            descriptor: index as u16,
            kind,
            code,
            value,
            endpoint: ready.devices[slot as usize].dma.endpoint,
        };
        used[slot as usize] += 1;
    }
    for irq in &mut input.irqs {
        irq.delivered = cycle as u64;
    }
    InputCycleV1 {
        cycle,
        action,
        prior_frame_digest: prior_frame,
        prior_input_prefix: prior_prefix,
        input,
    }
}
