// Synthetic host fixture. Its preparer ran no native tests; the importing
// owner exercises it through the production collector below.
// API: fixture() -> (challenge Scope, 39 canonical interaction12 RecordV1 values).
// All PID/IRQ/DMA/capability/pixel/clock values below are model values copied from
// gpu_virgl_composition_contract::interaction_codec::chain, not runtime evidence.
// No page publication, ACK, syscall, GPU, physical clock or rootfs effect occurs.
//
// The chain now runs in gpu_controlq_runtime_contract, sourced from
// libraryOS/displayos/tests/support/gpu_virgl_composition_contract.rs.
// The production pure command body is borrowed read-only below; it is not copied.
// New Input/Frame/Stopped/Parent record references use transport::record_digest,
// including sequence; the original chain's arbitrary hash(payload) is not reused.
// Timing binds the original input prefix, SeatCycle domain, exact Frame record,
// and SHA256 of the actual pure serializer's full flush command byte prefix.
// Its four ascending millisecond samples are explicitly synthetic model values.
//
// One crate-level test module, so the included DisplayOS tests run here once.
// This fixture supplies no live/proof/authority state.

#[allow(dead_code)]
#[allow(
    unexpected_cfgs,
    reason = "the desktop's files name the desktop's features"
)]
#[path = "../../../displayos/src/drivers/virtio/gpu/virgl_composition.rs"]
pub(crate) mod composition;
use abi::{capability::CapToken, endpoint_dma as native_dma, pci_irq as irq, proof::Digest256};
use composition::*;
use libos_common::{
    input_bootstrap_export,
    input_target_window::{self as target, Device, Input, InputEvent, Ready, Scope},
    mac_graphics_frame,
    mac_graphics_gpu::{self as g, CommandV1, FrameEvidenceV1},
    mac_graphics_gtk_surface::{GTK_APP_ID, GTK_ENTRY_SHA256, GtkSurfaceV1, ShmSpanV1},
    mac_graphics_interaction::{
        self as w, ActionV1, FocusV1, InputCycleV1, SeatBindingV1, SeatCycleV1, TimingV3,
    },
    mac_graphics_interaction_gpu::InteractionGpuFrameV1 as Frame,
    mac_graphics_interaction_stopped::InteractionGpuStoppedV1 as Stop,
    mac_graphics_interaction_transport::{self as t, RecordV1},
    mac_graphics_keymap::{self as keymap, OutcomeV1, RequestV1},
    spawn_policy,
};
use sha2::{Digest, Sha256};
use std::vec::Vec;

// Read source bindings at fixture preparation (not an execution identity):
// gpu_virgl_composition_contract.rs before it moved under tests/support/
// sha256:b06b8dba57e925fdb968d7c914d9b2d4fcc95ace2d508bf832edceaefd3210e8
// libraryOS/displayos/src/drivers/virtio/gpu/virgl_composition.rs
// sha256:3a01a502dfe1cec78b249aedbd0c8e7fa0d4b6245bb07ca3496d5bb219880172
// libraryOS/common/src/mac_graphics_interaction_transport.rs
// sha256:c40e5a4b2752f3795ef9af7bc7168c60eb142f5678375d008f0517c2116f8a5e
// libraryOS/common/src/mac_graphics_interaction_window.rs
// sha256:2c9de3d0a837fff94a7f80fc3679631cdaa17eccabf6888bde287c7aa34218d1
// libraryOS/common/src/mac_graphics_interaction_final.rs
// sha256:126aef0e344d5a03df5e9273d28649721c1f9da897d42c6364d6cf5037bcc621
//
// The host collector used during preparation has been retired. This fixture
// takes its Scope and input records from libos_common::input_target_window.

