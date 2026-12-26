#![feature(allocator_api)]

#[path = "fixtures/source_order.rs"]
mod source_order;
use source_order::in_order;
#[path = "../src/arch/aarch64/fido_hotplug.rs"]
mod hotplug;

use abi::fido_hid::FidoDeviceInfo;

fn device(generation: u64) -> FidoDeviceInfo {
    FidoDeviceInfo {
        generation,
        port: 1,
        interface: 2,
        vendor: 0x1234,
        product: 0x5678,
        descriptor_len: 0,
        descriptor: [0; 512],
    }
}
#[test]
fn multicast_cursor_starts_at_subscription_and_preserves_removal_identity() {
    let mut h = hotplug::History::new();
    h.update(true, device(22));
    let cursor = h.cursor();
    assert!(h.next(cursor).unwrap().is_none());
    h.update(false, device(22));
    h.update(true, device(25));
    let rem = h.next(cursor).unwrap().unwrap();
    assert_eq!(
        (
            rem.seq,
            rem.added,
            rem.generation,
            rem.vendor,
            rem.product,
            rem.port,
            rem.interface
        ),
        (2, false, 22, 0x1234, 0x5678, 1, 2)
    );
    assert_eq!(h.next(rem.seq).unwrap().unwrap().generation, 25);
    for n in 0..20 {
        h.update(true, device(n + 30))
    }
    let oldest = h.next(cursor).unwrap_err();
    assert_eq!(h.next(oldest).unwrap().unwrap().seq, oldest + 1);
}
/// Stage B7-4: the libOS answers the `NETLINK_KOBJECT_UEVENT` monitor (its
/// group, port, options, filter and packet: `linux_libos::uevent`). The
/// Kernel keeps a descriptor that rings on a change once subscribed, the
/// FIDO grant that admits a subscription and each read of a change, and the
/// changes as fixed records (`abi::fido_device`, native 673).
const HIDRAW: &str = include_str!("../src/arch/aarch64/fido_device.rs");

#[test]
fn a_numberless_device_claim_rechecks_the_exact_subject_and_current_device() {
    in_order(
        "proc/call_filter_active.rs",
        "pub(crate) fn with_self_effect<T>(",
        &[
            "let states = self.lock()",
            "state.restriction.require_live(pid)?",
            "state.restriction.filters.installed()",
            "apply(state)",
        ],
    );
    let task = include_str!("../src/proc/task_resources.rs");
    assert!(task.contains("grant.leader == leader && self.permits(grant)"));
    assert!(
        task.contains("grant.active(self.creds, self.user_ns.is_initial(), self.fs.lock().rooted)")
    );
    let subject = HIDRAW
        .split_once("impl Subjects for ResidentFiles")
        .unwrap()
        .1;
    let mut route = subject.split_once("fn endpoint(pid:").unwrap().1;
    for gate in [
        "vfork_parent_of_v1(pid)",
        "storage::workspace_runtime::scope_is_stale(pid)",
        "crate::proc::thread_membership::leader(pid)",
        "TASKS.with_self_effect(pid, None, |state|",
        "state.fs.lock().cross_group",
        "endpoint(state, leader, claim, abi::errno::EOPNOTSUPP)",
    ] {
        route = route.split_once(gate).unwrap_or_else(|| panic!("{gate}")).1;
    }
    in_order(
        "arch/aarch64/fido_device.rs",
        "fn endpoint(\n",
        &[
            "granted(state, leader).ok_or(-denied)?",
            "device_info().ok_or(-abi::errno::ENOENT)?",
            "let Some(flags) = claim",
            "if !abi::fido_device::admissible_word(flags)",
            "Handle::claim_entry(device.generation, owner, flags)?",
            "state.fds.lock().alloc(entry)",
        ],
    );
    in_order(
        "arch/aarch64/fido_device.rs",
        "fn claim_entry(",
        &["provider::claim(generation, owner)?"],
    );
    in_order(
        "arch/aarch64/fido_console.rs",
        "pub(crate) fn claim(",
        &[
            "d.generation != generation",
            "t.generation_owner.is_some_and(|owner| owner != pid)",
        ],
    );
}

