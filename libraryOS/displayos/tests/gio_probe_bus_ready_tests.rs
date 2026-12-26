#[path = "../src/runtime/tasks/gio_probe_bus_ready.rs"]
mod bus;
#[test]
fn seed_start_waits_for_bind_listen_state_and_rejects_mode_path_or_closed_fd() {
    let mut starts = 0;
    for (fd, listening) in [(-1, false), (3, false), (3, true)] {
        if bus::ready(true, "/run/user/0/bus", fd, listening) {
            starts += 1;
        }
    }
    assert_eq!(starts, 1);
    assert!(!bus::ready(false, "/run/user/0/bus", 3, true));
    assert!(!bus::ready(true, "/other", 3, true));
    assert!(!bus::ready(true, "/run/user/0/bus", -1, true));
}
#[test]
fn not_ready_leaves_seed_unconsumed_then_starts_and_consumes_exactly_once() {
    use libos_common::{gio_probe as g, gio_probe_transport as t};
    #[repr(align(4096))]
    struct Page([u8; 4096]);
    let mut commands = Page([0; 4096]);
    let command = commands.0.as_mut_ptr() as usize;
    let mut responses = Page([0; 4096]);
    let response = responses.0.as_mut_ptr() as usize;
    let seed = g::SpecSeedV1 {
        scope_digest: [1; 32],
        rootfs_digest: [2; 32],
        image_digest: [3; 32],
        layout_digest: [4; 32],
        observer_link_vaddr: 123,
        observer_bytes: 4096,
        observer_schema: 2,
    };
    let packet = t::Packet {
        sequence: 1,
        kind: t::SEED,
        export_generation: 9,
        export_identity: [8; 32],
        scope: seed.scope_digest,
        payload: seed.encode().unwrap().to_vec(),
    };
    unsafe {
        t::publish(command, response, 0, &packet).unwrap();
    }
    let mut last = 0;
    let mut starts = 0;
    for ready in [false, true, true] {
        if let Some(packet) = unsafe { t::read(command, last) }.unwrap() {
            let started = bus::start_if_ready(
                ready,
                g::SpecSeedV1::decode(&packet.payload).unwrap(),
                |s| {
                    assert_eq!(s, seed);
                    starts += 1;
                    true
                },
            )
            .unwrap();
            if started {
                unsafe {
                    t::consume(response, command, last, packet.sequence).unwrap();
                }
                last = packet.sequence;
            }
        }
        if !ready {
            assert_eq!(starts, 0);
            assert_eq!(last, 0);
            assert_eq!(unsafe { t::consumed(response) }, Ok(0));
        }
    }
    assert_eq!(starts, 1);
    assert_eq!(last, 1);
    assert_eq!(unsafe { t::consumed(response) }, Ok(1));
}