fn put(b: &mut [u8], offset: usize, value: u32) {
    b[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn word(b: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(b[offset..offset + 4].try_into().unwrap())
}

fn caps() -> [u8; CAPSET_BYTES] {
    let mut b = [0; CAPSET_BYTES];
    for (off, value) in [
        (0, 1),
        (4, 2),
        (68, 2),
        (264, 300),
        (280, 1),
        (288, 1 << 5),
        (300, 1),
    ] {
        put(&mut b, off, value);
    }
    b
}

fn config() -> Config {
    Config {
        lifecycle_generation: 7,
        context_id: 2,
        output_resource: 1,
        source_resources: [3, 4],
        vertex_resource: 5,
        output_width: 1280,
        output_height: 720,
        output_stride: 5120,
        backing_iova: 0x80000000,
        backing_bytes: 5120 * 720,
        sources: [
            SurfaceGeometry {
                width: 32,
                height: 16,
                stride: 128,
            },
            SurfaceGeometry {
                width: 16,
                height: 12,
                stride: 64,
            },
        ],
    }
}

fn response(c: Command) -> [u8; 24] {
    let mut b = [0; 24];
    put(&mut b, 0, 0x1100);
    put(&mut b, 4, 1);
    b[8..16].copy_from_slice(&c.fence_id.to_le_bytes());
    put(&mut b, 16, c.context_id);
    b
}

struct Owner {
    session: Composition,
    fence: u64,
    used: u16,
}
impl Owner {
    fn command(&mut self) -> Command {
        self.fence += 1;
        let c = self.session.begin(self.fence).unwrap();
        self.session.validate_pending(7, c.bytes()).unwrap();
        self.used = self.used.wrapping_add(1);
        self.session.complete(7, self.used, &response(c)).unwrap();
        c
    }
    fn bootstrap(&mut self) -> Vec<Command> {
        let mut commands = Vec::new();
        for _ in 0..40 {
            if self.session.phase() == Phase::Ready {
                return commands;
            }
            commands.push(self.command());
        }
        panic!("unbounded bootstrap");
    }
}

fn hash(bytes: &[u8]) -> Digest256 {
    Digest256(Sha256::digest(bytes).into())
}

fn ready() -> Ready {
    let scope = Scope {
        target_pid: 2,
        namespace: spawn_policy::display_bootstrap_pid_namespace_v1().raw(),
        export_generation: 1,
        nonce: 1,
        domain_epoch: 1,
        grant_generation: 1,
        export_identity: Digest256([1; 32]),
        pages_digest: Digest256([2; 32]),
        commit_digest: input_bootstrap_export::activation_commit_digest(
            &abi::iommu_activation::CommitReceipt {
                nonce: 1,
                backend: 1,
                domain_epoch: 1,
                evidence_digest: [3; 32],
                final_journal_digest: [4; 32],
            },
        ),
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

fn surface() -> GtkSurfaceV1 {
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

fn binding(inside: bool) -> SeatBindingV1 {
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

fn input(cycle: u32, prior_frame: Digest256, prior_prefix: Digest256) -> InputCycleV1 {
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

fn receipt(command: Command, used: u16) -> CommandV1 {
    CommandV1 {
        context_id: command.context_id,
        request_bytes: command.bytes().len() as u32,
        queue: target::FrameCompletionV1 {
            lifecycle_generation: 7,
            command: word(command.bytes(), 0),
            response_type: 0x1100,
            fence_id: command.fence_id,
            avail_idx: used.wrapping_add(20),
            expected_used_idx: used,
            used_idx: used,
            head_id: 0,
            used_length: 24,
            response_flags: 1,
        },
    }
}

fn transcript(generation: u64, ordinal: u32, packets: &[Vec<u8>]) -> Digest256 {
    let mut h = Sha256::new();
    h.update((g::REQUEST_DOMAIN.len() as u32).to_le_bytes());
    h.update(g::REQUEST_DOMAIN);
    h.update(1u32.to_le_bytes());
    h.update(generation.to_le_bytes());
    h.update(ordinal.to_le_bytes());
    h.update((packets.len() as u32).to_le_bytes());
    for (index, p) in packets.iter().enumerate() {
        h.update((index as u32).to_le_bytes());
        h.update((p.len() as u32).to_le_bytes());
        h.update(p);
    }
    Digest256(h.finalize().into())
}

fn chain() -> (
    Ready,
    SeatBindingV1,
    Vec<Frame>,
    Vec<(InputCycleV1, Digest256)>,
    Vec<Digest256>,
    Stop,
) {
    let ready = ready();
    let binding = binding(false);
    let baseline = surface();
    let mut cfg = config();
    cfg.sources = [
        SurfaceGeometry {
            width: 1280,
            height: 720,
            stride: 5120,
        },
        SurfaceGeometry {
            width: baseline.span.width,
            height: baseline.span.height,
            stride: baseline.span.stride,
        },
    ];
    let mut owner = Owner {
        session: Composition::begin_interaction12(cfg, 1, &caps()).unwrap(),
        fence: 0,
        used: 65520,
    };
    assert_eq!(
        owner.session.observation_mode(),
        ObservationMode::Interaction12
    );
    owner.bootstrap();
    let mut frames = Vec::new();
    let mut inputs = Vec::new();
    let mut digests = Vec::new();
    let mut prior_prefix = Digest256::zero();
    for ordinal in 1..=12u32 {
        let gtk = GtkSurfaceV1 {
            commit_sequence: baseline.commit_sequence + u64::from(ordinal - 1),
            owned_revision: baseline.owned_revision + u64::from(ordinal - 1),
            pixels_bgra_digest: if ordinal % 2 == 1 { [2; 32] } else { [3; 32] },
            ..baseline
        };
        let mut dma = ready.devices[0].dma;
        let mut gpu_irq = ready.devices[0].irq;
        gpu_irq.intid = 56;
        gpu_irq.delivered = u64::from(ordinal);
        dma.binding_resource = ready.scope.expected_gpu.binding_resource;
        dma.binding_incarnation = ready.scope.expected_gpu.binding_generation;
        dma.endpoint = ready.scope.expected_gpu.endpoint;
        dma.irq_resource = 0x10000000 | gpu_irq.intid;
        let sources = [
            g::SourceV1 {
                resource_id: 3,
                width: 1280,
                height: 720,
                stride_bytes: 5120,
                x: 0,
                y: 0,
                owner_id: 2,
                window_id: 1,
                surface_id: 6,
                revision: 1,
                bgra_digest: Digest256([8; 32]),
            },
            g::SourceV1 {
                resource_id: 4,
                width: gtk.span.width,
                height: gtk.span.height,
                stride_bytes: gtk.span.stride,
                x: 430,
                y: 160,
                owner_id: u64::from(gtk.pid),
                window_id: u64::from(gtk.window_id),
                surface_id: u64::from(gtk.surface_id),
                revision: gtk.owned_revision,
                bgra_digest: Digest256(gtk.pixels_bgra_digest),
            },
        ];
        let prior_digest = digests.last().copied().unwrap_or(Digest256::zero());
        let cycle_input = (ordinal > 1).then(|| input(ordinal - 1, prior_digest, prior_prefix));
        let input_digest = cycle_input.map_or(Digest256::zero(), |i| {
            t::record_digest(t::input_sequence(i.cycle).unwrap(), t::INPUT, &i.encode())
        });
        let seat = cycle_input.map(|i| {
            let before = frames.last().map(|f: &Frame| f.evidence.gtk).unwrap();
            let start = 64 + u64::from(i.cycle - 1) * 48;
            SeatCycleV1 {
                cycle: i.cycle,
                action: i.action,
                binding_digest: binding.digest(),
                input_prefix_digest: i.prefix_digest(),
                before_owned: before,
                after_surface_digest: w::surface_digest(&gtk),
                after_pixels_digest: Digest256(gtk.pixels_bgra_digest),
                native_wire_digest: hash(&i.cycle.to_le_bytes()),
                after_commit: gtk.commit_sequence,
                after_revision: gtk.owned_revision,
                first_key_start: start,
                first_key_end: start + 24,
                first_key_written_end: start + 24,
                final_written_end: start + 48,
                pointer_route: 1,
            }
        });
        owner
            .session
            .begin_frame(
                ordinal,
                sources.map(|s| SurfaceInput {
                    identity: SurfaceIdentity {
                        owner_id: s.owner_id,
                        window_id: s.window_id,
                        surface_id: s.surface_id,
                        revision: s.revision,
                        bgra_digest: Some(s.bgra_digest.0),
                    },
                    x: s.x,
                    y: s.y,
                }),
            )
            .unwrap();
        let rgb = Digest256(if ordinal % 2 == 1 { [10; 32] } else { [11; 32] });
        let bgra = Digest256(if ordinal % 2 == 1 { [12; 32] } else { [13; 32] });
        let mut commands = Vec::new();
        let mut packets = Vec::new();
        for _ in 0..32 {
            if owner.session.phase() == Phase::Held {
                break;
            }
            if let Some(spec) = owner.session.staging() {
                owner.session.staged(spec).unwrap();
            }
            if owner.session.phase() == Phase::Pixels {
                owner
                    .session
                    .retain_readback(
                        7,
                        ordinal,
                        PixelDigests {
                            rgb: rgb.0,
                            bgra: bgra.0,
                        },
                    )
                    .unwrap();
            }
            let c = owner.command();
            packets.push(c.bytes().to_vec());
            commands.push(receipt(c, owner.used));
        }
        assert_eq!(owner.session.phase(), Phase::Held);
        assert_eq!(commands.len(), 13);
        let mut evidence = FrameEvidenceV1 {
            scope: ready.scope,
            ordinal,
            frame_id: commands[12].queue.fence_id,
            lifecycle_generation: 7,
            framebuffer_pfn: 0x100,
            arena_pages: 902,
            backing_iova: cfg.backing_iova,
            width: 1280,
            height: 720,
            stride_bytes: 5120,
            context_id: 2,
            output_resource: 1,
            vertex_resource: 5,
            scanout_id: 0,
            actual_hardware_domain: 3,
            ready_digest: target::record_digest(1, target::READY, &ready.encode()),
            input_digest,
            previous_frame_digest: prior_digest,
            rgb_digest: rgb,
            bgra_digest: bgra,
            expected_rgb_digest: rgb,
            expected_bgra_digest: bgra,
            oracle_binding_digest: Digest256::zero(),
            ordered_requests_digest: transcript(7, ordinal, &packets),
            sources,
            dma,
            irq: gpu_irq,
            clear: mac_graphics_frame::ClearReadbackV1 {
                lifecycle_generation: 7,
                context_id: 1,
                resource_id: 2,
                clear_fence: 1,
                clear_used_idx: 1,
                readback_fence: 2,
                readback_used_idx: 2,
                pixel_bgra_digest: Sha256::digest([0u8, 0, 255, 255].repeat(64)).into(),
            },
            configuration: None,
            gtk,
            commands: commands.try_into().unwrap(),
            startup: None,
        };
        evidence.oracle_binding_digest = evidence.pixel_oracle_binding();
        for (index, p) in packets.iter().enumerate() {
            let (expected, len) = evidence.expected_request(index);
            assert_eq!(p.as_slice(), &expected[..len]);
        }
        let frame = Frame { evidence, seat };
        assert!(frame.valid());
        assert_eq!(frame.expected_native_draw_count(), ordinal * 2);
        assert_eq!(Frame::decode(&frame.encode()), Some(frame));
        let prior = frames.last().zip(digests.last()).map(|(p, d)| (p, *d));
        assert!(frame.matches(
            &ready,
            evidence.ready_digest,
            (ordinal > 1).then_some(&binding),
            cycle_input.as_ref().map(|i| (i, input_digest)),
            inputs.last().map(|(i, d)| (i, *d)),
            prior
        ));
        owner.session.ack_frame(7, ordinal, rgb.0).unwrap();
        if let Some(i) = cycle_input {
            prior_prefix = i.prefix_digest();
            inputs.push((i, input_digest));
        }
        digests.push(t::record_digest(
            t::frame_sequence(ordinal).unwrap(),
            t::FRAME,
            &frame.encode(),
        ));
        frames.push(frame);
    }
    owner.session.begin_cleanup().unwrap();
    let mut cleanup = Vec::new();
    for _ in 0..21 {
        let c = owner.command();
        cleanup.push(receipt(c, owner.used));
    }
    assert_eq!(owner.session.phase(), Phase::Closed);
    let last = frames[11].evidence;
    let mut gpu_dma = last.dma;
    gpu_dma.phase = native_dma::DISABLED;
    let physical = target::Stopped {
        scope: ready.scope,
        ready_digest: last.ready_digest,
        input_digest: inputs[10].1,
        dma: ready.devices.map(|d| native_dma::Observation {
            phase: native_dma::DISABLED,
            ..d.dma
        }),
        irqs: ready.devices.map(|d| irq::LineObservation {
            operation: irq::RETIRE_LINE,
            phase: irq::RETIRED,
            delivered: 11,
            ..d.irq
        }),
        unmap_mask: 3,
        reset_mask: 3,
        quiesced_mask: 3,
        binding_digest: ready.binding_digest,
        gpu: target::GpuClosedV1 {
            lifecycle_generation: 7,
            completed_frames: 12,
            close_steps: 127,
            unregister_count: 1,
            cpu_unmapped: 1,
            last_frame_digest: digests[11],
            dma: gpu_dma,
            irq: last.irq,
        },
    };
    let stopped = Stop {
        physical,
        context_id: 2,
        output_resource: 1,
        cleanup_commands: 21,
        acknowledged_frame_digest: digests[11],
        input_prefix_digest: inputs[10].0.prefix_digest(),
        cleanup_terminal: cleanup[20],
    };
    assert!(stopped.valid());
    assert!(stopped.matches(
        &ready,
        last.ready_digest,
        (&inputs[10].0, inputs[10].1),
        &frames[11],
        digests[11]
    ));
    (ready, binding, frames, inputs, digests, stopped)
}

fn record(sequence: u64, kind: u32, bytes: &[u8]) -> RecordV1 {
    assert_eq!(t::kind_at(sequence), Some(kind));
    assert!(bytes.len() <= t::MAX_PAYLOAD);
    let mut value = RecordV1 {
        sequence,
        kind,
        length: bytes.len(),
        digest: t::record_digest(sequence, kind, bytes),
        payload: [0; t::MAX_PAYLOAD],
    };
    value.payload[..bytes.len()].copy_from_slice(bytes);
    value
}

fn parent(ready: &Ready, stopped_digest: Digest256) -> target::ParentClosed {
    // Original baseline host fixture grant/observation model, with the exact new
    // interaction12 Stopped record digest. No live capability is issued or used.
    let grant = abi::input_lifecycle::InputLifecycleGrantV1 {
        version: 1,
        size: 88,
        grantor_pid: spawn_policy::ORCHESTRATOROS_PID,
        target_pid: ready.scope.target_pid,
        target_namespace: ready.scope.namespace,
        request_signal: CapToken {
            res_id: 0xd0000011,
            rights: 2,
            mac: 11,
        },
        completion_read: CapToken {
            res_id: 0xd0000012,
            rights: 1,
            mac: 12,
        },
        binding_set_digest: ready.binding_digest,
        ..Default::default()
    };
    let baseline = abi::eventtx::EventTxObserveReplyV1 {
        version: 1,
        size: 112,
        flags: 0,
        capability: grant.completion_read,
        resource_incarnation: 1,
        publication_epoch: 1,
        stats: abi::eventtx::EventTxStatsV1 {
            version: 1,
            event_id: 18,
            owner_pid: spawn_policy::ORCHESTRATOROS_PID,
            target_pid: spawn_policy::ORCHESTRATOROS_PID,
            rate: 1,
            burst: 1,
            tokens: 1,
            active_events: 1,
            ..Default::default()
        },
    };
    let mut completion = baseline;
    completion.stats.signals_total = 1;
    target::ParentClosed {
        scope: ready.scope,
        stopped_digest,
        grant,
        baseline,
        completion,
    }
}

/// Return a challenge and the 39 original, canonical model records. This helper
/// provides no transport ACK, live clock, GPU/input result or acceptance proof.
pub fn fixture() -> (Scope, Vec<RecordV1>) {
    let (ready, binding, frames, inputs, frame_digests, stopped) = chain();
    let mut challenge = ready.scope;
    challenge.address_root = 0;
    assert!(challenge.valid_challenge());
    let mut records = Vec::with_capacity(t::FINAL_SEQUENCE as usize);
    records.push(record(1, t::READY, &ready.encode()));
    records.push(record(2, t::OPEN, &ready.scope.encode()));
    records.push(record(3, t::FRAME, &frames[0].encode()));
    assert_eq!(records[2].digest, frame_digests[0]);
    records.push(record(t::ARMED_SEQUENCE, t::ARMED, &binding.encode()));
    for cycle in 1..=w::CYCLES {
        let index = (cycle - 1) as usize;
        let (input, input_digest) = inputs[index];
        let frame = frames[index + 1];
        let input_record = record(t::input_sequence(cycle).unwrap(), t::INPUT, &input.encode());
        assert_eq!(input_record.digest, input_digest);
        records.push(input_record);
        let frame_record = record(
            t::frame_sequence(cycle + 1).unwrap(),
            t::FRAME,
            &frame.encode(),
        );
        assert_eq!(frame_record.digest, frame_digests[index + 1]);
        let seat = frame.seat.unwrap();
        let (flush, flush_length) = frame.expected_request(12);
        let start = u64::from(cycle) * 100; // synthetic millisecond fixture samples
        let timing = TimingV3 {
            cycle,
            scope_digest: hash(&frame.evidence.scope.encode()),
            input_prefix_digest: input.prefix_digest(),
            seat_digest: w::digest(
                b"Kagiroi.MacGraphics.Interaction12.SeatCycle.V1\0",
                &seat.encode(),
            ),
            frame_digest: frame_record.digest,
            flush_digest: hash(&flush[..flush_length]),
            samples_ms: [
                Some(start),
                Some(start + 1),
                Some(start + 2),
                Some(start + 3),
            ],
            loss: 0,
            backward_mask: 0,
            first_owned_candidate: Some(w::FirstOwnedCandidateV1::from_surface(
                &frame.evidence.gtk,
                Some(start + 2),
            )),
            startup: None,
        };
        records.push(frame_record);
        records.push(record(
            t::timing_sequence(cycle).unwrap(),
            t::TIMING,
            &timing.encode(),
        ));
    }
    let stopped_record = record(t::STOPPED_SEQUENCE, t::STOPPED, &stopped.encode());
    let parent = parent(&ready, stopped_record.digest);
    records.push(stopped_record);
    records.push(record(
        t::FINAL_SEQUENCE,
        t::PARENT_CLOSED,
        &parent.encode(),
    ));
    assert_eq!(records.len(), 39);
    for (index, value) in records.iter().enumerate() {
        assert_eq!(value.sequence, index as u64 + 1);
    }
    (challenge, records)
}