#[test]
fn raw_endpoint_checks_precede_every_claim_and_metadata_reply() {
    use abi::linux_fido_sysfs::{HIDRAW_NODE, HidrawPath};
    let name = HIDRAW_NODE.as_bytes();
    for (nr, word, expected) in [
        (56, 2, Some(2)),
        (56, 3, None),
        (48, 4, None),
        (439, 1, None),
        (79, 0x2000, None),
    ] {
        assert_eq!(
            HidrawPath::for_node(nr, name, word).unwrap().claim(),
            expected
        );
    }
    assert!(HidrawPath::for_node(56, b"/dev/hidraw00", 0).is_none());
    use abi::linux_fido_sysfs::{Held, endpoint_name};
    for nr in [0, 63, 64, 67, 68, 78, 80, 291, 0x1_0000_0038] {
        assert_eq!(endpoint_name(nr, 0, 0), None);
    }
    for nr in [48, 56, 79, 439] {
        assert!(endpoint_name(nr, 0, 0).is_some());
        assert_eq!(Held::direct(nr as usize, 0, 0), None);
    }
    let stat = endpoint_name(79, 0x1230, 0x1900).unwrap();
    assert_eq!(Held::empty_name(stat, false), None);
    let metadata = Held::empty_name(stat, true).unwrap();
    assert!(metadata.valid());
    assert_eq!(
        metadata,
        Held::Metadata {
            out: 0x1230,
            flags: 0x1900
        }
    );
    assert!(
        !Held::empty_name(endpoint_name(79, 0, 0x3000).unwrap(), true)
            .unwrap()
            .valid()
    );
    assert_eq!(
        Held::empty_name(endpoint_name(79, 0, 0).unwrap(), true),
        None
    );
    assert_eq!(
        Held::direct(80, 99, 5),
        Some(Held::Metadata { out: 99, flags: 0 })
    );
    assert_eq!(
        Held::direct(63, 99, 5),
        Some(Held::Read {
            destination: 99,
            count: 5
        })
    );
    assert_eq!(
        Held::direct(64, 99, 65),
        Some(Held::Write {
            source: 99,
            count: 65
        })
    );
}

/// The grant is checked before the descriptor is looked up or a change read,
/// and only the caller's own descriptor the Kernel issued is subscribed.
#[test]
fn a_process_without_the_fido_grant_neither_subscribes_nor_reads_a_change() {
    assert!(HIDRAW.contains("let grant = state.grants.fido_grant.as_ref()?;"));
    assert!(HIDRAW.contains("state.authorized(leader, grant).then_some(leader)"));
    in_order(
        "arch/aarch64/fido_events.rs",
        "fn subscribe_held<",
        &[
            "if S::holder(pid).is_none() { return Err(-abi::errno::EACCES);",
            "with_fds",
            "FdKind::Bell { bell, end } if *end == GROUP_END",
            "subscribe(&bell)",
        ],
    );
    in_order(
        "arch/aarch64/fido_events.rs",
        "fn next_event<",
        &[
            "if S::holder(pid).is_none() { return Err(-abi::errno::EACCES);",
            "next(after, out)",
        ],
    );
    in_order(
        "arch/aarch64/fido_device.rs",
        "fn held_field<",
        &[
            "i32::try_from(a[1])",
            "S::with_fds(pid,",
            "handle.checked::<S>(pid)?",
            "S::admit_field(pid, a[1], a[2])?",
            "field(&device, a[2], a[3], a[4])",
        ],
    );
    let device = include_str!("../src/arch/aarch64/fido_device.rs");
    assert!(device.contains("S::holder(pid) != Some(self.owner)"));
    assert!(device.contains(".filter(|device| device.generation == self.generation)"));
    assert!(HIDRAW.contains("call_filter_active::admit_call(pid, &[29], Some(fd))"));
    assert!(HIDRAW.contains("handle_field(call.args[1]) != Some(field)"));
    // A tick runs in the interrupt: it waits for no lock.
    in_order(
        "arch/aarch64/fido_events.rs",
        "pub(crate) fn device_tick(",
        &[
            "provider::try_hotplug_cursor()",
            "MONITORS.try_lock()",
            "bell.try_lock()",
        ],
    );
}
