//! Native tests of the production command codec/FSM, with no guest/GPU claim.
#[allow(dead_code)]
#[path = "../src/drivers/virtio/gpu/virgl.rs"]
mod virgl;

use virgl::{CAPSET_BYTES, ClearReadback, Command, Error, PIXEL_BYTES, Phase};

fn session() -> ClearReadback {
    ClearReadback::new(1 | (1 << 32) | (1 << 33), 7, 9, 11, 0x1000, 4096).unwrap()
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn put(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn response(command: Command) -> Vec<u8> {
    let mut bytes = vec![0; command.response_bytes];
    put(&mut bytes, 0, command.response_type);
    put(&mut bytes, 4, 1);
    bytes[8..16].copy_from_slice(&command.fence_id.to_le_bytes());
    put(&mut bytes, 16, command.context_id);
    match command.response_type {
        0x1102 => {
            put(&mut bytes, 24, 1);
            put(&mut bytes, 28, 1);
            put(&mut bytes, 32, CAPSET_BYTES as u32);
        }
        0x1103 => {
            put(&mut bytes, 24, 1);
            put(&mut bytes, 24 + 68, 2);
            put(&mut bytes, 24 + 280, 1);
        }
        _ => {}
    }
    bytes
}

fn advance(session: &mut ClearReadback, until: Phase) -> u64 {
    for fence in 1..=12 {
        if session.phase() == until {
            return fence;
        }
        let command = session.begin(fence).unwrap();
        session.complete(7, &response(command)).unwrap();
    }
    panic!("expected phase not reached");
}

#[test]
fn constructor_requires_negotiated_virgl_and_owned_identity_shape() {
    assert!(matches!(
        ClearReadback::new(0, 7, 9, 11, 0x1000, 4096),
        Err(Error::VirglNotNegotiated)
    ));
    for (generation, context, resource) in [(0, 9, 11), (7, 0, 11), (7, 9, 0)] {
        assert!(matches!(
            ClearReadback::new(1, generation, context, resource, 0x1000, 4096),
            Err(Error::InvalidIdentity)
        ));
    }
    for (address, bytes) in [
        (0, 4096),
        (0x1001, 4096),
        (0x1000, 255),
        (u64::MAX - 4094, 4096),
    ] {
        assert!(matches!(
            ClearReadback::new(1, 7, 9, 11, address, bytes),
            Err(Error::InvalidBacking)
        ));
    }
}

#[test]
fn actual_capset_shape_and_render_mask_are_required_before_context() {
    for (offset, value) in [(24, 2), (28, 2), (32, 0), (32, 1024), (36, 1)] {
        let mut s = session();
        let c = s.begin(1).unwrap();
        let mut r = response(c);
        put(&mut r, offset, value);
        assert_eq!(s.complete(7, &r), Err(Error::UnsupportedCapset));
        assert_eq!(s.phase(), Phase::Unknown);
        assert_eq!(s.pending().unwrap().fence_id, 1);
    }
    for (offset, value, error) in [
        (24, 2, Error::UnsupportedCapset),
        (24 + 68, 0, Error::UnsupportedFormat),
        (24 + 280, 0, Error::UnsupportedFormat),
    ] {
        let mut s = session();
        advance(&mut s, Phase::Capset);
        let c = s.begin(2).unwrap();
        let mut r = response(c);
        put(&mut r, offset, value);
        assert_eq!(s.complete(7, &r), Err(error));
        assert_eq!(s.begin(3).err(), Some(Error::WrongOrder));
    }
}

#[test]
fn wire_uses_legacy_context_resource_clear_and_single_backing() {
    let mut s = session();
    let mut commands = Vec::new();
    for fence in 1..=8 {
        let c = s.begin(fence).unwrap();
        commands.push(c);
        s.complete(7, &response(c)).unwrap();
    }
    let context = commands[2].bytes();
    assert_eq!(context.len(), 96);
    assert_eq!(word(context, 0), 0x200);
    assert_eq!(word(context, 16), 9);
    assert_eq!(word(context, 28), 0); // no CONTEXT_INIT feature implied
    let resource = commands[3].bytes();
    assert_eq!(resource.len(), 72);
    assert_eq!(
        (
            word(resource, 24),
            word(resource, 28),
            word(resource, 32),
            word(resource, 36)
        ),
        (11, 2, 1, 2)
    );
    assert_eq!(
        (
            word(resource, 40),
            word(resource, 44),
            word(resource, 48),
            word(resource, 52)
        ),
        (8, 8, 1, 1)
    );
    let backing = commands[4].bytes();
    assert_eq!(backing.len(), 48);
    assert_eq!(
        (word(backing, 24), word(backing, 28), word(backing, 40)),
        (11, 1, 256)
    );
    assert_eq!(
        u64::from_le_bytes(backing[32..40].try_into().unwrap()),
        0x1000
    );
    let clear = commands[6].bytes();
    assert_eq!(clear.len(), 108);
    assert_eq!(word(clear, 0), 0x207);
    assert_eq!(word(clear, 24), 76);
    assert_eq!(word(clear, 32), 1 | (8 << 8) | (5 << 16));
    assert_eq!(word(clear, 56), 5 | (3 << 16));
    assert_eq!(word(clear, 72), 7 | (8 << 16));
    assert_eq!(word(clear, 76), 4);
    assert_eq!(word(clear, 80), 1.0f32.to_bits());
    assert_eq!(word(clear, 92), 1.0f32.to_bits());
    let readback = commands[7].bytes();
    assert_eq!(readback.len(), 72);
    assert_eq!(word(readback, 0), 0x206);
    assert_eq!(
        (word(readback, 36), word(readback, 40), word(readback, 44)),
        (8, 8, 1)
    );
    assert_eq!(
        (word(readback, 56), word(readback, 64), word(readback, 68)),
        (11, 32, 256)
    );
}

#[test]
fn response_fence_context_generation_and_exact_length_fail_closed() {
    for variant in 0..8 {
        let mut s = session();
        let c = s.begin(1).unwrap();
        let mut r = response(c);
        match variant {
            0 => put(&mut r, 4, 0),
            1 => put(&mut r, 8, 2),
            2 => put(&mut r, 16, 9),
            3 => put(&mut r, 20, 1),
            4 => put(&mut r, 0, 0x1100),
            5 => {
                r.pop();
            }
            6 => r.push(0),
            _ => {
                r.truncate(23);
            }
        }
        assert!(s.complete(7, &r).is_err());
        assert_eq!(s.phase(), Phase::Unknown);
        assert_eq!(s.pending().unwrap().fence_id, 1);
        assert!(s.completed_fences().is_none());
        assert_eq!(s.complete(7, &response(c)), Err(Error::WrongOrder));
    }
    let mut s = session();
    let c = s.begin(1).unwrap();
    assert_eq!(s.complete(8, &response(c)), Err(Error::WrongGeneration));
}

#[test]
fn outstanding_unknown_and_duplicate_fences_never_replay() {
    let mut s = session();
    let c = s.begin(1).unwrap();
    assert_eq!(s.begin(2).err(), Some(Error::WrongOrder));
    assert_eq!(s.pending().unwrap().bytes(), c.bytes());
    assert_eq!(s.complete(7, &response(c)), Err(Error::WrongOrder));
    let mut s = session();
    let c = s.begin(1).unwrap();
    s.complete(7, &response(c)).unwrap();
    assert_eq!(s.begin(1).err(), Some(Error::WrongFence));
    let mut s = session();
    assert_eq!(s.complete(7, &[]), Err(Error::WrongOrder));
}

#[test]
fn explicit_device_error_keeps_attempt_for_existing_close_owner() {
    for device_error in 0x1200..=0x1205 {
        let mut s = session();
        let c = s.begin(1).unwrap();
        let mut r = response(c);
        r.truncate(24);
        put(&mut r, 0, device_error);
        assert_eq!(s.complete(7, &r), Err(Error::DeviceError(device_error)));
        assert_eq!(s.phase(), Phase::Unknown);
        assert!(s.pending().is_some());
    }
}

#[test]
fn readback_all_pixels_and_generation_are_required_before_cleanup() {
    for variant in 0..4 {
        let mut s = session();
        advance(&mut s, Phase::VerifyPixels);
        let mut pixels = [0, 0, 255, 255].repeat(PIXEL_BYTES / 4);
        match variant {
            0 => pixels[PIXEL_BYTES - 1] = 0,
            1 => {
                pixels.pop();
            }
            2 => pixels.push(0),
            _ => {}
        }
        let generation = if variant == 3 { 8 } else { 7 };
        assert!(s.verify_pixels(generation, &pixels).is_err());
        assert_eq!(s.phase(), Phase::Unknown);
        assert!(s.completed_fences().is_none());
        assert!(s.begin(9).is_err());
    }
    let mut s = session();
    assert_eq!(
        s.verify_pixels(7, &vec![0; PIXEL_BYTES]),
        Err(Error::WrongOrder)
    );
}

#[test]
fn successful_sequence_requires_all_gpu_and_cleanup_fences() {
    let mut s = session();
    assert_eq!(advance(&mut s, Phase::VerifyPixels), 9);
    assert!(s.completed_fences().is_none());
    s.verify_pixels(7, &[0, 0, 255, 255].repeat(PIXEL_BYTES / 4))
        .unwrap();
    let expected = [0x203, 0x107, 0x102, 0x201];
    for (index, kind) in expected.into_iter().enumerate() {
        let c = s.begin(9 + index as u64).unwrap();
        assert_eq!(word(c.bytes(), 0), kind);
        assert!(s.completed_fences().is_none());
        s.complete(7, &response(c)).unwrap();
    }
    assert_eq!(s.phase(), Phase::Closed);
    assert_eq!(s.completed_fences(), Some((7, 8)));
    // This host fixture supplies bytes, not an actual guest/GPU receipt.
}

#[test]
fn dawn_backdrop_owns_palette_blit_readback_and_teardown() {
    assert!(ClearReadback::new_dawn(1, 7, 9, 11, 0x1000, virgl::DAWN_BYTES - 1).is_err());
    let mut pass = ClearReadback::new_dawn(1, 7, 9, 11, 0x1000, virgl::DAWN_BYTES).unwrap();
    let mut fence = 0;
    let mut phases = Vec::new();
    while pass.phase() != Phase::VerifyPixels {
        fence += 1;
        phases.push(pass.phase());
        let c = pass.begin(fence).unwrap();
        if pass.phase() == Phase::Blit {
            assert_eq!(word(c.bytes(), 32), 16 | (21 << 16));
            assert_eq!(word(c.bytes(), 36), 0x10f);
            assert_eq!(word(c.bytes(), 48), 11);
            assert_eq!(word(c.bytes(), 84), 12);
        }
        let mut r = response(c);
        if pass.phase() == Phase::Capset {
            put(&mut r, 28, 2);
        }
        pass.complete(7, &r).unwrap();
    }
    assert!(phases.ends_with(&[Phase::UploadPalette, Phase::Blit, Phase::Readback]));
    let colors = [
        [11., 9., 9.],
        [48., 20., 21.],
        [16., 11., 12.],
        [31., 33., 56.],
    ];
    let side = virgl::DAWN_SIDE;
    let mut pixels = Vec::with_capacity(virgl::DAWN_BYTES);
    for y in 0..side {
        for x in 0..side {
            let mix = |i| ((i as f64 + 0.5) * 2.0 / side as f64 - 0.5).clamp(0., 1.);
            let (u, v) = (mix(x), mix(y));
            for c in 0..3 {
                pixels.push(
                    ((colors[0][c] * (1. - u) + colors[1][c] * u) * (1. - v)
                        + (colors[2][c] * (1. - u) + colors[3][c] * u) * v)
                        .round() as u8,
                );
            }
            pixels.push(255);
        }
    }
    pass.verify_pixels(7, &pixels).unwrap();
    for phase in [
        Phase::DetachPalette,
        Phase::UnrefPalette,
        Phase::DetachContextResource,
        Phase::DetachBacking,
        Phase::UnrefResource,
        Phase::DestroyContext,
    ] {
        assert_eq!(pass.phase(), phase);
        fence += 1;
        let c = pass.begin(fence).unwrap();
        pass.complete(7, &response(c)).unwrap();
    }
    assert_eq!(pass.phase(), Phase::Closed);
    assert!(pass.completed_fences().is_some());
}
