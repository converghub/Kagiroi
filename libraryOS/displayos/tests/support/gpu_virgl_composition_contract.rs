//! Host wire/FSM fixtures only; no real DMA, GPU terminal or pixel claim.
#![deny(dead_code, unused_imports)]
#![warn(unused_variables)]
use super::virgl_composition as composition;
use composition::*;
use libos_common::{
    input_bootstrap_export, input_target_window, mac_graphics_gpu, mac_graphics_gtk_surface,
    mac_graphics_interaction, mac_graphics_interaction_gpu, mac_graphics_interaction_stopped,
    mac_graphics_keymap, spawn_policy,
};

#[test]
fn dawn_shader_declarations_precede_the_numbered_instructions() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/drivers/virtio/gpu");
    let mut checked = 0;
    for entry in std::fs::read_dir(&dir)
        .unwrap()
        .chain(std::fs::read_dir(dir.join("spatial")).unwrap())
    {
        let path = entry.unwrap().path();
        if path.extension().and_then(|s| s.to_str()) != Some("tgsi") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let mut lines = source.lines();
        assert!(matches!(lines.next(), Some("VERT" | "FRAG")), "{path:?}");
        let mut last = "";
        for (offset, line) in lines
            .skip_while(|s| s.starts_with("DCL ") || s.starts_with("IMM["))
            .enumerate()
        {
            let (index, op) = line.split_once(": ").expect(line);
            assert_eq!(
                index.parse::<usize>().ok(),
                Some(offset),
                "{path:?}: {line}"
            );
            assert_ne!(last, "END", "{path:?}");
            last = op;
        }
        assert_eq!(last, "END", "{path:?}");
        checked += 1;
    }
    assert!(checked > 0);
}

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
fn inputs(revision: u64) -> [SurfaceInput; 2] {
    [
        SurfaceInput {
            identity: SurfaceIdentity {
                owner_id: 11,
                window_id: 21,
                surface_id: 31,
                revision,
                bgra_digest: Some([1; 32]),
            },
            x: 64,
            y: 32,
        },
        SurfaceInput {
            identity: SurfaceIdentity {
                owner_id: 12,
                window_id: 22,
                surface_id: 32,
                revision,
                bgra_digest: Some([2; 32]),
            },
            x: 72,
            y: 36,
        },
    ]
}
fn session() -> Composition {
    Composition::new(config(), 1, &caps()).unwrap()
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
    fn new() -> Self {
        Self {
            session: session(),
            fence: 0,
            used: 65520,
        }
    }
    fn command(&mut self) -> Command {
        self.fence += 1;
        let c = self.session.begin(self.fence).unwrap();
        self.session.validate_pending(7, c.bytes()).unwrap();
        if let Phase::Shader { kind, offset } = c.phase {
            // The fixed renderer accepts no TGSI comment syntax. Check
            // every chunk of the actual payload, not just the source.
            let end = 36 + (word(c.bytes(), 32) >> 16) as usize * 4;
            let text = &c.bytes()[56..end];
            if end < c.bytes().len() {
                assert_eq!(c.bytes().len(), end + 28);
                assert!((11..=33).contains(&kind) && kind % 2 == 1);
                let id = 0x124 + u32::from(kind - 10);
                assert_eq!(
                    core::array::from_fn(|i| word(c.bytes(), end + 4 * i)),
                    [52 | 6 << 16, id - 1, id, 0, 0, 0, 0]
                );
            }
            assert!(
                !text.contains(&b'#') && !text.contains(&b'\r'),
                "{kind} at {offset}"
            );
            assert!(text.is_ascii());
        }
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
    fn frame(&mut self, ordinal: u32) -> Vec<Command> {
        self.session
            .begin_frame(ordinal, inputs(ordinal as u64))
            .unwrap();
        let mut commands = Vec::new();
        for _ in 0..24 {
            if let Some(spec) = self.session.staging() {
                self.session.staged(spec).unwrap();
            }
            if self.session.phase() == Phase::Pixels {
                self.session
                    .retain_readback(
                        7,
                        ordinal,
                        PixelDigests {
                            rgb: [3; 32],
                            bgra: [4; 32],
                        },
                    )
                    .unwrap();
            }
            if self.session.phase() == Phase::Held {
                return commands;
            }
            commands.push(self.command());
        }
        panic!("unbounded frame");
    }
}

#[test]
fn pinned_capset1_standard_float_vertex_formats_are_implicit() {
    // d3c970599 reports optional packed vertex formats in this mask. Its
    // ordinary F32x4/F32x2 decode path uses GL_FLOAT without advertised bits.
    let mut cap = caps();
    put(&mut cap, 196, 0);
    assert!(Composition::new(config(), 1, &cap).is_ok());
}

#[test]
fn actual_capset_masks_and_negotiated_feature_are_required() {
    assert_eq!(
        Composition::new(config(), 0, &caps()).err(),
        Some(Error::Feature)
    );
    for offset in [0, 4, 68, 264, 280, 288, 300] {
        let mut cap = caps();
        put(&mut cap, offset, 0);
        assert_eq!(
            Composition::new(config(), 1, &cap).err(),
            Some(Error::Capset)
        );
    }
    assert_eq!(
        Composition::new(config(), 1, &caps()[..307]).err(),
        Some(Error::Capset)
    );
}

#[test]
fn resource_collision_dimensions_and_backing_prefix_fail_closed() {
    for defect in 0..12 {
        let mut cfg = config();
        match defect {
            0 => cfg.source_resources[1] = 3,
            1 => cfg.vertex_resource = 1,
            2 => cfg.context_id = 0,
            3 => cfg.lifecycle_generation = 0,
            4 => cfg.backing_iova += 1,
            5 => cfg.backing_iova = u64::MAX & !4095,
            6 => cfg.backing_bytes += 4096, // cannot attach the adjacent queue pages
            7 => cfg.output_stride = u32::MAX - 3,
            8 => cfg.sources[0].height = u32::MAX,
            9 => cfg.sources[0].stride = 124,
            10 => cfg.sources[0].width = 0,
            _ => cfg.output_resource = 2,
        }
        assert!(
            Composition::new(cfg, 1, &caps()).is_err(),
            "defect {defect}"
        );
    }
    let mut cfg = config();
    cfg.sources[0].stride = cfg.backing_bytes / cfg.sources[0].height;
    assert!(Composition::new(cfg, 1, &caps()).is_ok()); // exact FB end is admissible
    cfg.sources[0].stride += 4;
    assert!(Composition::new(cfg, 1, &caps()).is_err());
    let mut cfg = config();
    cfg.output_stride += 4;
    cfg.backing_bytes = cfg.output_stride * cfg.output_height;
    assert_eq!(
        Composition::new(cfg, 1, &caps()).err(),
        Some(Error::Geometry)
    );
}

#[test]
fn pinned_wire_offsets_shader_reassembly_and_premultiplied_blend() {
    let mut owner = Owner::new();
    let commands = owner.bootstrap();
    let mut shaders = [Vec::new(), Vec::new()];
    for c in &commands {
        assert!(c.bytes().len() <= 128);
        assert_eq!(c.response_bytes, 24);
        assert_eq!(word(c.bytes(), 4), 1);
        assert_eq!(word(c.bytes(), 20), 0);
        match c.phase {
            Phase::Bootstrap(0) => {
                assert_eq!(c.bytes().len(), 96);
                assert_eq!(word(c.bytes(), 0), 0x200);
                assert_eq!(word(c.bytes(), 16), 2);
                assert_eq!(word(c.bytes(), 28), 0);
            }
            Phase::Bootstrap(2) => {
                assert_eq!(c.bytes().len(), 72);
                assert_eq!(
                    (
                        word(c.bytes(), 0),
                        word(c.bytes(), 24),
                        word(c.bytes(), 28),
                        word(c.bytes(), 32),
                        word(c.bytes(), 36)
                    ),
                    (0x204, 3, 2, 1, 8)
                );
                assert_eq!(
                    (
                        word(c.bytes(), 40),
                        word(c.bytes(), 44),
                        word(c.bytes(), 64)
                    ),
                    (32, 16, 1)
                );
            }
            Phase::Bootstrap(3) => {
                assert_eq!(c.bytes().len(), 48);
                assert_eq!(
                    (
                        word(c.bytes(), 24),
                        word(c.bytes(), 28),
                        word(c.bytes(), 40)
                    ),
                    (3, 1, 2048)
                );
                assert_eq!(
                    u64::from_le_bytes(c.bytes()[32..40].try_into().unwrap()),
                    0x80000000
                );
            }
            Phase::Shader { kind, offset } => {
                assert_eq!(word(c.bytes(), 0), 0x207);
                assert_eq!(word(c.bytes(), 24) as usize, c.bytes().len() - 32);
                let header = word(c.bytes(), 32);
                assert_eq!(header & 0xffff, 1 | (4 << 8));
                assert_eq!(header >> 16, ((c.bytes().len() - 32) / 4 - 1) as u32);
                assert_eq!(word(c.bytes(), 36), 0x108 + kind as u32);
                let text = if kind == 0 {
                    VERTEX_TGSI
                } else {
                    FRAGMENT_TGSI
                };
                assert_eq!(
                    word(c.bytes(), 44),
                    if offset == 0 {
                        ((text.len() + 3) & !3) as u32
                    } else {
                        (1 << 31) | offset as u32
                    }
                );
                assert_eq!(shaders[kind as usize].len(), offset);
                assert!(c.bytes()[56..].len() <= 72);
                shaders[kind as usize].extend_from_slice(&c.bytes()[56..]);
            }
            Phase::Bootstrap(12) => {
                assert_eq!(c.bytes().len(), 80);
                let rt = word(c.bytes(), 48);
                assert_eq!(rt & 1, 1);
                assert_eq!((rt >> 1) & 7, 0);
                assert_eq!((rt >> 4) & 31, 1);
                assert_eq!((rt >> 9) & 31, 0x13);
                assert_eq!((rt >> 14) & 7, 0);
                assert_eq!((rt >> 17) & 31, 1);
                assert_eq!((rt >> 22) & 31, 0x13);
                assert_eq!((rt >> 27) & 15, 15);
            }
            Phase::Bootstrap(20) => {
                assert_eq!(c.bytes().len(), 60);
                assert_eq!(word(c.bytes(), 44), 1 | (2 << 24));
                assert_eq!(word(c.bytes(), 56), 0x688);
            }
            _ => {}
        }
    }
    for (kind, text) in [VERTEX_TGSI, FRAGMENT_TGSI].into_iter().enumerate() {
        assert_eq!(&shaders[kind][..text.len()], text);
        assert!(shaders[kind][text.len()..].iter().all(|v| *v == 0));
    }
}

#[test]
fn shader_wrong_handle_offset_length_and_generation_never_reach_avail() {
    for defect in 0..5 {
        let mut owner = Owner::new();
        while !matches!(owner.session.phase(), Phase::Shader { .. }) {
            owner.command();
        }
        owner.command(); // continuation, rather than the initial text packet
        let c = owner.session.begin(owner.fence + 1).unwrap();
        let mut bytes = c.bytes().to_vec();
        match defect {
            0 => put(&mut bytes, 36, 0x999),
            1 => put(&mut bytes, 44, 1 << 31),
            2 => put(&mut bytes, 24, 128),
            3 => {
                bytes.pop();
            }
            _ => {}
        }
        assert!(
            owner
                .session
                .validate_pending(if defect == 4 { 8 } else { 7 }, &bytes)
                .is_err()
        );
        assert_eq!(owner.session.phase(), Phase::Unknown);
        assert_eq!(owner.session.pending(), Some(c));
        assert!(owner.session.begin(owner.fence + 2).is_err());
    }
}

#[test]
fn staging_alias_can_only_be_reused_after_exact_upload_terminal() {
    for defect in 0..5 {
        let mut owner = Owner::new();
        owner.bootstrap();
        owner.session.begin_frame(1, inputs(1)).unwrap();
        let mut spec = owner.session.staging().unwrap();
        match defect {
            0 => spec.iova += 4096,
            1 => spec.bytes += 4,
            2 => spec.ordinal = 2,
            3 => spec.kind = StagingKind::Source(1),
            _ => spec.identity.as_mut().unwrap().revision += 1,
        }
        assert_eq!(owner.session.staged(spec), Err(Error::Staging));
    }
    let mut owner = Owner::new();
    owner.bootstrap();
    owner.session.begin_frame(1, inputs(1)).unwrap();
    let first = owner.session.staging().unwrap();
    owner.session.staged(first).unwrap();
    let c = owner.session.begin(owner.fence + 1).unwrap();
    assert!(owner.session.staging().is_none());
    assert!(owner.session.vertex_bytes().is_none());
    assert_eq!(owner.session.staged(first), Err(Error::Staging));
    assert_eq!(owner.session.pending(), Some(c));
    assert_eq!(owner.session.phase(), Phase::Unknown);
}

#[test]
fn two_actual_draws_readback_direction_and_flush_are_bound_to_each_frame() {
    let mut owner = Owner::new();
    owner.bootstrap();
    for ordinal in 1..=3 {
        let commands = owner.frame(ordinal);
        let ops: Vec<_> = commands.iter().map(|c| word(c.bytes(), 0)).collect();
        assert_eq!(
            ops,
            [
                0x205, 0x205, 0x205, 0x207, 0x207, 0x207, 0x207, 0x207, 0x207, 0x207, 0x207, 0x206,
                0x104
            ]
        );
        assert_eq!(commands[11].bytes().len(), 72);
        assert_eq!(
            (
                word(commands[11].bytes(), 36),
                word(commands[11].bytes(), 40),
                word(commands[11].bytes(), 56),
                word(commands[11].bytes(), 64),
                word(commands[11].bytes(), 68)
            ),
            (1280, 720, 1, 5120, 3686400)
        );
        for index in [7, 10] {
            assert_eq!(commands[index].bytes().len(), 84);
            assert_eq!(word(commands[index].bytes(), 32), 8 | (12 << 16));
            assert_eq!(
                (
                    word(commands[index].bytes(), 40),
                    word(commands[index].bytes(), 44)
                ),
                (4, 5)
            );
        }
        let facts = owner.session.frame_facts().unwrap();
        assert_eq!(facts.ordinal, ordinal);
        assert!(facts.uploads.iter().all(Option::is_some));
        assert!(facts.draws.iter().all(Option::is_some));
        assert_eq!(
            facts.readback.unwrap().used_idx.wrapping_add(1),
            facts.flush.unwrap().used_idx
        );
        assert!(owner.session.staging().is_none());
        owner.session.ack_frame(7, ordinal, [3; 32]).unwrap();
    }
    assert!(owner.session.begin_frame(4, inputs(4)).is_err());
}

#[test]
fn hold_pixel_ack_and_cleanup_prefixes_are_not_implicitly_released() {
    let mut owner = Owner::new();
    owner.bootstrap();
    owner.frame(1);
    assert_eq!(owner.session.begin_cleanup(), Err(Error::Order));
    assert_eq!(owner.session.phase(), Phase::Unknown);
    let mut owner = Owner::new();
    owner.bootstrap();
    owner.frame(1);
    assert_eq!(owner.session.ack_frame(7, 1, [9; 32]), Err(Error::Digest));
    let mut owner = Owner::new();
    owner.bootstrap();
    owner.frame(1);
    owner.session.ack_frame(7, 1, [3; 32]).unwrap();
    owner.session.begin_cleanup().unwrap();
    let mut cleanup = Vec::new();
    for _ in 0..21 {
        cleanup.push(owner.command());
    }
    assert_eq!(owner.session.phase(), Phase::Closed);
    assert!(
        cleanup[..10]
            .iter()
            .all(|c| word(c.bytes(), 32) & 0xff == 3)
    );
    assert_eq!(
        cleanup[10..14]
            .iter()
            .map(|c| (word(c.bytes(), 0), word(c.bytes(), 24)))
            .collect::<Vec<_>>(),
        [(0x203, 5), (0x203, 4), (0x203, 3), (0x203, 1)]
    );
    assert_eq!(
        cleanup[14..20]
            .iter()
            .map(|c| (word(c.bytes(), 0), word(c.bytes(), 24)))
            .collect::<Vec<_>>(),
        [
            (0x107, 5),
            (0x107, 4),
            (0x107, 3),
            (0x102, 5),
            (0x102, 4),
            (0x102, 3)
        ]
    );
    assert_eq!(word(cleanup[20].bytes(), 0), 0x201);
}

#[test]
fn unknown_terminal_single_pending_and_fence_replay_retain_custody() {
    for defect in 0..8 {
        let mut owner = Owner::new();
        let c = owner.session.begin(1).unwrap();
        let mut r = response(c).to_vec();
        match defect {
            0 => put(&mut r, 4, 0),
            1 => put(&mut r, 8, 2),
            2 => put(&mut r, 16, 9),
            3 => put(&mut r, 20, 1),
            4 => put(&mut r, 0, 0x1200),
            5 => {
                r.pop();
            }
            6 => r.push(0),
            _ => {}
        }
        assert!(
            owner
                .session
                .complete(if defect == 7 { 8 } else { 7 }, 1, &r)
                .is_err()
        );
        assert_eq!(owner.session.phase(), Phase::Unknown);
        assert_eq!(owner.session.pending(), Some(c));
        assert!(owner.session.complete(7, 1, &response(c)).is_err());
    }
    let mut owner = Owner::new();
    owner.command();
    assert_eq!(owner.session.begin(1).err(), Some(Error::Fence));
    let mut owner = Owner::new();
    let c = owner.session.begin(1).unwrap();
    assert_eq!(owner.session.begin(2).err(), Some(Error::Order));
    assert_eq!(owner.session.pending(), Some(c));
    let mut owner = Owner::new();
    owner.command();
    let c = owner.session.begin(2).unwrap();
    assert!(
        owner
            .session
            .complete(7, owner.used.wrapping_add(2), &response(c))
            .is_err()
    );
}

#[test]
fn changed_source_identity_or_unversioned_digest_cannot_enter_next_frame() {
    for defect in 0..5 {
        let mut owner = Owner::new();
        owner.bootstrap();
        owner.frame(1);
        owner.session.ack_frame(7, 1, [3; 32]).unwrap();
        let mut next = inputs(1);
        match defect {
            0 => next[1].identity.surface_id = 31,
            1 => next[0].identity.owner_id += 1,
            2 => next[0].identity.bgra_digest = Some([8; 32]),
            3 => next[0].identity.revision = 0,
            _ => next[0].x = u32::MAX,
        }
        assert!(owner.session.begin_frame(2, next).is_err());
    }
}

#[test]
fn local_surface_ids_are_scoped_to_owner_and_fence_exhaustion_is_rejected() {
    let mut owner = Owner::new();
    owner.bootstrap();
    let mut next = inputs(1);
    next[1].identity.surface_id = next[0].identity.surface_id;
    owner.session.begin_frame(1, next).unwrap(); // distinct owners may use the same Wayland ID
    let mut owner = Owner::new();
    owner.bootstrap();
    next[1].identity.owner_id = next[0].identity.owner_id;
    assert_eq!(owner.session.begin_frame(1, next), Err(Error::Identity));
    let mut owner = Owner::new();
    assert_eq!(owner.session.begin(u64::MAX).err(), Some(Error::Fence));
}

#[test]
fn pinned_y_top_and_two_quad_offsets_preserve_source_orientation() {
    let mut owner = Owner::new();
    owner.bootstrap();
    owner.session.begin_frame(1, inputs(1)).unwrap();
    for _ in 0..2 {
        let spec = owner.session.staging().unwrap();
        owner.session.staged(spec).unwrap();
        owner.command();
    }
    let bytes = owner.session.vertex_bytes().unwrap();
    let float = |offset| f32::from_bits(word(&bytes, offset));
    assert!((float(0) + 0.9).abs() < 0.000001);
    assert!((float(4) - 0.9111111).abs() < 0.000001);
    assert_eq!((float(16), float(20)), (0., 1.));
    assert!((float(52) - 0.8666667).abs() < 0.000001);
    assert_eq!((float(64), float(68)), (0., 0.));
    assert!((float(96) + 0.8875).abs() < 0.000001);
    assert_eq!(float(116), 1.);
    let spec = owner.session.staging().unwrap();
    assert_eq!(spec.bytes, 192);
    assert_eq!(spec.iova, config().backing_iova);
    assert_eq!(spec.identity, None);
}

#[path = "mac_graphics_interaction.rs"]
mod interaction_fixture;
#[path = "tgsi.rs"]
mod tgsi;

// Synthetic hardware/GTK fixtures; actual shared code and driver packets are
// exercised, never actual DMA, live GPU pixels or a clock provider.
mod interaction_codec {
    use super::*;
    use abi::{endpoint_dma as native_dma, pci_irq as irq, proof::Digest256};
    use input_target_window::{self as target, Ready};
    use interaction_fixture::{binding, hash, input, ready, surface};
    use libos_common::mac_graphics_frame;
    use mac_graphics_gpu::{self as g, CommandV1, FrameEvidenceV1};
    use mac_graphics_gtk_surface::GtkSurfaceV1;
    use mac_graphics_interaction::{self as w, InputCycleV1, SeatBindingV1, SeatCycleV1};
    use mac_graphics_interaction_gpu::InteractionGpuFrameV1 as Frame;
    use mac_graphics_interaction_stopped::InteractionGpuStoppedV1 as Stop;
    use sha2::{Digest, Sha256};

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
    fn new_record_digest(bytes: &[u8]) -> Digest256 {
        hash(bytes)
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
            let input_digest =
                cycle_input.map_or(Digest256::zero(), |i| new_record_digest(&i.encode()));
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
            digests.push(new_record_digest(&frame.encode()));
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

    fn baseline_fixture(e: FrameEvidenceV1) -> g::GpuFrameV1 {
        g::GpuFrameV1::from_evidence(e, None)
    }

    #[test]
    fn twelve_new_frames_bind_actual_driver_packets_seat_prefix_and_twenty_one_cleanup() {
        let (ready, _, frames, inputs, digests, stopped) = chain();
        assert_eq!(frames.len(), 12);
        assert_eq!(inputs.len(), 11);
        assert_eq!(w::TOTAL_EVENTS, 66);
        assert_eq!(Frame::BYTES, 3056);
        assert_eq!(Stop::BYTES, 1080);
        assert_eq!(Stop::decode(&stopped.encode()), Some(stopped));
        assert!(!stopped.physical.valid()); // Original close remains baseline3.
        let mut old = stopped.physical;
        old.gpu.completed_frames = 3;
        assert!(old.valid());
        assert_eq!(target::Stopped::decode(&old.encode()), Some(old));
        assert!(old.matches(&ready, old.ready_digest, old.input_digest));
        assert!(!stopped.matches(
            &ready,
            stopped.physical.ready_digest,
            (&inputs[9].0, inputs[9].1),
            &frames[11],
            digests[11]
        ));
    }
    #[test]
    fn new_wire_rejects_old_wire_unknown_or_mixed_mode_caps_and_every_truncated_length() {
        let (_, _, frames, _, _, stopped) = chain();
        let wire = frames[11].encode();
        for (at, v) in [
            (4, 2u32),
            (224, 0),
            (224, 13),
            (304, 0),
            (304, 1),
            (304, 3),
            (308, 6),
            (308, 25),
        ] {
            let mut b = wire;
            b[at..at + 4].copy_from_slice(&v.to_le_bytes());
            assert!(Frame::decode(&b).is_none(), "offset {at} value {v}");
        }
        for len in 0..Frame::BYTES {
            assert!(Frame::decode(&wire[..len]).is_none());
        }
        let mut over = wire.to_vec();
        over.push(0);
        assert!(Frame::decode(&over).is_none());
        let old = baseline_fixture(frames[0].evidence);
        assert!(old.valid());
        assert_eq!(g::GpuFrameV1::decode(&old.encode()), Some(old));
        assert!(Frame::decode(&old.encode()).is_none());
        let beyond = baseline_fixture(frames[11].evidence);
        assert!(!beyond.valid());
        assert!(g::GpuFrameV1::decode(&beyond.encode()).is_none());
        assert!(g::GpuFrameV1::decode(&frames[0].encode()).is_none());
        assert!(g::GpuStoppedV1::decode(&stopped.encode()).is_none());
        let mut b = stopped.encode();
        b[8..12].copy_from_slice(&1u32.to_le_bytes());
        assert!(Stop::decode(&b).is_none());
        let mut b = stopped.encode();
        b[12..16].copy_from_slice(&9u32.to_le_bytes());
        assert!(Stop::decode(&b).is_none());
        let mut b = stopped.encode();
        b[940..944].copy_from_slice(&6u32.to_le_bytes());
        assert!(Stop::decode(&b).is_none());
        for len in 0..Stop::BYTES {
            assert!(Stop::decode(&stopped.encode()[..len]).is_none());
        }
    }
    #[test]
    fn final_stop_rejects_close_or_cleanup_mutations_and_wrong_original_digest() {
        let (ready, _, frames, inputs, digests, stopped) = chain();
        for defect in 0..17 {
            let mut s = stopped;
            match defect {
                0 => s.physical.gpu.completed_frames = 3,
                1 => s.physical.gpu.close_steps = 126,
                2 => s.physical.gpu.unregister_count = 0,
                3 => s.physical.gpu.cpu_unmapped = 0,
                4 => s.cleanup_commands = 20,
                5 => s.cleanup_terminal.queue.fence_id -= 1,
                6 => {
                    s.cleanup_terminal.queue.used_idx =
                        s.cleanup_terminal.queue.used_idx.wrapping_sub(1)
                }
                7 => {
                    s.cleanup_terminal.queue.avail_idx =
                        s.cleanup_terminal.queue.avail_idx.wrapping_sub(1)
                }
                8 => s.acknowledged_frame_digest = Digest256([88; 32]),
                9 => s.input_prefix_digest = Digest256([88; 32]),
                10 => s.physical.unmap_mask = 1,
                11 => s.physical.reset_mask = 1,
                12 => s.physical.quiesced_mask = 1,
                13 => s.physical.irqs[0].ring_generation += 1,
                14 => s.physical.dma[0].mapping_generation += 1,
                15 => s.physical.input_digest = Digest256([88; 32]),
                _ => s.physical.irqs[0].delivered = 0,
            }
            assert!(
                !s.matches(
                    &ready,
                    stopped.physical.ready_digest,
                    (&inputs[10].0, inputs[10].1),
                    &frames[11],
                    digests[11]
                ),
                "defect {defect}"
            );
        }
    }
    #[test]
    fn frame_counter_pixels_before_owned_input_prefix_and_causal_chain_fail_closed() {
        let (ready, binding, frames, inputs, digests, _) = chain();
        for defect in 0..11 {
            let mut f = frames[1];
            match defect {
                0 => {
                    f.evidence.commands[0].queue.used_idx =
                        f.evidence.commands[0].queue.used_idx.wrapping_add(1)
                }
                1 => f.evidence.previous_frame_digest = Digest256([91; 32]),
                2 => f.evidence.input_digest = Digest256([91; 32]),
                3 => f.seat.as_mut().unwrap().input_prefix_digest = Digest256([91; 32]),
                4 => f.seat.as_mut().unwrap().before_owned = frames[1].evidence.gtk,
                5 => f.evidence.gtk.commit_sequence = frames[0].evidence.gtk.commit_sequence,
                6 => f.evidence.gtk.owned_revision = frames[0].evidence.gtk.owned_revision,
                7 => f.evidence.rgb_digest = frames[0].evidence.rgb_digest,
                8 => f.evidence.ordered_requests_digest = Digest256([91; 32]),
                9 => f.evidence.dma.binding_incarnation += 1,
                _ => f.evidence.irq.ring_generation += 1,
            }
            assert!(
                !f.matches(
                    &ready,
                    frames[0].evidence.ready_digest,
                    Some(&binding),
                    Some((&inputs[0].0, inputs[0].1)),
                    None,
                    Some((&frames[0], digests[0]))
                ),
                "defect {defect}"
            );
        }
    }
    #[test]
    fn driver_mode_is_immutable_baseline_rejects_four_and_interaction_rejects_thirteen() {
        let mut old = Owner::new();
        old.bootstrap();
        assert_eq!(old.session.observation_mode(), ObservationMode::Baseline3);
        for ordinal in 1..=3 {
            old.frame(ordinal);
            old.session.ack_frame(7, ordinal, [3; 32]).unwrap();
        }
        assert_eq!(old.session.begin_frame(4, inputs(4)), Err(Error::Order));
        assert_eq!(old.session.first_error(), Some(Error::Order));
        let mut new = Owner {
            session: Composition::begin_interaction12(config(), 1, &caps()).unwrap(),
            fence: 0,
            used: 65520,
        };
        new.bootstrap();
        for ordinal in 1..=12 {
            new.frame(ordinal);
            new.session.ack_frame(7, ordinal, [3; 32]).unwrap();
        }
        assert_eq!(new.session.begin_frame(13, inputs(13)), Err(Error::Order));
        assert_eq!(new.session.first_error(), Some(Error::Order));
        assert_eq!(new.session.begin_frame(1, inputs(1)), Err(Error::Order));
        assert_eq!(
            new.session.observation_mode(),
            ObservationMode::Interaction12
        );
    }

    #[test]
    fn inter_cycle_input_irq_cannot_regress_while_used_cursors_progress() {
        let (ready, binding, frames, inputs, digests, _) = chain();
        let mut previous_input = inputs[0].0;
        for irq in &mut previous_input.input.irqs {
            irq.delivered = 5;
        }
        let previous_input_digest = new_record_digest(&previous_input.encode());
        let mut prior = frames[1];
        prior.evidence.input_digest = previous_input_digest;
        prior.seat.as_mut().unwrap().input_prefix_digest = previous_input.prefix_digest();
        let prior_digest = new_record_digest(&prior.encode());
        let mut current_input = inputs[1].0;
        current_input.prior_frame_digest = prior_digest;
        current_input.prior_input_prefix = previous_input.prefix_digest();
        let current_input_digest = new_record_digest(&current_input.encode());
        let mut current = frames[2];
        current.evidence.previous_frame_digest = prior_digest;
        current.evidence.input_digest = current_input_digest;
        current.seat.as_mut().unwrap().input_prefix_digest = current_input.prefix_digest();
        assert!(prior.valid());
        assert!(current.valid());
        assert!(current_input.matches(&ready, 2, prior_digest, previous_input.prefix_digest()));
        assert_eq!(previous_input.input.irqs[0].delivered, 5);
        assert_eq!(current_input.input.irqs[0].delivered, 2);
        assert!(!current.matches(
            &ready,
            frames[0].evidence.ready_digest,
            Some(&binding),
            Some((&current_input, current_input_digest)),
            Some((&previous_input, previous_input_digest)),
            Some((&prior, prior_digest))
        ));
        assert!(!current.matches(
            &ready,
            frames[0].evidence.ready_digest,
            Some(&binding),
            Some((&current_input, current_input_digest)),
            None,
            Some((&prior, prior_digest))
        ));
        assert!(!current.matches(
            &ready,
            frames[0].evidence.ready_digest,
            Some(&binding),
            Some((&current_input, current_input_digest)),
            Some((&previous_input, Digest256([99; 32]))),
            Some((&prior, prior_digest))
        ));
        for event in &mut current_input.input.events[..6] {
            event.irq_delivery = 5;
        }
        for irq in &mut current_input.input.irqs {
            irq.delivered = 5;
        }
        let new_digest = new_record_digest(&current_input.encode());
        current.evidence.input_digest = new_digest;
        current.seat.as_mut().unwrap().input_prefix_digest = current_input.prefix_digest();
        assert!(current.matches(
            &ready,
            frames[0].evidence.ready_digest,
            Some(&binding),
            Some((&current_input, new_digest)),
            Some((&previous_input, previous_input_digest)),
            Some((&prior, prior_digest))
        ));
        assert_ne!(prior_digest, digests[1]);
    }
}

#[test]
fn desktop_frames_outlive_the_probe_window_and_reuse_the_uploaded_ui_only_after_flush() {
    let mut owner = Owner {
        session: Composition::dawn_desktop(
            config(),
            1,
            &caps(),
            config().backing_bytes as usize + 3 * 4096,
        )
        .unwrap(),
        ..Owner::new()
    };
    for _ in 0..80 {
        if owner.session.phase() == Phase::Ready {
            break;
        }
        owner.command();
    }
    for ordinal in 1..=16 {
        assert_eq!(owner.session.next_desktop_frame().unwrap(), ordinal);
        let mut layers = inputs(u64::from(ordinal));
        let prior = owner.session.desktop_material(ordinal % 2 == 0).unwrap();
        if ordinal > 3 {
            layers[0].identity.bgra_digest = None;
            if ordinal == 4 {
                layers[1].identity.bgra_digest = None;
                owner
                    .session
                    .set_desktop_damage(Some(TextureRegion {
                        x: 4,
                        y: 5,
                        width: 6,
                        height: 3,
                    }))
                    .unwrap();
            } else {
                layers[1] = prior.unwrap();
            }
        }
        owner.session.begin_frame(ordinal, layers).unwrap();
        let mut uploads = 0;
        let mut reads = 0;
        for _ in 0..20 {
            if let Some(spec) = owner.session.staging() {
                if spec.kind == StagingKind::Source(1) {
                    uploads += 1;
                }
                owner.session.staged(spec).unwrap();
            }
            if owner.session.phase() == Phase::Pixels {
                reads += 1;
                owner
                    .session
                    .retain_readback(
                        7,
                        ordinal,
                        PixelDigests {
                            rgb: [3; 32],
                            bgra: [4; 32],
                        },
                    )
                    .unwrap();
            }
            let c = owner.command();
            if ordinal == 4 && c.phase == Phase::Frame(1) {
                assert_eq!(word(c.bytes(), 24), 4);
                assert_eq!(word(c.bytes(), 28), 5);
                assert_eq!(word(c.bytes(), 36), 6);
                assert_eq!(word(c.bytes(), 40), 3);
                assert_eq!(word(c.bytes(), 48), 5 * config().sources[1].stride + 16);
                assert_eq!(word(c.bytes(), 64), config().sources[1].stride);
            }
            if c.phase == Phase::DesktopDraw {
                let mut ops = Vec::new();
                let end = 32 + word(c.bytes(), 24) as usize;
                assert_eq!(end, c.bytes().len());
                let mut at = 32;
                while at < end {
                    let header = word(c.bytes(), at);
                    ops.push(header & 255);
                    at += (1 + (header >> 16) as usize) * 4;
                }
                assert_eq!(at, end);
                assert_eq!(ops, [7, 6, 10, 8, 6, 10, 8]);
            }
            if owner.session.phase() == Phase::Ready {
                break;
            }
        }
        assert_eq!(
            (uploads, reads),
            if ordinal <= 3 {
                (1, 1)
            } else if ordinal == 4 {
                (1, 0)
            } else {
                (0, 0)
            }
        );
        let facts = owner.session.frame_facts().unwrap();
        assert!(facts.flush.is_some());
        if ordinal <= 3 {
            assert!(facts.draws.iter().all(Option::is_some));
            assert!(facts.desktop_draw.is_none());
        } else {
            assert!(facts.draws.iter().all(Option::is_none));
            assert!(facts.desktop_draw.is_some());
        }
    }
    owner.session.begin_cleanup().unwrap();
    for _ in 0..21 {
        owner.command();
    }
    assert_eq!(owner.session.phase(), Phase::Closed);
}

#[test]
fn pixel_witness_requires_hashed_inputs_and_partial_boxes_must_fit() {
    let mut owner = Owner::new();
    owner.bootstrap();
    let mut source = inputs(1);
    source[0].identity.bgra_digest = None;
    assert_eq!(owner.session.begin_frame(1, source), Err(Error::Identity));

    let mut owner = Owner {
        session: Composition::dawn_desktop(
            config(),
            1,
            &caps(),
            config().backing_bytes as usize + 3 * 4096,
        )
        .unwrap(),
        ..Owner::new()
    };
    for _ in 0..80 {
        if owner.session.phase() == Phase::Ready {
            break;
        }
        owner.command();
    }
    let bad = TextureRegion {
        x: u32::MAX,
        y: 0,
        width: 2,
        height: 1,
    };
    assert_eq!(
        owner.session.set_desktop_damage(Some(bad)),
        Err(Error::Geometry)
    );
}

#[test]
fn desktop_resource_backings_are_disjoint_from_scanout_and_control_queue() {
    let c = config();
    let start = c.backing_bytes as usize;
    let mut owner = Owner {
        session: Composition::dawn_desktop(c, 1, &caps(), start + 3 * 4096).unwrap(),
        ..Owner::new()
    };
    let mut attached = Vec::new();
    while owner.session.phase() != Phase::Ready {
        let cmd = owner.command();
        if word(cmd.bytes(), 0) == 0x106 {
            let iova = u64::from_le_bytes(cmd.bytes()[32..40].try_into().unwrap());
            attached.push((word(cmd.bytes(), 24), iova, word(cmd.bytes(), 40)));
        }
    }
    assert_eq!(attached.len(), 3);
    let mut end = c.backing_iova + c.backing_bytes as u64;
    for (i, (id, addr, bytes)) in attached.into_iter().enumerate() {
        assert_eq!(id, 3 + i as u32);
        assert!(addr >= end && addr % 4096 == 0 && bytes > 0);
        end = addr + bytes as u64;
    }
    assert!(end <= c.backing_iova + (start + 3 * 4096) as u64);
    assert!(matches!(
        Composition::dawn_desktop(c, 1, &caps(), start + 2 * 4096),
        Err(Error::Backing)
    ));
}

#[test]
fn maximized_window_and_cursor_keep_disjoint_rows_before_the_boot_texture() {
    let cfg = config();
    let budget = 2 * cfg.backing_bytes as usize
        + 4 * 4096
        + GRAIN_BUFFER_BYTES
        + boot_texture_bytes(cfg.output_width, cfg.output_height).unwrap()
        + cfg.output_stride as usize * CURSOR_ATLAS_ROWS as usize;
    let pipe = Composition::dawn_desktop(cfg, 1, &caps(), budget).unwrap();
    let geometry = pipe.atlas_geometry().unwrap();
    assert_eq!(geometry.width, cfg.output_width);
    assert_eq!(geometry.height, cfg.output_height + CURSOR_ATLAS_ROWS);
    let (atlas, bytes) = pipe.atlas_backing().unwrap();
    assert_eq!(bytes, geometry.height * geometry.stride);
    let (boot, _) = pipe.boot_backing().unwrap();
    assert!(atlas + u64::from(bytes) <= boot);
    // With room for it, what lies over the windows has rows of its own too.
    let rows = overlay_atlas_rows(cfg.output_height);
    let budget = budget + cfg.output_stride as usize * (rows - CURSOR_ATLAS_ROWS) as usize;
    let pipe = Composition::dawn_desktop(cfg, 1, &caps(), budget).unwrap();
    let geometry = pipe.atlas_geometry().unwrap();
    assert_eq!(geometry.height, cfg.output_height + rows);
    let (atlas, bytes) = pipe.atlas_backing().unwrap();
    let (boot, _) = pipe.boot_backing().unwrap();
    assert!(atlas + u64::from(bytes) <= boot);
}

#[test]
fn shared_backing_uses_exact_scatter_ranges_and_fenced_detach_before_reuse() {
    let c = config();
    let limit = 2 * c.backing_bytes as usize
        + 4 * 4096
        + GRAIN_BUFFER_BYTES
        + boot_texture_bytes(c.output_width, c.output_height).unwrap()
        + c.output_stride as usize * CURSOR_ATLAS_ROWS as usize;
    let mut owner = Owner {
        session: Composition::dawn_desktop(c, 1, &caps(), limit).unwrap(),
        ..Owner::new()
    };
    while owner.session.phase() != Phase::Ready {
        owner.command();
    }
    let make = |len| SharedUpload {
        dst: TextureRegion {
            x: 43,
            y: 59,
            width: 8,
            height: 2,
        },
        stride: 128,
        segments: {
            let mut entries = [(0, 0); SHARED_SEGMENTS];
            entries[..2].copy_from_slice(&[(0xa000_0ff8, 8), (0xb000_0000, len)]);
            entries
        },
        count: 2,
    };
    assert_eq!(
        owner.session.start_shared_upload(make(151)),
        Err(Error::Backing)
    );
    owner.session.start_shared_upload(make(152)).unwrap();
    assert_eq!(
        owner.session.start_shared_upload(make(152)),
        Err(Error::Order)
    );
    for op in [0x204, 0x202, 0x207] {
        assert_eq!(word(owner.command().bytes(), 0), op);
    }
    for pass in 0..2 {
        if pass > 0 {
            owner.session.start_shared_upload(make(152)).unwrap();
        }
        let attach = owner.command();
        assert_eq!(word(attach.bytes(), 0), 0x106);
        assert_eq!(word(attach.bytes(), 28), 2);
        assert_eq!(word(attach.bytes(), 32), 0xa000_0ff8);
        assert_eq!(word(attach.bytes(), 40), 8);
        assert_eq!(word(attach.bytes(), 48), 0xb000_0000);
        assert_eq!(word(attach.bytes(), 56), 152);
        let tx = owner.command();
        assert_eq!(word(tx.bytes(), 0), 0x205);
        for (offset, value) in [(24, 43), (28, 59), (36, 8), (40, 2), (48, 0), (64, 128)] {
            assert_eq!(word(tx.bytes(), offset), value);
        }
        assert_eq!(
            owner.session.start_shared_upload(make(152)),
            Err(Error::Order)
        );
        let detach = owner.command();
        assert_eq!(word(detach.bytes(), 0), 0x107);
        assert_eq!(word(detach.bytes(), 24), word(attach.bytes(), 24));
        assert!(attach.fence_id < tx.fence_id && tx.fence_id < detach.fence_id);
        assert_eq!(owner.session.phase(), Phase::Ready);
    }
}

#[test]
fn resident_grains_upload_once_and_each_draw_uses_the_instance_count_and_clock() {
    exercise_resident_grains(false, false, false);
}

#[test]
fn city_resolves_only_the_projected_instances_and_preserves_other_desktop_draws() {
    exercise_resident_grains(true, false, false);
}

#[test]
fn city_uploads_bounded_geometry_once_and_switches_layers_with_depth() {
    exercise_resident_grains(true, true, false);
}

#[test]
fn internet_reuses_the_resident_buffers_with_its_own_mesh_and_traffic() {
    exercise_destination(true, true, false, true, Ground::Unproven, 3);
    exercise_destination(true, false, false, false, Ground::Unproven, 3);
}

#[test]
fn daylight_switches_to_the_unindexed_suffix_or_keeps_the_projected_fallback() {
    exercise_destination(true, true, false, true, Ground::Unproven, 4);
    exercise_destination(true, false, false, false, Ground::Unproven, 4);
}

#[test]
fn a_window_audit_renders_the_resident_scene_then_reads_before_and_after_both_windows() {
    exercise_resident_grains(true, true, true);
}

#[test]
fn a_floating_window_dissolves_with_its_desktop_but_the_pointer_stays_above_it() {
    exercise_layers(true, true, false, true, Ground::Unproven);
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Ground {
    Unproven,
    Full,
    Moved,
    Terminal,
    Toast,
}

#[test]
fn a_carried_toast_and_cursor_fit_over_a_transition_with_both_corridor_layers() {
    exercise_layers(true, true, false, true, Ground::Toast);
}

#[test]
fn skip_the_hidden_desktop_only_with_a_complete_cover_and_keep_the_transition_source() {
    for ground in [Ground::Full, Ground::Moved, Ground::Terminal] {
        exercise_layers(true, true, false, true, ground);
    }
    exercise_layers(true, true, true, false, Ground::Full);
}

fn exercise_resident_grains(city: bool, depth: bool, audit: bool) {
    exercise_layers(city, depth, audit, false, Ground::Unproven)
}

fn desktop_with_brushes(depth: bool) -> Owner {
    desktop_with_config(depth, config())
}

fn desktop_with_config(depth: bool, cfg: Config) -> Owner {
    let capacity = 2 * cfg.backing_bytes as usize
        + 4 * 4096
        + GRAIN_BUFFER_BYTES
        + boot_texture_bytes(cfg.output_width, cfg.output_height).unwrap();
    let mut caps = caps();
    put(&mut caps, 260, 1 << 8);
    if depth {
        put(&mut caps, 4, 2 | 1 << 18);
    }
    let mut owner = Owner {
        session: Composition::dawn_desktop(cfg, 1, &caps, capacity).unwrap(),
        ..Owner::new()
    };
    for _ in 0..256 {
        if owner.session.phase() == Phase::Ready {
            break;
        }
        owner.command();
    }
    assert_eq!(owner.session.grain_capacity(), GRAIN_MAX);
    assert_eq!(owner.session.resident_scene_samples(), 1);
    owner
}

#[test]
fn idle_desktop_prelinks_once_without_3d_resources_and_releases_even_a_partial_set() {
    for (depth, pairs, enter) in [
        (false, 0, false),
        (true, 2, false),
        (true, 3, true),
        (true, 8, true),
        (true, 8, false),
        (true, 9, true),
        (true, 9, false),
        (true, 10, true),
        (true, 10, false),
        (true, 12, true),
        (true, 12, false),
    ] {
        let mut owner = desktop_with_brushes(depth);
        let mut links = Vec::new();
        let mut sent = Vec::new();
        let last_2d = if pairs == 12 { 19 } else { 5 + pairs };
        let last = last_2d + u32::from(enter);
        for ordinal in 1..=last {
            let mut layers = inputs(u64::from(ordinal));
            let active = enter && ordinal == last;
            let _ = owner.session.desktop_material(true).unwrap();
            if ordinal > 3 {
                owner.session.ink = true;
                for layer in &mut layers {
                    layer.identity.bgra_digest = None;
                }
                owner
                    .session
                    .set_grain_draw(
                        Some(GrainDraw {
                            count: 8,
                            uniforms: [0; 20],
                        }),
                        true,
                    )
                    .unwrap();
            }
            owner
                .session
                .set_scene(
                    active.then_some([2, 5]),
                    active.then_some(Projection {
                        area: [0, 0, 1280, 720],
                        layer: 0,
                        covers_shell: false,
                        camera: [0; 36],
                        wake: [0; 28],
                    }),
                )
                .unwrap();
            let now = if ordinal == 6 {
                5020
            } else {
                u64::from(ordinal) * 1000
            };
            // Frame four has recent input, frame six is adjacent to five.
            owner
                .session
                .offer_idle_work(now, if ordinal == 4 { 3990 } else { 0 });
            let prior = links.len();
            owner.session.begin_frame(ordinal, layers).unwrap();
            for _ in 0..FLIGHT_STEPS {
                if let Some(stage) = owner.session.staging() {
                    assert!(active || !matches!(stage.kind, StagingKind::World(_)));
                    owner.session.staged(stage).unwrap();
                }
                if owner.session.phase() == Phase::Pixels {
                    owner
                        .session
                        .retain_readback(
                            7,
                            ordinal,
                            PixelDigests {
                                rgb: [3; 32],
                                bgra: [4; 32],
                            },
                        )
                        .unwrap();
                }
                if owner.session.phase() == Phase::Ready {
                    break;
                }
                let c = owner.command();
                if !active {
                    assert!(!matches!(
                        c.phase,
                        Phase::SceneInit(_)
                            | Phase::WorldInit(_)
                            | Phase::WorldCopy(_)
                            | Phase::WorldTransfer(_)
                    ));
                }
                if let Phase::Shader { kind, offset } = c.phase {
                    if offset == 0 {
                        sent.push(kind);
                    }
                    let end = 36 + (word(c.bytes(), 32) >> 16) as usize * 4;
                    if end < c.bytes().len() {
                        assert!(!active);
                        links.push(kind);
                    }
                }
            }
            assert_eq!(owner.session.phase(), Phase::Ready);
            let eligible = depth && !active && ordinal >= 5 && ordinal != 6 && prior < 12;
            assert_eq!(links.len() - prior, usize::from(eligible), "at {ordinal}");
            assert_eq!(
                owner.session.resident_scene_samples(),
                if active { 4 } else { 1 }
            );
        }
        assert_eq!(
            owner.session.world_stats().linked_pairs,
            u8::try_from(pairs).unwrap()
        );
        assert_eq!(
            links,
            (11..11 + 2 * pairs as u8).step_by(2).collect::<Vec<_>>()
        );
        let programs = if enter { 24 } else { 2 * pairs };
        assert_eq!(sent, (10..10 + programs as u8).collect::<Vec<_>>());
        owner.session.begin_cleanup().unwrap();
        let mut retired = 0;
        for _ in 0..CLEANUP_COMMANDS {
            if owner.session.phase() == Phase::Closed {
                break;
            }
            let c = owner.command();
            if c.phase == Phase::WorldCleanup(0) {
                retired += 1;
                if !enter {
                    assert_eq!(c.bytes().len(), 32 + programs as usize * 8);
                    for i in 0..programs {
                        assert_eq!(word(c.bytes(), 36 + i as usize * 8), 0x124 + i);
                    }
                }
            }
            if !enter {
                assert!(!matches!(
                    c.phase,
                    Phase::WorldCleanup(1..) | Phase::SceneCleanup(_)
                ));
            }
        }
        assert_eq!(retired, usize::from(programs > 0));
        assert_eq!(owner.session.phase(), Phase::Closed);
    }
}

#[test]
fn uhd_prefetch_is_bounded_and_interruptible_after_each_acknowledged_copy() {
    for (idle, enter) in [
        (1, false),
        (5, false),
        (10, false),
        (11, false),
        (12, false),
        (13, false),
        (1, true),
        (5, true),
        (10, true),
        (11, true),
        (12, true),
        (13, true),
    ] {
        let mut owner = desktop_with_config(
            true,
            Config {
                output_width: 3840,
                output_height: 2160,
                output_stride: 15360,
                backing_bytes: 15360 * 2160,
                ..config()
            },
        );
        let mut uploaded = Vec::new();
        let mut stages = Vec::new();
        // 1..3 are witnesses, 4..15 prelink, 16 accepts input, then
        // one block per quiet frame. A second 2D frame cannot replay one.
        let last_2d = 16 + idle + u32::from(idle == 13);
        for ordinal in 1..=last_2d + u32::from(enter) {
            let active = ordinal > last_2d;
            let mut layers = inputs(ordinal.into());
            let _ = owner.session.desktop_material(true).unwrap();
            if ordinal > 3 {
                owner.session.ink = true;
                for l in &mut layers {
                    l.identity.bgra_digest = None;
                }
                owner
                    .session
                    .set_grain_draw(
                        Some(GrainDraw {
                            count: 8,
                            uniforms: [0; 20],
                        }),
                        ordinal == 4,
                    )
                    .unwrap();
            }
            owner
                .session
                .set_scene(
                    active.then_some([2, 5]),
                    active.then_some(Projection {
                        area: [0, 0, 3840, 2160],
                        layer: if idle > 10 { 3 } else { 1 },
                        covers_shell: false,
                        camera: [0; 36],
                        wake: [0; 28],
                    }),
                )
                .unwrap();
            let now = u64::from(ordinal) * 1000;
            owner
                .session
                .offer_idle_work(now, if ordinal == 16 { now } else { 0 });
            let before = uploaded.len();
            owner.session.begin_frame(ordinal, layers).unwrap();
            let mut restored = false;
            for _ in 0..FLIGHT_STEPS {
                if let Some(spec) = owner.session.staging() {
                    match spec.kind {
                        StagingKind::Grains => restored = true,
                        StagingKind::World(id) => assert_eq!(id as usize, uploaded.len()),
                        _ => {}
                    }
                    owner.session.staged(spec).unwrap();
                }
                if owner.session.phase() == Phase::Pixels {
                    owner
                        .session
                        .retain_readback(
                            7,
                            ordinal,
                            PixelDigests {
                                rgb: [3; 32],
                                bgra: [4; 32],
                            },
                        )
                        .unwrap();
                }
                if owner.session.phase() == Phase::Ready {
                    break;
                }
                match owner.command().phase {
                    Phase::SceneInit(_) => assert!(active),
                    Phase::WorldInit(id) => {
                        if !active {
                            assert!((2..=5).contains(&id));
                        }
                        assert!(!stages.contains(&id));
                        stages.push(id);
                    }
                    Phase::WorldCopy(id) => {
                        assert!(!restored);
                        uploaded.push(id);
                    }
                    Phase::DesktopDraw if !active && before != uploaded.len() => assert!(restored),
                    _ => {}
                }
            }
            assert_eq!(owner.session.phase(), Phase::Ready);
            if !active {
                assert_eq!(
                    uploaded.len() - before,
                    usize::from((17..=29).contains(&ordinal))
                );
                assert!(!owner.session.has_resident_world());
                assert_eq!(owner.session.resident_scene_samples(), 1);
            } else {
                assert!(owner.session.has_resident_world());
            }
        }
        let count = if enter { 13 } else { idle as u8 };
        assert_eq!(uploaded, (0..count).collect::<Vec<_>>());
        assert_eq!(stages.len(), if enter { 15 } else { 4 });
        owner.session.begin_cleanup().unwrap();
        let mut removed = Vec::new();
        for _ in 0..CLEANUP_COMMANDS {
            if owner.session.phase() == Phase::Closed {
                break;
            }
            let c = owner.command();
            match c.phase {
                Phase::WorldCleanup(step) => {
                    if step > 0 {
                        assert_eq!(word(c.bytes(), 24), 22 + u32::from((step - 1) / 2));
                    }
                    removed.push(step);
                }
                Phase::SceneCleanup(_) => assert!(enter),
                _ => {}
            }
        }
        assert_eq!(
            removed,
            if enter {
                (0..=14).collect()
            } else {
                vec![0, 3, 4, 5, 6]
            }
        );
        assert_eq!(owner.session.phase(), Phase::Closed);
    }
}

fn exercise_layers(city: bool, depth: bool, audit: bool, cursor: bool, ground: Ground) {
    // Stress the largest steady draw with both window quads inline.
    let destination = if ground == Ground::Moved { 1 } else { 2 };
    exercise_destination(city, depth, audit, cursor, ground, destination);
}

const WORLD_VERTEX_BYTES: u32 = 19_703_760;
const WORLD_INDEX_BYTES: u32 = 8_338_344;
const DAYLIGHT_BASE: u32 = 20_735_044;
const DAYLIGHT_BYTES: u32 = 3_061_328;
const STONES: u32 = 56_183;
const FOLDS: u32 = 342;
const SPARKS: u32 = 11_050;

fn internet_counts() -> [u32; 6] {
    let data = include_bytes!("../../assets/spatial/internet.kgi");
    assert_eq!(&data[..4], b"KGI1");
    [4, 8, 12, 16, 20, 24].map(|at| word(data, at))
}

fn daylight_camera() -> [u32; 36] {
    let mut camera = [0f32; 36];
    for axis in 0..3 {
        camera[axis * 5] = 1. / 128.;
        camera[20 + axis * 5] = 1.;
    }
    camera[11] = 16.;
    camera[12..20].copy_from_slice(&[2., 3.75, -0.16, 1200., 1., -1., 0., 0.95]);
    camera[31] = 3.;
    camera[34..].fill(1.);
    camera.map(f32::to_bits)
}

fn daylight_wake() -> [u32; 28] {
    let mut wake = core::array::from_fn(|i| i as f32 * 0.001 - 0.014);
    wake[24] = 0.81;
    wake[27] = 0.347;
    wake.map(f32::to_bits)
}

fn assert_daylight_ranges(c: &Command, ops: &[(u32, usize)]) {
    let mut paper_pose = 0;
    let paper = DAYLIGHT_BASE + STONES * 48;
    let sparks = paper + FOLDS * 32;
    let expected = [
        (
            0x135,
            0x13e,
            vec![32, 0, 23, 48, DAYLIGHT_BASE, 23],
            6,
            STONES,
        ),
        (0x131, 0x121, vec![32, 0, 23], 6, 1),
        (0x139, 0x13f, vec![32, 0, 23, 32, sparks, 23], 6, SPARKS),
        (0x137, 0x121, vec![32, paper, 23], FOLDS, 1),
    ];
    let mut layout = 0;
    let mut shaders = [0; 2];
    let mut buffers = Vec::new();
    let mut drawn = 0;
    let mut unindexed = false;
    let mut sky_view = false;
    let mut lenses = Vec::new();
    for &(op, at) in ops {
        let header = word(c.bytes(), at - 4);
        let size = (header >> 16) as usize;
        let arg = |i| word(c.bytes(), at + i * 4);
        match op {
            2 if (header >> 8) & 255 == 5 => layout = arg(0),
            6 => buffers = (0..size).map(arg).collect(),
            11 => {
                assert_eq!((size, arg(0)), (1, 0));
                unindexed = true;
            }
            31 => shaders[arg(1) as usize] = arg(0),
            10 if shaders[1] == 0x131 => {
                assert_eq!([0, 1, 2].map(arg), [1, 0, 0x110]);
                sky_view = true;
            }
            12 if arg(0) == 0 => {
                paper_pose += 1;
                assert_eq!(size, 66);
                assert_eq!(arg(1), 0);
                assert_eq!(core::array::from_fn(|i| arg(2 + i)), daylight_camera());
                assert_eq!(core::array::from_fn(|i| arg(38 + i)), daylight_wake());
            }
            12 if arg(0) == 1 => {
                assert_eq!(size, 22);
                assert_eq!(arg(19), (-1f32).to_bits());
                lenses.push([14, 15, 16, 17].map(arg));
            }
            8 => {
                assert!(unindexed);
                let (shader, elements, ranges, count, instances) = &expected[drawn];
                assert_eq!(lenses.len(), [1, 2, 3, 3][drawn]);
                assert_eq!(layout, *elements);
                assert_eq!(shaders, [*shader - 1, *shader]);
                assert_eq!(&buffers, ranges);
                assert_eq!(size, 12);
                assert_eq!(
                    [0, 1, 2, 3, 4, 10].map(arg),
                    [0, *count, 4, 0, *instances, *count - 1]
                );
                if *shader == 0x131 {
                    assert!(sky_view);
                }
                drawn += 1;
            }
            _ => {}
        }
    }
    assert_eq!(paper_pose, 1);
    assert_eq!(drawn, expected.len());
    let camera = daylight_camera();
    let lens = [12, 13, 14, 15].map(|i| camera[i]);
    // This 1280 x 720 fixture has no cloud atlas. The fallback receives
    // its zero sampler constants temporarily, and the next draw its lens.
    assert_eq!(lenses, [lens, [0; 4], lens]);
}

fn object_handles(c: &Command, command: u32, kind: u32) -> Vec<u32> {
    stream_ops(c)
        .into_iter()
        .filter(|&(op, at)| op == command && word(c.bytes(), at - 4) >> 8 & 255 == kind)
        .map(|(_, at)| word(c.bytes(), at))
        .collect()
}

const WORLD_LAYOUTS: [u32; 8] = [0x11d, 0x11e, 0x11f, 0x120, 0x121, 0x122, 0x13e, 0x13f];

fn assert_scene_ranges(c: &Command, ops: &[(u32, usize)], internet: bool) {
    let mut geometry = Vec::new();
    let mut indices = Vec::new();
    let mut binding = None;
    for &(op, at) in ops {
        let size = word(c.bytes(), at - 4) >> 16;
        if op == 11 && size == 3 && word(c.bytes(), at) == 24 {
            indices.push(word(c.bytes(), at + 8));
        }
        if op == 6 && word(c.bytes(), at + 8) == 23 {
            // Ignore shared sky and paper templates. Instanced draws use slot 1.
            let slot = if size == 6 { at + 12 } else { at };
            let stride = word(c.bytes(), slot);
            if stride != 32 {
                assert_eq!(word(c.bytes(), slot + 8), 23);
                binding = Some((stride, word(c.bytes(), slot + 4)));
            }
        }
        if op == 8
            && let Some((stride, base)) = binding.take()
        {
            let count = word(c.bytes(), at + if stride == 24 { 4 } else { 16 });
            geometry.push((stride, base, count));
        }
    }
    if internet {
        let [v, i, boxes, paths, dots, routes] = internet_counts();
        let b = WORLD_VERTEX_BYTES + v * 24;
        let p = b + boxes * 40;
        let d = p + paths * 20;
        let t = d + dots * 12;
        assert_eq!(indices, [WORLD_INDEX_BYTES]);
        assert_eq!(
            geometry,
            [
                (24, WORLD_VERTEX_BYTES, i),
                (40, b, boxes),
                (20, p, paths),
                (12, d, dots),
                (64, t, routes),
            ]
        );
    } else {
        assert!(!geometry.is_empty() && !indices.is_empty());
        assert!(indices.iter().all(|&base| base < WORLD_INDEX_BYTES));
        assert!(
            geometry
                .iter()
                .all(|&(_, base, _)| base < WORLD_VERTEX_BYTES)
        );
    }
}

fn exercise_destination(
    city: bool,
    depth: bool,
    audit: bool,
    cursor: bool,
    ground: Ground,
    destination: u8,
) {
    let [v, i, boxes, paths, dots, routes] = internet_counts();
    let added_vertices = v * 24 + boxes * 40 + paths * 20 + dots * 12 + routes * 64;
    let added_indices = i * 4;
    assert_eq!(WORLD_VERTEX_BYTES + added_vertices, DAYLIGHT_BASE);
    assert_eq!(STONES * 48 + (FOLDS + SPARKS) * 32, DAYLIGHT_BYTES);
    let samples = if city { 4 } else { 1 };
    let mut owner = desktop_with_brushes(depth);
    let mut created = Vec::new();
    let mut world_init = Vec::new();
    let mut world_chunks = Vec::new();
    let mut world_draws = Vec::new();
    let mut world_retired = Vec::new();
    // A transition can sample the desktop between two regular Ink frames.
    // Keep the 50,000 instances and two real window draws in all three.
    for ordinal in 1..=9 {
        owner.session.passage = ordinal == 7;
        let in_city = city && (6..=8).contains(&ordinal);
        let antialias = in_city && samples > 1;
        let toast = ground == Ground::Toast && ordinal == 7;
        if ordinal == 6 {
            owner.session.set_boot(None, None).unwrap();
            owner.session.ink = true;
        }
        let mut normal = inputs(ordinal as u64);
        let mut uniforms = [0; 20];
        uniforms[0] = (ordinal as f32 / 10.).to_bits();
        if ground != Ground::Unproven {
            uniforms[6] = 1280f32.to_bits();
            uniforms[7] = 720f32.to_bits();
            if matches!(ground, Ground::Moved | Ground::Toast) {
                uniforms[4] = 1f32.to_bits();
            }
            if ground == Ground::Terminal {
                uniforms[8..12].copy_from_slice(&[3f32, 5., 31., 66.].map(f32::to_bits));
            }
        }
        let draw = (ordinal > 3).then_some(GrainDraw {
            count: 50000,
            uniforms,
        });
        owner.session.set_grain_draw(draw, ordinal == 4).unwrap();
        if in_city {
            for range in [[0, 1], [10, 10], [1, 50001], [4, 2]] {
                assert_eq!(
                    owner.session.set_scene(Some(range), None),
                    Err(Error::Geometry)
                );
            }
            if ordinal == 7 {
                assert_eq!(
                    owner.session.set_scene(Some([1, 50000]), None),
                    Err(Error::Geometry)
                );
            }
        }
        owner
            .session
            .set_scene(in_city.then_some([16, 49967]), None)
            .unwrap();
        let detailed = depth && in_city;
        let daylight = in_city && ordinal == 8 && destination == 4;
        // The Nexus and the corridor stand in one city. The others do not.
        let outside = detailed && (ordinal < 8 || destination == 1);
        let compact = detailed && ordinal > 6;
        if in_city {
            let projection = Projection {
                layer: if ordinal == 8 {
                    destination
                } else {
                    (ordinal - 6) as u8
                },
                covers_shell: ground != Ground::Unproven,
                area: [10, 20, 1200, 640],
                camera: if daylight { daylight_camera() } else { [0; 36] },
                wake: if daylight { daylight_wake() } else { [0; 28] },
            };
            if daylight {
                for (slot, value) in [
                    (0, f32::INFINITY),
                    (23, -4097.),
                    (24, -0.01),
                    (24, 1.),
                    (25, f32::NAN),
                    (26, 0.5),
                    (27, 0.),
                    (27, 0.86),
                ] {
                    let mut invalid = projection;
                    invalid.wake[slot] = value.to_bits();
                    assert_eq!(
                        owner.session.set_scene(Some([16, 49967]), Some(invalid)),
                        Err(Error::Geometry)
                    );
                }
            }
            for invalid in [
                Projection {
                    layer: 0,
                    camera: [0; 36],
                    wake: daylight_wake(),
                    ..projection
                },
                Projection {
                    layer: 4,
                    camera: [0; 36],
                    ..projection
                },
                Projection {
                    layer: 5,
                    ..projection
                },
                Projection {
                    area: [0, 0, 0, 720],
                    ..projection
                },
                Projection {
                    area: [0, 0, u32::MAX, 2],
                    ..projection
                },
                Projection {
                    camera: [f32::NAN.to_bits(); 36],
                    ..projection
                },
            ] {
                assert_eq!(
                    owner.session.set_scene(Some([16, 49967]), Some(invalid)),
                    Err(Error::Geometry)
                );
            }
            // The original non-depth fixture receives exactly the same view.
            assert_eq!(owner.session.has_resident_world(), compact);
            if !compact {
                assert_eq!(
                    owner.session.set_scene(Some([16, 16]), Some(projection)),
                    Err(Error::Geometry)
                );
            }
            owner
                .session
                .set_scene(
                    Some([16, if compact { 16 } else { 49967 }]),
                    Some(projection),
                )
                .unwrap();
        }
        if draw.is_some() {
            for layer in &mut normal {
                layer.identity.bgra_digest = None;
            }
        }
        if ordinal == 5 {
            owner
                .session
                .set_boot(
                    Some(BootDraw {
                        shell: [0, 0, 1280, 720],
                        uniforms: [0.; 48],
                    }),
                    Some(TextureRegion {
                        x: 0,
                        y: 0,
                        width: 1280,
                        height: 100,
                    }),
                )
                .unwrap();
        }
        if ordinal > 3 {
            // The second shows its tile as a nine-slice.
            let quads = [
                window(if toast { CARRY_QUAD_IDS[0] } else { 42 }, 3, 0),
                WindowQuad {
                    slice: [4, 9, 9],
                    ..window(
                        if cursor && ordinal == 7 {
                            SOFT_CURSOR_ID
                        } else {
                            13
                        },
                        9,
                        32,
                    )
                },
            ];
            let change = (ordinal == 4).then_some(TextureRegion {
                x: 0,
                y: 0,
                width: 64,
                height: 16,
            });
            owner.session.set_windows(&quads, change).unwrap();
        }
        let audit_now = audit && ordinal == 8;
        let hidden = compact && ground == Ground::Full && !audit_now;
        owner.session.audit_windows = audit_now;
        let mut submitted = Vec::new();
        owner.session.begin_frame(ordinal, normal).unwrap();
        let mut window_draws = 0;
        let mut ink_target = 0;
        let mut viewport = (640., 360.);
        let mut ink_batches = Vec::new();
        let mut offset = 0;
        let mut ink_drawn = false;
        let group = if ordinal == 7 && antialias && !toast {
            if cursor { 1 } else { 2 }
        } else {
            0
        };
        let mut desktop_draws = 0;
        let mut optical_draws = 0;
        let (mut outer_draws, mut world_before) = (0u32, 0u32);
        let mut copies = 0;
        let mut group_base_draws = 0;
        let mut overlay_draws = 0;
        let mut texture_uploads = 0;
        let mut boot_ops = Vec::new();
        let (mut uploaded, mut instanced) = (0, 0);
        for _ in 0..if detailed { FLIGHT_STEPS } else { 32 } {
            if let Some(stage) = owner.session.staging() {
                if let StagingKind::World(id) = stage.kind {
                    assert!(detailed);
                    assert_eq!(ordinal, 6);
                    assert!(stage.bytes as usize <= GRAIN_BUFFER_BYTES);
                    assert_eq!(id as usize, world_chunks.len());
                    let mut raw = vec![0; stage.bytes as usize];
                    assert_eq!(
                        owner.session.decode_world(id + 1, &mut raw),
                        Err(Error::Order)
                    );
                    owner.session.decode_world(id, &mut raw).unwrap();
                    world_chunks.push((stage.bytes, stage.iova));
                }
                owner.session.staged(stage).unwrap();
            }
            if owner.session.phase() == Phase::Pixels {
                owner
                    .session
                    .retain_readback(
                        7,
                        ordinal,
                        PixelDigests {
                            rgb: [1; 32],
                            bgra: [2; 32],
                        },
                    )
                    .unwrap();
            }
            if let Phase::WindowPixels(after) = owner.session.phase() {
                assert!(audit_now);
                assert_eq!(after, window_draws == 2);
                owner.session.compared_windows(after).unwrap();
                continue;
            }
            let c = owner.command();
            owner.session.note_world_start(c.phase, || {
                assert!(
                    depth && ordinal == 6,
                    "only the first resident draw reads the clock"
                );
                match c.phase {
                    Phase::Shader { .. } => 50,
                    Phase::WorldCopy(_) => 150,
                    Phase::DesktopDraw => 580,
                    _ => 190,
                }
            });
            if audit_now
                && matches!(
                    c.phase,
                    Phase::DesktopDraw
                        | Phase::WindowRead(_)
                        | Phase::WindowDraw(_)
                        | Phase::Frame(12)
                )
            {
                submitted.push(c.phase);
                if matches!(c.phase, Phase::DesktopDraw | Phase::WindowDraw(_)) {
                    let ops = stream_ops(&c);
                    // Only the last window ends the frame, with its one copy.
                    assert_eq!(
                        ops.iter().filter(|op| op.0 == 17).count(),
                        usize::from(c.phase == Phase::WindowDraw(0))
                    );
                    if let Phase::WindowDraw(index) = c.phase {
                        assert_eq!(index as usize, window_draws);
                        let quads = ops.iter().filter(|op| op.0 == 8).count();
                        assert_eq!(quads, 2);
                        window_draws += quads;
                    }
                }
            }
            match c.phase {
                Phase::WorldInit(n) => {
                    assert_eq!(ordinal, 6);
                    world_init.push(n);
                    if n == 14 {
                        assert_eq!(object_handles(&c, 1, 5), WORLD_LAYOUTS);
                    }
                    if (6..14).contains(&n) {
                        let index = (n - 6) / 2;
                        assert_eq!(word(c.bytes(), 24), 25 + u32::from(index));
                        assert_eq!(word(c.bytes(), 0), if n % 2 == 0 { 0x204 } else { 0x202 });
                        if n % 2 == 0 {
                            assert_eq!(
                                [32, 36, 40, 44].map(|p| word(c.bytes(), p)),
                                match index {
                                    0 | 1 => [1, 10, 320, 180],
                                    2 => [1, 10, 160, 90],
                                    3 => [1, 10, 80, 45],
                                    _ => unreachable!(),
                                }
                            );
                        }
                    }
                    if n == 0 {
                        assert_eq!(
                            [24, 32, 36, 40, 44].map(|p| word(c.bytes(), p)),
                            [22, 18, 1, 2560, 1440]
                        );
                    }
                    if n == 2 || n == 4 {
                        let expected = if n == 2 {
                            [23, 16, DAYLIGHT_BASE + DAYLIGHT_BYTES]
                        } else {
                            [24, 32, WORLD_INDEX_BYTES + added_indices]
                        };
                        assert_eq!([24, 36, 40].map(|at| word(c.bytes(), at)), expected);
                    }
                }
                Phase::WorldTransfer(n) => {
                    assert_eq!(ordinal, 6);
                    assert_eq!(word(c.bytes(), 0), 0x205);
                    assert_eq!(word(c.bytes(), 36), world_chunks[n as usize].0);
                }
                Phase::WorldCopy(n) => {
                    assert_eq!(ordinal, 6);
                    assert_eq!(word(c.bytes(), 32) & 255, 17);
                    assert_eq!(
                        word(c.bytes(), 36),
                        if matches!(n, 0..=6 | 10 | 12) { 23 } else { 24 }
                    );
                    let offset = match n {
                        0..=6 => world_chunks[..n as usize].iter().map(|c| c.0).sum(),
                        7..=9 => world_chunks[7..n as usize].iter().map(|c| c.0).sum(),
                        10 => WORLD_VERTEX_BYTES,
                        11 => WORLD_INDEX_BYTES,
                        12 => DAYLIGHT_BASE,
                        _ => unreachable!(),
                    };
                    assert_eq!(word(c.bytes(), 44), offset);
                    assert_eq!(word(c.bytes(), 76), world_chunks[n as usize].0);
                }
                Phase::DesktopDraw if detailed => {
                    world_draws.push(ordinal);
                    let ops = stream_ops(&c);
                    // A single fenced submission must contain the entire
                    // world, restore the viewport, then draw the UI.
                    let end = ops
                        .iter()
                        .enumerate()
                        .filter(|(_, op)| op.0 == 4)
                        .nth(2)
                        .unwrap()
                        .0;
                    assert!(ops[end + 1..].iter().any(|op| op.0 == 8));
                    if daylight {
                        assert_daylight_ranges(&c, &ops[..end]);
                    } else {
                        assert_scene_ranges(&c, &ops[..end], ordinal == 8 && destination == 3);
                    }
                    let mut draws = Vec::new();
                    let mut depth_state = 0;
                    for &(op, at) in &ops[..end] {
                        if op == 2 && word(c.bytes(), at - 4) >> 8 & 255 == 3 {
                            depth_state = word(c.bytes(), at);
                        }
                        if op == 7 {
                            assert_eq!(word(c.bytes(), at), 5);
                        }
                        if op == 8 {
                            draws.push((depth_state, word(c.bytes(), at + 12)));
                        }
                    }
                    assert_eq!(depth_state, 0x103);
                    assert_eq!(
                        draws.len(),
                        match ordinal {
                            6 => 9,
                            7 => 14,
                            8 if destination == 1 => 14,
                            8 if destination == 3 => 7,
                            8 if destination == 4 => 4,
                            8 => 6,
                            _ => unreachable!(),
                        }
                    );
                    if daylight {
                        assert_eq!(draws, [(0x11b, 0), (0x11c, 0), (0x11c, 0), (0x11b, 0)]);
                    } else {
                        assert_eq!(draws[0], (0x11b, 1));
                    }
                    assert_eq!(draws[draws.len() - 2], (0x11c, 0));
                    assert_eq!(draws.last(), Some(&(0x11b, 0)));
                    assert!(c.bytes().len() <= DESKTOP_COMMAND_BYTES);
                    let viewports: Vec<_> = stream_ops(&c)
                        .into_iter()
                        .filter(|(op, _)| *op == 4)
                        .map(|(_, at)| {
                            [12, 24].map(|off| f32::from_bits(word(c.bytes(), at + off)))
                        })
                        .collect();
                    assert_eq!(viewports[..2], [[0.4375, 0.5625], [0.0625, 0.0625]]);
                    assert_eq!(viewports[2..], [[0.5, 0.5]; 4]);
                }
                _ => {}
            }
            if let Phase::SceneInit(n) = c.phase {
                assert!(antialias);
                assert_eq!(ordinal, 6);
                created.push(n);
                if n == 0 {
                    for (at, value) in [
                        (0, 0x204),
                        (24, 21),
                        (36, 10),
                        (40, 2560),
                        (44, 1440),
                        (60, 0),
                        (64, 1),
                    ] {
                        assert_eq!(word(c.bytes(), at), value);
                    }
                } else if n == 1 {
                    assert_eq!((word(c.bytes(), 0), word(c.bytes(), 24)), (0x202, 21));
                } else {
                    assert_eq!(word(c.bytes(), 36), 0x118);
                }
            }
            if c.phase == Phase::WindowTransfer {
                texture_uploads += 1;
                assert_eq!(word(c.bytes(), 36), 64);
                assert_eq!(word(c.bytes(), 40), 16);
            }
            if c.phase == Phase::GrainTransfer {
                uploaded += 1;
                assert_eq!(word(c.bytes(), 36), GRAIN_BUFFER_BYTES as u32);
            }
            if c.phase == Phase::BootTransfer {
                boot_ops.push("transfer");
            }
            let group_pass = group > 0 && matches!(c.phase, Phase::WindowDraw(_));
            let foreground = toast && matches!(c.phase, Phase::WindowDraw(_));
            if c.phase == Phase::DesktopDraw || group_pass || foreground {
                let mut at = 32;
                let mut fragment = 0;
                let mut blend = 0x101;
                let mut ink_samplers = (0, 0);
                let mut optical_input = 0;
                let mut optical_views = (0, 0);
                while at < c.bytes().len() {
                    let header = word(c.bytes(), at);
                    let size = header >> 16;
                    if header & 255 == 17 {
                        if group > 0 || toast {
                            assert_eq!(c.phase, Phase::WindowDraw(1));
                            assert_eq!(overlay_draws, 1);
                            assert_eq!(window_draws, 2);
                        }
                        copies += 1;
                    }
                    if header as u16 == (2 | 1 << 8) {
                        blend = word(c.bytes(), at + 4);
                    }
                    if header & 255 == 31 && word(c.bytes(), at + 8) == 1 {
                        fragment = word(c.bytes(), at + 4);
                    }
                    if header & 255 == 10 && size == 3 && word(c.bytes(), at + 8) == 0 {
                        optical_input = word(c.bytes(), at + 12);
                    }
                    if header & 255 == 10 && size == 6 {
                        assert!(detailed);
                        assert_eq!(word(c.bytes(), at + 8), 0);
                        optical_views = (word(c.bytes(), at + 20), word(c.bytes(), at + 24));
                    }
                    if header & 255 == 10 && matches!(size, 4 | 6) && word(c.bytes(), at + 8) == 0 {
                        ink_samplers = (word(c.bytes(), at + 12), word(c.bytes(), at + 16));
                    }
                    if header & 255 == 12 && (size == 22 || size == 18 && fragment == 0x113) {
                        let expected = if detailed && daylight && matches!(fragment, 0 | 0x131) {
                            daylight_camera()[0]
                        } else if detailed && fragment == 0 {
                            // World fragment constants precede material binding.
                            0
                        } else {
                            uniforms[0]
                        };
                        assert_eq!(word(c.bytes(), at + 12), expected);
                    }
                    if header & 255 == 12 && fragment == 0x10f && word(c.bytes(), at + 4) == 1 {
                        assert_eq!(
                            word(c.bytes(), at + 12),
                            (if window_draws == 0 { 3f32 } else { 9f32 }).to_bits()
                        );
                        // CONST[5].yzw: the nine-slice's border and the size
                        // of the image its tile holds; zero for a whole tile.
                        let slice = [96, 100, 104].map(|o| f32::from_bits(word(c.bytes(), at + o)));
                        assert_eq!(
                            slice,
                            if window_draws == 0 {
                                [0.; 3]
                            } else {
                                [4., 9., 9.]
                            }
                        );
                    }
                    if header & 255 == 5 {
                        ink_target = word(c.bytes(), at + 12);
                    }
                    if header & 255 == 4 {
                        viewport = (
                            f32::from_bits(word(c.bytes(), at + 8)),
                            f32::from_bits(word(c.bytes(), at + 12)),
                        );
                    }
                    if header & 255 == 6 && size == 6 {
                        offset = word(c.bytes(), at + 20);
                    }
                    assert_ne!(
                        header & 255,
                        16,
                        "the 2D background must not go through a scene blit"
                    );
                    if header & 255 == 8 {
                        assert_eq!(blend, if fragment == 0x10c { 0x115 } else { 0x101 });
                        if group_pass && fragment == 0x113 {
                            assert_eq!(group_base_draws, 2);
                            assert_eq!(window_draws, group);
                            assert_eq!(ink_samplers, (0x110, 0x119));
                            assert_eq!(ink_target, 0x117);
                            assert_eq!(
                                offset,
                                GRAIN_QUAD_BYTES as u32 + 49_999 * GRAIN_BYTES as u32
                            );
                            assert_eq!(word(c.bytes(), at + 20), 1);
                            assert_eq!(word(c.bytes(), at + 8), 6);
                            assert_eq!(viewport, (640., 360.));
                            // Counted with the other 0x113 draws below.
                            overlay_draws += 1;
                        } else if fragment == 0x109 && word(c.bytes(), at + 8) == 6 {
                            assert_eq!(ordinal, 7);
                            assert!(ink_drawn);
                            assert_eq!(desktop_draws, 2);
                            assert_eq!(window_draws, 0);
                            assert_eq!(ink_samplers, (0x106, 0x107));
                            assert_eq!(ink_target, 0x117);
                            assert_eq!(
                                offset,
                                GRAIN_QUAD_BYTES as u32 + 49_999 * GRAIN_BYTES as u32
                            );
                            assert_eq!(word(c.bytes(), at + 20), 1);
                            assert_eq!(viewport, (640., 360.));
                            overlay_draws += 1;
                            instanced += 1;
                        } else if fragment == 0x113 {
                            if detailed || ordinal == 7 {
                                assert_eq!(
                                    desktop_draws,
                                    if hidden { 0 } else { 2 },
                                    "light and desktop must precede the city unless fully hidden"
                                );
                            }
                            assert_eq!(ink_samplers.0, 0x110);
                            assert_eq!(
                                optical_views,
                                if detailed && ink_samplers.1 == 0x119 {
                                    (0x143, 0x147)
                                } else {
                                    (0, 0)
                                }
                            );
                            let origin = offset - GRAIN_QUAD_BYTES as u32;
                            assert_eq!(origin % GRAIN_BYTES as u32, 0);
                            ink_batches.push((
                                origin / GRAIN_BYTES as u32,
                                word(c.bytes(), at + 20),
                                ink_target,
                                ink_samplers.1,
                                viewport,
                            ));
                            assert_eq!(word(c.bytes(), at + 8), 6);
                            ink_drawn = true;
                        } else if detailed && fragment == 0x133 {
                            assert!(!ink_drawn);
                            assert_eq!(word(c.bytes(), at + 8), 6);
                            assert_eq!(word(c.bytes(), at + 20), 1);
                            assert_eq!(ink_target, 0x140 + 2 * optical_draws);
                            assert_eq!(
                                optical_input,
                                [0x119, 0x141, 0x143, 0x145][optical_draws as usize]
                            );
                            assert_eq!(
                                viewport,
                                match optical_draws {
                                    0 | 1 => (160., 90.),
                                    2 => (80., 45.),
                                    3 => (40., 22.5),
                                    _ => unreachable!(),
                                }
                            );
                            optical_draws += 1;
                        } else if detailed && fragment == 0x13b {
                            // The outer city is grown from the instance
                            // number alone: the cube template, no record.
                            // It hides the sky, so it must come before it.
                            assert!(outside);
                            assert_eq!(world_before, 0x127);
                            assert_eq!(ink_target, 0x118);
                            assert_eq!(viewport, (1200., 640.));
                            assert_eq!(
                                [4, 8, 12, 16, 20, 44].map(|o| word(c.bytes(), at + o)),
                                [6, 18, 4, 0, 65_364, 23]
                            );
                            outer_draws += 1;
                        } else if detailed
                            && (matches!(
                                fragment,
                                0x125 | 0x127 | 0x129 | 0x12b | 0x12d | 0x12f | 0x131
                            ) || daylight && matches!(fragment, 0x135 | 0x137 | 0x139))
                        {
                            assert!(!ink_drawn, "world must precede the UI resolve");
                            world_before = fragment;
                            assert_eq!(ink_target, 0x118);
                            assert_eq!(viewport, (1200., 640.));
                        } else {
                            if word(c.bytes(), at + 8) == 4 && matches!(fragment, 0 | 0x109) {
                                if group_pass {
                                    assert_eq!(c.phase, Phase::WindowDraw(0));
                                    assert_eq!(window_draws, 0);
                                    group_base_draws += 1;
                                } else {
                                    desktop_draws += 1;
                                }
                            }
                            if group_pass {
                                assert_eq!(
                                    ink_target,
                                    if window_draws < group { 0x118 } else { 0x117 }
                                );
                                assert_eq!(overlay_draws, usize::from(window_draws >= group));
                            } else {
                                assert!(!matches!(ink_target, 0x114 | 0x118));
                            }
                            assert_eq!(viewport, (640., 360.));
                        }

                        let count = word(c.bytes(), at + 20);
                        if matches!(fragment, 0x113 | 0x10c) {
                            instanced += count;
                            if ordinal == 5 {
                                boot_ops.push("grains");
                            }
                        }
                        if fragment == 0x111 {
                            boot_ops.push("ground");
                        }
                        if fragment == 0x10f {
                            window_draws += 1;
                        }
                    }
                    at += (size as usize + 1) * 4;
                }
            }
            if owner.session.phase() == Phase::Ready {
                break;
            }
        }
        if audit_now {
            assert_eq!(
                submitted,
                [
                    Phase::DesktopDraw,
                    Phase::WindowRead(false),
                    Phase::WindowDraw(0),
                    Phase::WindowRead(true),
                    Phase::Frame(12)
                ]
            );
        }
        // Decode the submitted 720p command stream. These are measured
        // packet fields including the unsplit shader flag, never UHD defaults.
        if city && depth && destination == 4 {
            let flush = owner.session.frame_facts().unwrap().flush.unwrap().fence_id;
            let received = owner
                .session
                .completed_projection(u64::from(ordinal), flush);
            if ordinal == 8 {
                assert_eq!(
                    received,
                    Some((
                        [2560, 1440],
                        [1200f32, 640., 1220., 760., 0.].map(f32::to_bits)
                    ))
                );
                assert!(owner.session.completed_projection(7, flush).is_none());
                assert!(owner.session.completed_projection(8, flush + 1).is_none());
            } else if ordinal == 7 || ordinal == 9 {
                assert!(received.is_none());
            }
        }
        assert_eq!(ink_drawn, ordinal >= 6);
        assert_eq!(optical_draws, if detailed { 4 } else { 0 });
        assert_eq!(outer_draws, u32::from(outside));
        if hidden {
            assert_eq!(desktop_draws, 0);
        }
        owner.session.record_world_flush(
            100 * ordinal as u64,
            (10 - ordinal) as u64,
            ordinal as u64,
        );
        let stats: WorldStats = owner.session.world_stats();
        if depth && ordinal >= 6 {
            assert_eq!(stats.frames, ordinal.min(8) - 5);
            assert_eq!(stats.compact, ordinal.min(8) - 6);
            assert_eq!(
                stats.occluded,
                if ground == Ground::Full {
                    ordinal.min(if audit { 7 } else { 8 }) - 6
                } else {
                    0
                }
            );
            assert_eq!((stats.first_us, stats.bytes), (600, 4));
            assert_eq!(
                (
                    stats.first_setup_us,
                    stats.first_upload_us,
                    stats.first_ready_us,
                    stats.first_draw_us
                ),
                (50, 150, 190, 580)
            );
            assert_eq!(
                (stats.steady_us, stats.steady_scene_us),
                match ordinal {
                    6 => (0, 0),
                    7 => (700, 7),
                    _ => (1500, 15),
                }
            );
            assert_eq!(
                stats.steady_bytes,
                match ordinal {
                    6 => 0,
                    7 => 3,
                    _ => 5,
                }
            );
        } else {
            assert_eq!(stats.frames, 0);
        }
        if toast {
            assert_eq!(copies, 1);
            assert_eq!(group_base_draws, 0);
        }
        if group > 0 {
            assert_eq!(copies, 1);
            assert_eq!(group_base_draws, 2);
        }
        assert_eq!(overlay_draws, usize::from(ordinal == 7));
        let visible = 50_000 - u32::from(ordinal == 7);
        // A witnessed frame is drawn where every other one is.
        let target = if detailed || ordinal == 7 {
            0x117
        } else {
            0x114
        };
        let desktop = 0;
        let usual = (640., 360.);
        if detailed {
            let end = if compact { 16 } else { 49967 };
            assert_eq!(
                ink_batches,
                [
                    (0, 16, target, 0x119, usual),
                    (end, visible - end, target, desktop, usual)
                ]
            );
        } else if antialias {
            assert_eq!(
                ink_batches,
                [
                    (16, 49951, 0x118, desktop, (1280., 720.)),
                    (0, 16, target, 0x119, usual),
                    (49967, visible - 49967, target, desktop, usual)
                ]
            );
        } else if ordinal >= 6 {
            assert_eq!(ink_batches, [(0, visible, target, desktop, usual)]);
        } else {
            assert!(ink_batches.is_empty())
        }
        assert_eq!(
            owner.session.resident_scene_samples(),
            if ordinal < 6 { 1 } else { samples }
        );
        assert_eq!(window_draws, if ordinal > 3 { 2 } else { 0 });
        if ordinal == 5 {
            assert_eq!(boot_ops, ["transfer", "ground", "grains"]);
        } else {
            assert!(boot_ops.is_empty());
        }
        assert_eq!(texture_uploads, usize::from(ordinal == 4));
        assert_eq!(
            uploaded,
            usize::from(ordinal == 4 || (depth && ordinal == 6))
        );
        assert_eq!(
            instanced,
            if detailed && !compact {
                49
            } else if ordinal > 3 {
                50_000
            } else {
                0
            }
        );
    }
    let mut retired = Vec::new();
    owner.session.begin_cleanup().unwrap();
    for _ in 0..CLEANUP_COMMANDS {
        if owner.session.phase() == Phase::Closed {
            break;
        }
        let command = owner.command();
        if let Phase::WorldCleanup(n) = command.phase {
            world_retired.push(n);
            if n == 0 {
                assert_eq!(object_handles(&command, 3, 5), WORLD_LAYOUTS);
                assert_eq!(
                    object_handles(&command, 3, 4),
                    (0x124..=0x13b).collect::<Vec<_>>()
                );
            }
            if n > 0 {
                assert_eq!(
                    word(command.bytes(), 0),
                    if n % 2 == 1 { 0x203 } else { 0x102 }
                );
                assert_eq!(word(command.bytes(), 24), 22 + u32::from((n - 1) / 2));
            }
        }
        if let Phase::SceneCleanup(n) = command.phase {
            retired.push(n);
            if n != 0 {
                assert_eq!(word(command.bytes(), 0), if n == 1 { 0x203 } else { 0x102 });
                assert_eq!(word(command.bytes(), 24), 21);
            }
        }
    }
    assert_eq!(owner.session.phase(), Phase::Closed);
    assert_eq!(created, if samples > 1 { vec![0, 1, 2] } else { vec![] });
    assert_eq!(retired, created);
    assert_eq!(
        world_init,
        if depth {
            (0..=14).collect::<Vec<_>>()
        } else {
            vec![]
        }
    );
    assert_eq!(world_retired, world_init);
    assert_eq!(world_chunks.len(), if depth { 13 } else { 0 });
    if depth {
        assert_eq!(
            world_chunks[..7].iter().map(|c| c.0).sum::<u32>(),
            WORLD_VERTEX_BYTES
        );
        assert_eq!(
            world_chunks[7..10].iter().map(|c| c.0).sum::<u32>(),
            WORLD_INDEX_BYTES
        );
        assert_eq!(world_chunks[10].0, added_vertices);
        assert_eq!(world_chunks[11].0, added_indices);
        assert_eq!(world_chunks[12].0, DAYLIGHT_BYTES);
    }
    assert!(world_chunks.iter().all(|c| c.1 == world_chunks[0].1));
    assert_eq!(world_draws, if depth { vec![6, 7, 8] } else { vec![] });
}

#[test]
fn an_ink_readback_keeps_the_scanout_target_and_draws_all_windows_exactly_once() {
    let cfg = config();
    let capacity = 2 * cfg.backing_bytes as usize
        + 4 * 4096
        + GRAIN_BUFFER_BYTES
        + boot_texture_bytes(cfg.output_width, cfg.output_height).unwrap();
    let mut caps = caps();
    put(&mut caps, 260, 1 << 8);
    let mut owner = Owner {
        session: Composition::dawn_desktop(cfg, 1, &caps, capacity).unwrap(),
        ..Owner::new()
    };
    for _ in 0..256 {
        if owner.session.phase() == Phase::Ready {
            break;
        }
        owner.command();
    }
    let windows = [window(7, 3, 0), window(42, 40, 32), window(13, 80, 64)];
    for ordinal in 1..=9 {
        let ink = ordinal > 3;
        let audit = ordinal == 6 || ordinal == 8;
        let count = match ordinal {
            4 | 6 | 9 => 1,
            5 | 8 => 3,
            _ => 0,
        };
        owner.session.ink = ink;
        owner.session.audit_ink = ink && ordinal != 9;
        owner.session.audit_windows = audit;
        owner
            .session
            .set_grain_draw(
                ink.then_some(GrainDraw {
                    count: 1,
                    uniforms: [0; 20],
                }),
                ordinal == 4,
            )
            .unwrap();
        if ink {
            let change = (ordinal == 4).then_some(TextureRegion {
                x: 0,
                y: 0,
                width: 128,
                height: 16,
            });
            owner
                .session
                .set_windows(&windows[..count], change)
                .unwrap();
        }
        let mut layers = inputs(ordinal as u64);
        if ink {
            for input in &mut layers {
                input.identity.bgra_digest = None;
            }
        }
        owner.session.begin_frame(ordinal, layers).unwrap();
        let mut drawn = Vec::new();
        let (mut sampled, mut compared, mut copies) = (0, Vec::new(), 0);
        for _ in 0..32 {
            match owner.session.phase() {
                Phase::Ready => break,
                Phase::Staging(_) => {
                    owner
                        .session
                        .staged(owner.session.staging().unwrap())
                        .unwrap();
                    continue;
                }
                Phase::Pixels => {
                    owner
                        .session
                        .retain_readback(
                            7,
                            ordinal,
                            PixelDigests {
                                rgb: [1; 32],
                                bgra: [2; 32],
                            },
                        )
                        .unwrap();
                    continue;
                }
                Phase::InkPixels => {
                    sampled += 1;
                    owner.session.compared_ink().unwrap();
                    continue;
                }
                Phase::WindowPixels(after) => {
                    compared.push(after);
                    owner.session.compared_windows(after).unwrap();
                    continue;
                }
                _ => {}
            }
            let c = owner.command();
            if let Phase::WindowDraw(i) = c.phase {
                assert_eq!(sampled, 1);
                drawn.push(i);
            }
            if matches!(c.phase, Phase::DesktopDraw | Phase::WindowDraw(_)) {
                copies += stream_ops(&c)
                    .into_iter()
                    .filter(|&(op, _)| op == 17)
                    .count();
            }
        }
        assert_eq!(owner.session.phase(), Phase::Ready);
        if ordinal <= 3 {
            continue;
        }
        if ordinal == 9 {
            assert_eq!((sampled, copies), (0, 1));
            assert!(drawn.is_empty());
        } else {
            assert_eq!((sampled, copies), (1, 0));
            assert_eq!(
                drawn,
                (0..count as u8).collect::<Vec<_>>(),
                "ordinal {ordinal}"
            );
        }
        assert_eq!(compared, if audit { vec![false, true] } else { vec![] });
    }
}

/// Every (opcode, payload offset) of one SUBMIT_3D stream.
fn stream_ops(c: &Command) -> Vec<(u32, usize)> {
    let mut ops = Vec::new();
    let mut at = 32;
    while at < c.bytes().len() {
        let header = word(c.bytes(), at);
        ops.push((header & 255, at + 4));
        at += ((header >> 16) as usize + 1) * 4;
    }
    ops
}

#[test]
fn a_frame_reaches_the_scanout_in_one_copy_however_many_commands_draw_it() {
    let cfg = config();
    let capacity = 2 * cfg.backing_bytes as usize
        + 4 * 4096
        + GRAIN_BUFFER_BYTES
        + boot_texture_bytes(cfg.output_width, cfg.output_height).unwrap();
    let mut caps = caps();
    put(&mut caps, 260, 1 << 8);
    let mut owner = Owner {
        session: Composition::dawn_desktop(cfg, 1, &caps, capacity).unwrap(),
        ..Owner::new()
    };
    let mut created_target = None;
    for _ in 0..256 {
        if owner.session.phase() == Phase::Ready {
            break;
        }
        let c = owner.command();
        // The offscreen target is a surface object over a resource of its own.
        if c.phase == Phase::WindowInit(7) {
            assert_eq!(word(c.bytes(), 32) & 0xffff, 1 | 8 << 8);
            assert_eq!(word(c.bytes(), 36), 0x117);
            created_target = Some(word(c.bytes(), 40));
        }
    }
    let target = created_target.expect("the frame target is created with the window atlas");
    assert_ne!(target, cfg.output_resource);
    let quads = [
        window(7, 3, 0),
        window(42, 40, 32),
        window(13, 80, 64),
        window(99, 120, 96),
    ];
    // Even four windows on Ink now fit beside the desktop in a single command.
    for (ordinal, count, ink) in [
        (1, 0, false),
        (2, 0, false),
        (3, 0, false),
        (4, 0, false),
        (5, 2, false),
        (6, 4, true),
        (7, 4, false),
        (8, 0, true),
    ] {
        owner.session.ink = ink;
        owner.session.set_grain_draw(None, false).unwrap();
        if ordinal > 3 {
            let change = (ordinal == 5 || ordinal == 6).then_some(TextureRegion {
                x: 0,
                y: 0,
                width: 128,
                height: 16,
            });
            owner.session.set_windows(&quads[..count], change).unwrap();
        }
        owner
            .session
            .begin_frame(ordinal, inputs(ordinal as u64))
            .unwrap();
        let mut draws = Vec::new();
        for _ in 0..32 {
            if let Some(stage) = owner.session.staging() {
                owner.session.staged(stage).unwrap();
            }
            if owner.session.phase() == Phase::Pixels {
                owner
                    .session
                    .retain_readback(
                        7,
                        ordinal,
                        PixelDigests {
                            rgb: [1; 32],
                            bgra: [2; 32],
                        },
                    )
                    .unwrap();
            }
            let c = owner.command();
            if matches!(c.phase, Phase::DesktopDraw | Phase::WindowDraw(_)) {
                draws.push(c);
            }
            if owner.session.phase() == Phase::Ready {
                break;
            }
        }
        if ordinal <= 3 {
            // The sampled first frames are read from the scanout and stay on it.
            assert!(
                draws
                    .iter()
                    .all(|c| stream_ops(c).iter().all(|(op, _)| *op != 17))
            );
            continue;
        }
        assert_eq!(draws.len(), 1, "ordinal {ordinal}");
        assert_eq!(
            stream_ops(&draws[0])
                .iter()
                .filter(|(op, _)| *op == 8)
                .count(),
            2 + count
        );
        let mut copies = 0;
        for (index, c) in draws.iter().enumerate() {
            assert!(c.bytes().len() <= DESKTOP_COMMAND_BYTES);
            for (op, at) in stream_ops(c) {
                if op == 5 {
                    // Nothing in the frame is drawn straight onto the scanout.
                    let surface = word(c.bytes(), at + 8);
                    assert!(surface == 0x117 || surface == 0x114, "ordinal {ordinal}");
                }
                if op == 17 {
                    copies += 1;
                    assert_eq!(index + 1, draws.len(), "the copy ends the last draw stream");
                    assert_eq!(word(c.bytes(), at), cfg.output_resource);
                    assert_eq!(word(c.bytes(), at + 20), target);
                    assert_eq!(
                        [word(c.bytes(), at + 40), word(c.bytes(), at + 44)],
                        [cfg.output_width, cfg.output_height]
                    );
                    assert_eq!(stream_ops(c).last().unwrap().0, 17);
                }
            }
        }
        assert_eq!(copies, 1, "ordinal {ordinal}");
    }
}

/// The witness of a window that has just come waits for its reference pixels.
/// Until then a look at the scanout must still find the frame before.
#[test]
fn a_window_witness_never_leaves_a_frame_without_its_windows_on_the_scanout() {
    let cfg = config();
    let capacity = 2 * cfg.backing_bytes as usize
        + 4 * 4096
        + GRAIN_BUFFER_BYTES
        + boot_texture_bytes(cfg.output_width, cfg.output_height).unwrap();
    let mut caps = caps();
    put(&mut caps, 260, 1 << 8);
    let mut owner = Owner {
        session: Composition::dawn_desktop(cfg, 1, &caps, capacity).unwrap(),
        ..Owner::new()
    };
    let (mut target, mut memory) = (None, Vec::new());
    while owner.session.phase() != Phase::Ready {
        let c = owner.command();
        match word(c.bytes(), 0) {
            0x106 => memory.push((
                word(c.bytes(), 24),
                u64::from_le_bytes(c.bytes()[32..40].try_into().unwrap()),
                word(c.bytes(), 40),
            )),
            _ if c.phase == Phase::WindowInit(7) => target = Some(word(c.bytes(), 40)),
            _ => {}
        }
    }
    let target = target.unwrap();
    // A read of either comes back into the output's own memory.
    assert!(memory.contains(&(target, cfg.backing_iova, cfg.backing_bytes)));
    let quads = [
        window(7, 3, 0),
        window(42, 40, 32),
        window(13, 80, 64),
        window(99, 120, 96),
    ];
    for (ordinal, count, ink) in [
        (1, 0, false),
        (2, 0, false),
        (3, 0, false),
        (4, 1, false),
        (5, 4, true),
        (6, 4, false),
    ] {
        owner.session.ink = ink;
        owner.session.audit_windows = count > 0;
        owner.session.set_grain_draw(None, false).unwrap();
        if count > 0 {
            let whole = TextureRegion {
                x: 0,
                y: 0,
                width: 128,
                height: 16,
            };
            owner
                .session
                .set_windows(&quads[..count], Some(whole))
                .unwrap();
        }
        owner
            .session
            .begin_frame(ordinal, inputs(ordinal as u64))
            .unwrap();
        let (mut reads, mut drawn, mut shown) = (Vec::new(), 0, 0);
        for _ in 0..32 {
            if let Some(stage) = owner.session.staging() {
                owner.session.staged(stage).unwrap();
            }
            match owner.session.phase() {
                Phase::Ready => break,
                Phase::Pixels => {
                    let seen = PixelDigests {
                        rgb: [1; 32],
                        bgra: [2; 32],
                    };
                    owner.session.retain_readback(7, ordinal, seen).unwrap();
                    continue;
                }
                Phase::WindowPixels(after) => {
                    owner.session.compared_windows(after).unwrap();
                    continue;
                }
                _ => {}
            }
            let c = owner.command();
            match c.phase {
                Phase::DesktopDraw | Phase::WindowDraw(_) if count > 0 => {
                    for (op, at) in stream_ops(&c) {
                        if op == 8 && matches!(c.phase, Phase::WindowDraw(_)) {
                            drawn += 1;
                        }
                        if op == 5 {
                            let surface = word(c.bytes(), at + 8);
                            assert!(surface == 0x117 || surface == 0x114, "ordinal {ordinal}");
                        }
                        if op == 17 {
                            assert_eq!(drawn, count, "shown before every window was drawn");
                            assert_eq!(word(c.bytes(), at), cfg.output_resource);
                            assert_eq!(word(c.bytes(), at + 20), target);
                            shown += 1;
                        }
                    }
                }
                Phase::WindowRead(after) => {
                    assert_eq!(word(c.bytes(), 0), 0x206);
                    reads.push((after, word(c.bytes(), 56), drawn, shown));
                }
                _ => {}
            }
        }
        assert_eq!(owner.session.phase(), Phase::Ready);
        if count > 0 {
            // What lies beneath from the target, the finished frame from the
            // scanout, which has it by then.
            assert_eq!(
                reads,
                [(false, target, 0, 0), (true, cfg.output_resource, count, 1)],
                "ordinal {ordinal}"
            );
        }
    }
}

/// Runs one frame to its end. Returns the commands that drew it, in order,
/// and what went to the device for its brushes: where in the buffer, how
/// much, and where from.
fn drawn_frame(
    owner: &mut Owner,
    ordinal: u32,
) -> (Vec<Command>, Vec<(u32, u32, u64, StagingSpec)>) {
    let mut layers = inputs(u64::from(ordinal));
    if ordinal > 3 {
        for layer in &mut layers {
            layer.identity.bgra_digest = None;
        }
    }
    owner.session.begin_frame(ordinal, layers).unwrap();
    let (mut draws, mut sent, mut staged) = (Vec::new(), Vec::new(), None);
    for _ in 0..40 {
        if let Some(stage) = owner.session.staging() {
            if stage.kind == StagingKind::Grains {
                staged = Some(stage);
            }
            owner.session.staged(stage).unwrap();
        }
        match owner.session.phase() {
            Phase::Ready => return (draws, sent),
            Phase::Pixels => {
                let seen = PixelDigests {
                    rgb: [1; 32],
                    bgra: [2; 32],
                };
                owner.session.retain_readback(7, ordinal, seen).unwrap();
                continue;
            }
            _ => {}
        }
        let c = owner.command();
        match c.phase {
            Phase::DesktopDraw | Phase::WindowDraw(_) => draws.push(c),
            Phase::GrainTransfer => sent.push((
                word(c.bytes(), 24),
                word(c.bytes(), 36),
                u64::from_le_bytes(c.bytes()[48..56].try_into().unwrap()),
                staged.take().expect("staged before it is sent"),
            )),
            _ => {}
        }
    }
    panic!("the frame never ends");
}

#[test]
fn a_full_window_list_needs_at_most_one_continuation_and_one_copy() {
    let mut owner = desktop_with_brushes(false);
    for ordinal in 1..=3 {
        drawn_frame(&mut owner, ordinal);
    }
    let tiles: Vec<_> = (0..MAX_WINDOW_QUADS)
        .map(|i| window(i as u16 + 1, i as i32 * 10, i as u32 * 32))
        .collect();
    for (n, count) in [6, 8, MAX_WINDOW_QUADS].into_iter().enumerate() {
        owner.session.ink = true;
        let draw = GrainDraw {
            count: 1024,
            uniforms: [0; 20],
        };
        owner.session.set_grain_draw(Some(draw), true).unwrap();
        owner.session.set_trail(4).unwrap();
        owner.session.set_windows(&tiles[..count], None).unwrap();
        let (draws, _) = drawn_frame(&mut owner, n as u32 + 4);
        assert_eq!(draws.len(), if count <= 8 { 1 } else { 2 });
        let mut order = Vec::new();
        for packet in &draws {
            assert!(packet.bytes().len() <= DESKTOP_COMMAND_BYTES);
            let mut shader = 0;
            let mut x = 0;
            for (op, at) in stream_ops(packet) {
                let arg = |n: usize| word(packet.bytes(), at + n * 4);
                match op {
                    31 if arg(1) == 1 => shader = arg(0),
                    12 if arg(0) == 1 => x = arg(2),
                    8 if shader == 0x10f => order.push(x),
                    17 => order.push(u32::MAX),
                    _ => {}
                }
            }
        }
        let mut expected: Vec<_> = tiles[..count]
            .iter()
            .map(|q| (q.rect[0] as f32).to_bits())
            .collect();
        expected.push(u32::MAX);
        assert_eq!(order, expected);
    }
}

/// A window on its way in or out is drawn as one piece: its size, its place
/// and its strength change, and what is in it goes with them. The programs
/// run here are those the device gets.
#[test]
fn a_window_on_its_way_is_sized_moved_and_faded_whole_and_one_that_stands_is_as_before() {
    let mut owner = desktop_with_brushes(false);
    for ordinal in 1..=3 {
        drawn_frame(&mut owner, ordinal);
    }
    let still = window(7, 300, 0);
    let about = (400. + 16., 8.);
    let moving = WindowQuad {
        pose: Some(WindowPose::new(
            (0.5, 0.25),
            (-60., 200.),
            0.5,
            about,
            [400, 0, 32, 16],
        )),
        ..window(42, 400, 32)
    };
    let whole = TextureRegion {
        x: 0,
        y: 0,
        width: 64,
        height: 16,
    };
    owner
        .session
        .set_windows(&[still, moving], Some(whole))
        .unwrap();
    let (draws, _) = drawn_frame(&mut owner, 4);
    let mut stages = Vec::new();
    for c in &draws {
        for (op, at) in stream_ops(c) {
            let words = (word(c.bytes(), at - 4) >> 16) as usize;
            if op == 12 {
                let own: Vec<u32> = (0..words).map(|i| word(c.bytes(), at + 4 * i)).collect();
                stages.push((own[0], tgsi::constants(&own[2..])));
            }
        }
    }
    assert_eq!(
        stages.iter().map(|(stage, _)| *stage).collect::<Vec<_>>(),
        [0, 1, 0, 1]
    );
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/drivers/virtio/gpu");
    let program = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
    let (vertex, fragment) = (
        program("dawn_window.vert.tgsi"),
        program("dawn_window.frag.tgsi"),
    );
    let height = owner.session.atlas_geometry().unwrap().height as f32;
    for (quad, at) in [(still, 0), (moving, 2)] {
        let [x, y, w, h] = quad.rect.map(|v| v as f32);
        for (cx, cy) in [(-1., 1.), (1., 1.), (-1., -1.), (1., -1.)] {
            let out = tgsi::run(
                &vertex,
                &tgsi::Inputs {
                    inputs: &[[cx, cy, 0., 1.]],
                    constants: &stages[at].1,
                    texture: &|_, _| unreachable!(),
                },
            )
            .unwrap();
            let shown = ((out[0][0] + 1.) * 640., (1. - out[0][1]) * 360.);
            // The margin its shadow lies in belongs to it.
            let corner = (
                if cx < 0. { x - 9. } else { x + w + 9. },
                if cy > 0. { y - 9. } else { y + h + 9. },
            );
            let expected = match quad.pose {
                None => corner,
                Some(_) => (
                    about.0 - 60. + (corner.0 - about.0) * 0.5,
                    about.1 + 200. + (corner.1 - about.1) * 0.25,
                ),
            };
            assert!(
                (shown.0 - expected.0).abs() < 0.02 && (shown.1 - expected.1).abs() < 0.02,
                "{shown:?} {expected:?}"
            );
            // What the fragments go by is the window's own, not the screen's.
            assert_eq!([out[1][0], out[1][1]], [corner.0 - x, corner.1 - y]);
        }
        let strength = if quad.pose.is_some() { 0.5 } else { 1. };
        // The first texel it asks for is its own. A framed window asks for
        // the ground of its border as well.
        let seen = core::cell::Cell::new(None::<[f32; 2]>);
        let texture = |_: usize, at: [f32; 2]| {
            if seen.get().is_none() {
                seen.set(Some([at[0] * 1280., (1. - at[1]) * height]));
            }
            [0.8, 0.4, 0.2, 1.]
        };
        let shade = |x: f32, y: f32| {
            seen.set(None);
            tgsi::run(
                &fragment,
                &tgsi::Inputs {
                    inputs: &[[x, y, 0., 1.]],
                    constants: &stages[at + 1].1,
                    texture: &texture,
                },
            )
            .unwrap()[0]
        };
        let tile = [quad.atlas[0] as f32, quad.atlas[1] as f32];
        let near = |a: f32, b: f32| (a - b).abs() < 0.002;
        // Inside, and in the shadow under it, all of it fades alike.
        let inside = shade(16.5, 8.5);
        for (own, full) in inside.into_iter().zip([0.8, 0.4, 0.2, 1.]) {
            assert!(near(own, full * strength), "{inside:?}");
        }
        let under = shade(16.5, 18.5);
        assert_eq!(under[..3], [0.; 3]);
        assert!(near(under[3], 0.22 * strength), "{under:?}");
        // Each pixel takes its own texel.
        for (px, py) in [(4, 4), (16, 8), (31, 8), (0, 8), (16, 15), (16, 0)] {
            shade(px as f32 + 0.5, py as f32 + 0.5);
            let expected = [tile[0] + px as f32 + 0.5, tile[1] + py as f32 + 0.5];
            let own = seen.get().unwrap();
            assert!(
                (own[0] - expected[0]).abs() < 0.01 && (own[1] - expected[1]).abs() < 0.01,
                "{own:?} {expected:?}"
            );
        }
        // Sized down, a fragment falls anywhere between its texels: what
        // lies next to it in the atlas never bleeds in.
        for (x, y) in [(0.02, 8.), (31.98, 8.), (16., 0.02), (16., 15.98)] {
            shade(x, y);
            let own = seen.get().unwrap();
            assert!(
                own[0] > tile[0] + 0.49 && own[0] < tile[0] + w - 0.49,
                "{own:?}"
            );
            assert!(
                own[1] > tile[1] + 0.49 && own[1] < tile[1] + h - 0.49,
                "{own:?}"
            );
        }
    }
}

/// The grains that run with a window lie over every window of the frame, in
/// one draw, and nothing but they travels while the shell's own list stays.
#[test]
fn a_trail_is_the_last_thing_drawn_and_goes_alone_while_the_list_stays() {
    let mut owner = desktop_with_brushes(false);
    let list = 40u32;
    let quads = [
        window(7, 3, 0),
        window(42, 40, 32),
        window(13, 80, 64),
        window(99, 120, 96),
    ];
    let end = (GRAIN_QUAD_BYTES + list as usize * GRAIN_BYTES) as u32;
    // (ordinal, the list is new, trail, windows)
    for (ordinal, upload, trail, count) in [
        (1, false, 0, 0),
        (2, false, 0, 0),
        (3, false, 0, 0),
        (4, true, 0, 0),
        (5, false, 3, 0),
        (6, false, 760, 2),
        (7, false, 2, 4),
        (8, true, 3, 1),
        (9, false, 0, 1),
        (10, true, 1, 0),
    ] {
        if ordinal > 3 {
            owner.session.ink = true;
            owner
                .session
                .set_grain_draw(
                    Some(GrainDraw {
                        count: list,
                        uniforms: core::array::from_fn(|i| i as u32 + 1),
                    }),
                    upload,
                )
                .unwrap();
            owner.session.set_trail(trail).unwrap();
            let change = (count > 0).then_some(TextureRegion {
                x: 0,
                y: 0,
                width: 128,
                height: 16,
            });
            owner.session.set_windows(&quads[..count], change).unwrap();
        }
        let (draws, sent) = drawn_frame(&mut owner, ordinal);
        if ordinal <= 3 {
            continue;
        }
        let expected = match (upload, trail) {
            (true, n) => Some((0, end + n * GRAIN_BYTES as u32)),
            (false, 0) => None,
            (false, n) => Some((end, n * GRAIN_BYTES as u32)),
        };
        assert_eq!(
            sent.iter()
                .map(|(at, bytes, from, _)| {
                    assert_eq!(u64::from(*at), *from);
                    (*at, *bytes)
                })
                .collect::<Vec<_>>(),
            expected.into_iter().collect::<Vec<_>>(),
            "ordinal {ordinal}"
        );
        for (at, bytes, _, spec) in &sent {
            assert_eq!(spec.bytes, *bytes);
            // The same place in the guest's memory as in the device's.
            assert_eq!((spec.iova - u64::from(*at)) % 4096, 0);
        }
        // What is drawn, in order: the instances of a batch with their first
        // brush, a window (`None`), and the copy to the display.
        let (mut order, mut first, mut programs, mut shown) = (Vec::new(), 0, [0; 2], 0);
        for c in &draws {
            assert!(c.bytes().len() <= DESKTOP_COMMAND_BYTES);
            for (op, at) in stream_ops(c) {
                let own = |i: usize| word(c.bytes(), at + 4 * i);
                match op {
                    6 if own(0) == 16 => {
                        first = (own(4) - GRAIN_QUAD_BYTES as u32) / GRAIN_BYTES as u32;
                    }
                    31 => programs[own(1) as usize] = own(0),
                    8 if own(1) == 6 => {
                        assert_eq!(programs, [0x112, 0x113]);
                        order.push(Some((first, own(4))));
                    }
                    8 if programs == [0x10e, 0x10f] => order.push(None),
                    17 => {
                        // The next frame begins with the desktop's own.
                        assert_eq!(programs, [0x108, 0x109]);
                        shown += 1;
                        order.push(Some((u32::MAX, 0)));
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(shown, 1, "ordinal {ordinal}");
        let mut expected = vec![Some((0, list))];
        expected.extend(vec![None; count]);
        if trail > 0 {
            expected.push(Some((list, trail)));
        }
        expected.push(Some((u32::MAX, 0)));
        assert_eq!(order, expected, "ordinal {ordinal}");
    }
}

/// It has no place in a frame that is compared with a drawing of its own, or
/// on its way to another view, and none beyond the end of the buffer.
#[test]
fn a_trail_is_refused_where_it_cannot_lie_over_the_frame() {
    let draw = |count| GrainDraw {
        count,
        uniforms: [0; 20],
    };
    type Change = fn(&mut Composition);
    let cases: [(u32, u32, Change, bool); 6] = [
        (40, 3, |_| {}, true),
        (GRAIN_MAX as u32 - 3, 3, |_| {}, true),
        (GRAIN_MAX as u32 - 2, 3, |_| {}, false),
        (40, 3, |s| s.ink = false, false),
        (40, 3, |s| s.audit_ink = true, false),
        (40, 3, |s| s.passage = true, false),
    ];
    for (n, (count, trail, change, fits)) in cases.into_iter().enumerate() {
        let mut owner = desktop_with_brushes(false);
        for ordinal in 1..=3 {
            drawn_frame(&mut owner, ordinal);
        }
        owner.session.ink = true;
        owner
            .session
            .set_grain_draw(Some(draw(count)), true)
            .unwrap();
        change(&mut owner.session);
        assert_eq!(owner.session.set_trail(trail).is_ok(), fits, "case {n}");
    }
}

fn window(id: u16, x: i32, tile: u32) -> WindowQuad {
    WindowQuad {
        wayland_commit: None,
        client_layer: None,
        hold_witness: false,
        shared: None,
        id,
        rect: [x, 0, 32, 16],
        atlas: [tile, 0],
        radius: 4,
        cell_row_origin: 0,
        server_frame: true,
        focused: false,
        slice: [0; 3],
        pose: None,
    }
}

#[test]
fn only_the_identical_single_client_commit_can_keep_its_pixels() {
    let mut q = window(2, 0, 0);
    let commit = abi::klog2::DawnSurfaceCommit {
        commit: 11,
        buffer: 7,
        ..Default::default()
    };
    assert!(!q.keeps_client(&q));
    q.wayland_commit = Some(commit);
    assert!(!q.keeps_client(&q));
    q.client_layer = Some(([0, 0, 32, 16], 1, 32));
    assert!(q.keeps_client(&q));
    let mut moved = q;
    moved.rect[0] += 100;
    assert!(moved.keeps_client(&q));
    moved.hold_witness = true;
    assert!(moved.keeps_client(&q) && q.keeps_client(&moved));
    assert!(moved.visible_commit().is_none());
    assert_eq!(q.visible_commit(), Some(commit));
    let changed = abi::klog2::DawnSurfaceCommit {
        commit: 12,
        ..commit
    };
    assert!(changed.same_configure(commit));
    for other in [
        WindowQuad {
            wayland_commit: Some(changed),
            ..q
        },
        WindowQuad {
            wayland_commit: None,
            ..q
        },
        WindowQuad {
            client_layer: None,
            ..q
        },
        WindowQuad {
            client_layer: Some(([1, 0, 32, 16], 1, 32)),
            ..q
        },
        WindowQuad {
            client_layer: Some(([0, 0, 32, 16], 0, 32)),
            ..q
        },
        WindowQuad {
            client_layer: Some(([0, 0, 32, 16], 1, 36)),
            ..q
        },
        WindowQuad { atlas: [1, 0], ..q },
        WindowQuad {
            rect: [0, 0, 30, 16],
            ..q
        },
        WindowQuad {
            focused: !q.focused,
            ..q
        },
        WindowQuad {
            shared: Some(SharedView::default()),
            ..q
        },
    ] {
        assert!(!q.keeps_client(&other));
        assert!(!other.keeps_client(&q));
    }
}

#[test]
fn the_complete_desktop_backing_fits_one_allocation_at_every_supported_size() {
    use libos_common::dma::GpuDmaBackingLayoutV1;
    for (width, height) in [
        (1280u32, 720u32),
        (1600, 900),
        (1920, 1080),
        (2560, 1080),
        (2560, 1440),
        (3840, 2160),
    ] {
        let stride = width * 4;
        let framebuffer = (stride as usize * height as usize).div_ceil(4096);
        let candidates = dawn_backing_candidates(framebuffer, width, height, stride).unwrap();
        // Most complete first, each later one strictly smaller.
        assert!(candidates.windows(2).all(|pair| pair[0] > pair[1]));
        assert_eq!(candidates[5], framebuffer + 2);
        let (index, layout) =
            GpuDmaBackingLayoutV1::first_fitting(width, height, stride, &candidates).unwrap();
        assert_eq!(
            DAWN_BACKING_NAMES[index], "complete",
            "{width}x{height} lost a part of the desktop renderer's backing"
        );
        assert_eq!(layout.resource_pages(), candidates[0]);
        assert!(layout.total_pages() <= abi::syscall::EXO_ALLOC_UNMAPPED_RAM_MAX_PAGES_V1);
    }
    // The pipeline itself takes a scanout of the largest size.
    assert!(MAX_OUTPUT_BYTES >= 3840 * 2160 * 4);
    // 1280x720 has the pages it always had, and the overlays' rows.
    let base = dawn_backing_candidates(900, 1280, 720, 5120).unwrap();
    let before = 900 * 2 + 2 + GRAIN_BUFFER_BYTES.div_ceil(4096) + 500 + 80;
    assert_eq!(base[..2], [before + 900, before]);
}

#[test]
fn six_large_windows_leave_the_overlays_and_cursor_their_own_rows() {
    use libos_common::dma::GpuDmaBackingLayoutV1;
    for (width, height) in [(1920u32, 1080u32), (2560, 1440), (3840, 2160)] {
        let stride = width * 4;
        let bytes = stride * height;
        let candidates =
            dawn_backing_candidates((bytes as usize).div_ceil(4096), width, height, stride)
                .unwrap();
        let (index, layout) =
            GpuDmaBackingLayoutV1::first_fitting(width, height, stride, &candidates).unwrap();
        assert_eq!(index, 0);
        let cfg = Config {
            output_width: width,
            output_height: height,
            output_stride: stride,
            backing_bytes: bytes,
            sources: [
                SurfaceGeometry {
                    width: 16,
                    height: 16,
                    stride: 64,
                },
                SurfaceGeometry {
                    width,
                    height,
                    stride,
                },
            ],
            ..config()
        };
        let pipe = Composition::dawn_desktop(cfg, 1, &caps(), layout.queue_offset()).unwrap();
        let geometry = pipe.atlas_geometry().unwrap();
        let limit = window_atlas_rows(height as usize, geometry.height as usize);
        // Include server decorations at the largest supported desktop scale.
        let mut x = 0;
        let mut y = 0;
        for _ in 0..6 {
            if x + 1102 > width {
                x = 0;
                y += 890;
            }
            assert!(y + 890 <= limit, "{width}x{height}");
            x += 1102;
        }
        assert!(y + 890 + overlay_atlas_rows(height) as usize <= geometry.height as usize);
        if (width, height) == (2560, 1440) {
            // Six real Files windows on a 2x desktop each need their own shelf.
            assert!(limit >= 6 * 1382);
            assert!(limit + 720 + 64 <= geometry.height as usize);
        }
        let (start, len) = pipe.atlas_backing().unwrap();
        let (boot, size) = pipe.boot_backing().unwrap();
        assert!(start + u64::from(len) <= boot);
        assert!(boot + u64::from(size) <= cfg.backing_iova + layout.queue_offset() as u64);
        assert_eq!(
            window_atlas_rows(height as usize, height as usize + 64),
            height as usize
        );
    }
}

#[test]
fn six_scaled_uhd_clients_keep_separate_gpu_tiles_and_bounded_native_uploads() {
    use libos_common::dma::GpuDmaBackingLayoutV1;
    let g = SurfaceGeometry {
        width: 3840,
        height: 2160,
        stride: 15360,
    };
    let cfg = Config {
        output_width: g.width,
        output_height: g.height,
        output_stride: g.stride,
        backing_bytes: g.stride * g.height,
        sources: [
            SurfaceGeometry {
                width: 16,
                height: 16,
                stride: 64,
            },
            g,
        ],
        ..config()
    };
    let budgets = dawn_backing_candidates(8100, g.width, g.height, g.stride).unwrap();
    let (index, layout) =
        GpuDmaBackingLayoutV1::first_fitting(g.width, g.height, g.stride, &budgets).unwrap();
    assert_eq!(index, 0);
    assert!(layout.total_pages() <= 32768);
    let mut caps = caps();
    put(&mut caps, 260, 1 << 8);
    let mut owner = Owner {
        session: Composition::dawn_desktop(cfg, 1, &caps, layout.queue_offset()).unwrap(),
        ..Owner::new()
    };
    let atlas = owner.session.atlas_geometry().unwrap();
    assert!(atlas.width >= 1976 * 2);
    let limit = window_atlas_rows(g.height as usize, atlas.height as usize);
    assert!(limit >= 1456 * 3 && limit + 960 + 64 <= atlas.height as usize);
    let mut slot = None;
    let mut ranges = Vec::new();
    while owner.session.phase() != Phase::Ready {
        let c = owner.command();
        if word(c.bytes(), 0) == 0x106 {
            let id = word(c.bytes(), 24);
            let base = u64::from_le_bytes(c.bytes()[32..40].try_into().unwrap());
            let size = word(c.bytes(), 40);
            if id == cfg.source_resources[1] {
                slot = Some((base, size));
            }
            if base != cfg.backing_iova {
                ranges.push((base, base + size as u64));
            }
        }
    }
    ranges.sort_unstable();
    assert!(ranges.windows(2).all(|p| p[0].1 <= p[1].0));
    assert!(ranges[0].0 >= cfg.backing_iova + cfg.backing_bytes as u64);
    assert!(ranges.last().unwrap().1 <= cfg.backing_iova + layout.queue_offset() as u64);
    let (base, size) = slot.unwrap();
    assert!(size < cfg.backing_bytes);
    let clients: [WindowQuad; 6] = core::array::from_fn(|i| WindowQuad {
        rect: [200, 150, 1976, 1456],
        atlas: [i as u32 % 2 * 1976, i as u32 / 2 * 1456],
        ..window(i as u16 + 1, 0, 0)
    });
    let tile = TextureRegion {
        x: 1976,
        y: 2912,
        width: 1976,
        height: 1456,
    };
    for ordinal in 1..=6 {
        let mut source = inputs(ordinal as u64).map(|s| SurfaceInput { x: 0, y: 0, ..s });
        let mut damage = TextureRegion::full(g);
        if ordinal > 3 {
            for s in &mut source {
                s.identity.bgra_digest = None;
            }
            damage = if ordinal == 4 {
                TextureRegion {
                    x: 7,
                    y: 9,
                    width: 3800,
                    height: 2101,
                }
            } else if ordinal == 5 {
                TextureRegion {
                    x: 3824,
                    y: 20,
                    width: 16,
                    height: 2140,
                }
            } else {
                TextureRegion::full(g)
            };
            owner.session.set_desktop_damage(Some(damage)).unwrap();
            if ordinal == 4 {
                let zone = WindowQuad {
                    atlas: [atlas.width - 9, limit as u32],
                    rect: [0, 0, 2000, 1700],
                    slice: [4, 9, 10],
                    ..window(CARRY_QUAD_IDS[0], 0, 0)
                };
                let mut full = clients.to_vec();
                full.push(zone);
                owner.session.set_windows(&full, None).unwrap();
                for invalid in [
                    WindowQuad {
                        atlas: [atlas.width - 8, limit as u32],
                        ..zone
                    },
                    WindowQuad {
                        atlas: [0, atlas.height - 9],
                        ..zone
                    },
                    WindowQuad {
                        slice: [5, 9, 10],
                        ..zone
                    },
                    WindowQuad {
                        slice: [1, 0, 10],
                        ..zone
                    },
                    WindowQuad {
                        rect: [0, 0, 8, 10],
                        ..zone
                    },
                    WindowQuad {
                        slice: [0; 3],
                        ..zone
                    },
                ] {
                    assert_eq!(
                        owner.session.set_windows(&[invalid], None),
                        Err(Error::Geometry)
                    );
                    assert_eq!(owner.session.windows(), full.as_slice());
                }
            }
            owner.session.set_windows(&clients, Some(tile)).unwrap();
        }
        owner.session.begin_frame(ordinal, source).unwrap();
        let mut y = damage.y;
        let mut uploads = 0;
        let mut tiles = 0;
        for _ in 0..80 {
            if let Some(spec) = owner.session.staging() {
                if spec.kind == StagingKind::Source(1) {
                    assert_eq!(spec.iova, base);
                    let r = spec.region.unwrap();
                    assert_eq!([r.x, r.y, r.width], [damage.x, y, damage.width]);
                    assert_eq!(spec.bytes, r.width * r.height * 4);
                    assert!(spec.bytes <= size);
                    assert_eq!(spec.identity, Some(source[1].identity));
                }
                owner.session.staged(spec).unwrap();
            }
            match owner.session.phase() {
                Phase::Ready => break,
                Phase::Pixels => {
                    owner
                        .session
                        .retain_readback(
                            7,
                            ordinal,
                            PixelDigests {
                                rgb: [1; 32],
                                bgra: [2; 32],
                            },
                        )
                        .unwrap();
                    continue;
                }
                _ => {}
            }
            let c = owner.command();
            match c.phase {
                Phase::Frame(1) => {
                    let v = c.bytes();
                    assert_eq!(word(v, 24), damage.x);
                    assert_eq!(word(v, 28), y);
                    assert_eq!(word(v, 36), damage.width);
                    assert_eq!((word(v, 48), word(v, 52)), (0, 0));
                    assert_eq!(word(v, 64), damage.width * 4);
                    assert!(word(v, 68) <= size);
                    y += word(v, 40);
                    uploads += 1;
                }
                Phase::WindowTransfer => {
                    assert_eq!(word(c.bytes(), 64), atlas.stride);
                    assert_eq!(word(c.bytes(), 48), tile.offset(atlas.stride) as u32);
                    tiles += 1;
                }
                Phase::DesktopDraw => assert_eq!(y, damage.y + damage.height),
                _ => {}
            }
        }
        assert_eq!(owner.session.phase(), Phase::Ready);
        assert_eq!(y, damage.y + damage.height);
        assert_eq!(tiles, u32::from(ordinal > 3));
        if ordinal == 5 {
            assert_eq!(uploads, 1);
        } else {
            assert!(uploads > 1);
        }
    }
}

#[test]
fn hide_only_an_idle_shell_pointer_over_a_clean_fullscreen_world() {
    for cinema in [false, true] {
        for settled in [false, true] {
            for others in 0..=MAX_WINDOW_QUADS {
                for recent in [false, true] {
                    for buttons in 0..=u8::MAX {
                        let hidden = omit_idle_sprite(cinema, settled, others, recent, buttons);
                        assert_eq!(
                            hidden,
                            matches!(
                                (cinema, settled, others, recent, buttons),
                                (true, true, 0, false, 0)
                            )
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn fixed_boot_mapping_has_checked_nonoverlapping_damage_and_exact_three_by_three_blocks() {
    use composition::raster::{BYTES, OUTPUT, PITCH, SCALE, expand, logical};
    // Even a UHD-sized ordinary host composition keeps its desktop at 1:1.
    assert_eq!(logical(3840, 2160), OUTPUT);
    let pixels = BYTES / 4;
    let src: Vec<_> = (0..pixels as u32).collect();
    let mut out = vec![u32::MAX; pixels * 9 + 2];
    let s = src.as_ptr() as usize;
    let b = out[1..].as_mut_ptr() as usize;
    let from = (s, PITCH, BYTES);
    let to = (b, PITCH * SCALE, BYTES * 9);
    let all = [0, 0, OUTPUT.0, OUTPUT.1];
    let last = [3837, 2157, 3, 3];
    for bad in [
        [1, 0, 3, 3],
        [0, 1, 3, 3],
        [0, 0, 4, 3],
        [0, 0, 3, 2],
        [0, 0, 3, 0],
        [0, 0, 0, 3],
        [3837, 2157, 6, 3],
        [3837, 2157, 3, 6],
        [u32::MAX, 0, 3, 3],
        [0, u32::MAX, 3, 3],
    ] {
        assert!(!unsafe { expand(from, to, true, bad) });
    }
    for bad in [
        (0, PITCH, BYTES),
        (s + 1, PITCH, BYTES),
        (s, PITCH - 4, BYTES),
        (s, PITCH, BYTES - 1),
        (b + 4, PITCH, BYTES),
        (usize::MAX - 3, PITCH, BYTES),
    ] {
        assert!(!unsafe { expand(bad, to, true, last) });
    }
    for bad in [
        (0, to.1, to.2),
        (b + 2, to.1, to.2),
        (b, to.1 + 4, to.2),
        (b, to.1, to.2 - 1),
        (s, to.1, to.2),
        (usize::MAX - 3, to.1, to.2),
    ] {
        assert!(!unsafe { expand(from, bad, true, last) });
    }
    assert!(!unsafe { expand(from, to, false, last) });
    assert!(out.iter().all(|&x| x == u32::MAX));
    assert!(unsafe { expand(from, to, true, last) });
    assert_eq!(
        out[1..out.len() - 1]
            .iter()
            .filter(|&&x| x != u32::MAX)
            .count(),
        9
    );
    assert_eq!(out[out.len() - 2], src[pixels - 1]);
    assert!(unsafe { expand(from, to, true, all) });
    for (i, &value) in out[1..out.len() - 1].iter().enumerate() {
        let (x, y) = (i % 3840, i / 3840);
        assert_eq!(value, src[(y / 3) * 1280 + x / 3]);
    }
    assert_eq!((out[0], out[out.len() - 1]), (u32::MAX, u32::MAX));
}

#[test]
fn compact_ui_keeps_the_exact_full_size_texture_identity() {
    use composition::raster::{
        BYTES, OUTPUT, PITCH, SCALE, expand, expanded_digest, logical_damage,
    };
    use sha2::{Digest, Sha256};
    assert_eq!(logical_damage([3, 6, 3837, 2154]), Some([1, 2, 1279, 718]));
    assert_eq!(logical_damage([3837, 2157, 3, 3]), Some([1279, 719, 1, 1]));
    assert_eq!(logical_damage([0, 0, 3840, 2159]), None);
    let src: Vec<u32> = (0..(BYTES as u32 / 4))
        .map(|n| n.wrapping_mul(12413).rotate_left(n % 32))
        .collect();
    let mut dst = vec![0u32; src.len() * 9];
    let original = unsafe { core::slice::from_raw_parts(src.as_ptr().cast::<u8>(), BYTES) };
    assert!(expanded_digest(&original[..BYTES - 1]).is_none());
    assert!(unsafe {
        expand(
            (src.as_ptr() as usize, PITCH, BYTES),
            (dst.as_mut_ptr() as usize, PITCH * SCALE, BYTES * 9),
            true,
            [0, 0, OUTPUT.0, OUTPUT.1],
        )
    });
    let staged = unsafe { core::slice::from_raw_parts(dst.as_ptr().cast::<u8>(), 9 * BYTES) };
    assert_eq!(
        expanded_digest(original),
        Some(Sha256::digest(staged).into())
    );
    assert_ne!(
        expanded_digest(original),
        Some(Sha256::digest(original).into())
    );
}
