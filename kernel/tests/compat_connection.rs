//! Compatibility connections (`kernel/src/proc/compat_connection.rs`) and the
//! Linux glue that stamps, admits and ends them (stages 5a, 5b-1 and 5b-2,
//! and kind Network of stage B4-1).
extern crate alloc;

#[path = "fixtures/source_order.rs"]
mod source_order;
use source_order::in_order;
mod sync {
    pub(crate) use spin::Mutex;
}

#[path = "../src/storage/file_offers.rs"]
mod file_offers;
#[path = "../src/storage/retained_tokens.rs"]
mod retained_tokens;
#[path = "../src/storage/workspace_binding.rs"]
mod workspace_binding;

#[path = "../src/storage/workspace_lease.rs"]
mod workspace_lease;

#[path = "../src/proc/compat_connection.rs"]
mod compat_connection;
use abi::compat_connection::{
    EVENT_REVOKED_V1, EVENT_RUNG_V1, EventV1, MAX_CONNECTIONS_V1, OP_ADOPT_V1, OP_PREAD_V1,
    OP_STAT_V1, OP_WRITE_V1, RING_SLOTS_V1,
};
use compat_connection::{
    MAX_BINDINGS, MAX_EVENTS, Settled, Stamp, Table, vfork_child_asks_as_parent,
};

const EEXIST: isize = abi::errno::EEXIST;
const ESTALE: isize = abi::errno::ESTALE;
const EPERM: isize = abi::errno::EPERM;
const ENOENT: isize = abi::errno::ENOENT;
const ENOSPC: isize = abi::errno::ENOSPC;
const EINVAL: isize = abi::errno::EINVAL;
const EAGAIN: isize = abi::errno::EAGAIN;

#[test]
fn a_workspace_replacement_reclaims_windows_offers_and_tokens_at_its_exact_generation() {
    use abi::linux_workspace::{
        DISK_WORKSPACE_BYTES, IO_CHUNK, REGION_PAYLOAD_BYTES, WorkspaceOperation,
    };
    use std::sync::Arc;
    use workspace_binding::WorkspaceBinding;
    use workspace_lease::Grant;

    let mut binding = WorkspaceBinding::new();
    let first = Grant::reserve(4201, 9, DISK_WORKSPACE_BYTES, 10, 0).unwrap();
    let second = Grant::reserve(4202, 11, DISK_WORKSPACE_BYTES, 0, 2).unwrap();
    let revisions = std::cell::Cell::new(0);
    let invalidate = || revisions.set(revisions.get() + 1);
    binding.replace(None, first, invalidate).unwrap();
    binding.lease.activate(first.identity).unwrap();
    let old = first.identity;
    let owner = Arc::new(123);
    assert!(binding.files.record(7, &owner));
    assert_eq!(
        binding.set_windows(4202, old.generation, 100, 200, true),
        Err(-ESTALE)
    );
    binding
        .set_windows(4201, old.generation, 100, 200, true)
        .unwrap();
    assert_eq!(binding.file_window(old, WorkspaceOperation::Write), 100);
    binding
        .offer_region(4102, 4201, old.generation, [1; REGION_PAYLOAD_BYTES])
        .unwrap();
    assert!(binding.region_offer(4102, 9).is_some());
    assert!(binding.region_offer(4103, 9).is_none());
    assert!(binding.region_offer(4102, 10).is_none());
    assert_eq!(
        binding.replace(None, second, invalidate),
        Err(-abi::errno::EBUSY)
    );
    assert_eq!(revisions.get(), 1);
    binding.replace(Some(first), second, invalidate).unwrap();
    assert_eq!(revisions.get(), 2);
    binding.lease.activate(second.identity).unwrap();
    assert!(binding.region_offer(4102, 9).is_none());
    assert_eq!(
        binding.file_window(second.identity, WorkspaceOperation::Write),
        IO_CHUNK
    );
    assert!(!binding.files.has_record(7));

    // A late drop from the old workspace must not retire a reused token.
    let current = Arc::new(456);
    assert!(binding.files.record(7, &current));
    drop(owner);
    let dropped = core::sync::atomic::AtomicBool::new(true);
    assert_eq!(binding.files.take_retired(&dropped), None);
    assert!(binding.files.has_record(7));
}

fn stamp(leader: u32) -> Stamp<u32> {
    Stamp {
        leader,
        root: 0x4000_0000 + u64::from(leader) * 0x1000,
        epoch: 0,
        scope: 9,
        creds: 1000,
        server: 4102,
        image_build_origin: None,
    }
}

fn pages(id: u32) -> impl FnOnce() -> Result<(u32, u64), isize> {
    move || Ok((id, 0x7000_0000 + u64::from(id) * 0x20000))
}

#[test]
fn file_offer_keeps_its_retirement_slot_until_its_claim_is_settled() {
    use file_offers::{FileOffer, FileOffers, OfferDomain};
    let offers = sync::Mutex::new(FileOffers::new());
    let domain = OfferDomain::Workspace;
    let row = FileOffer {
        connection: 2,
        reference: 3,
        token: 4,
        inode: 5,
        flags: 6,
    };
    offers.lock().issue(row, domain, 9, || Ok(())).unwrap();
    let claim = FileOffers::claim(&offers, 2, 3, 9, || Ok(())).unwrap();
    assert_eq!((claim.offer().inode, claim.offer().flags), (5, 6));
    offers.lock().end_connection(2);
    assert_eq!(offers.lock().take_returned(domain, 9), None);
    assert_eq!(offers.lock().issue(row, domain, 9, || Ok(())), Err(-EEXIST));
    drop(claim);
    assert_eq!(offers.lock().take_returned(domain, 8), None);
    assert_eq!(offers.lock().take_returned(OfferDomain::Files, 9), None);
    assert_eq!(offers.lock().take_returned(domain, 9), Some(4));
    assert_eq!(offers.lock().take_returned(domain, 9), None);

    offers.lock().issue(row, domain, 9, || Ok(())).unwrap();
    let refused = FileOffers::claim(&offers, 2, 3, 9, || Ok(()))
        .unwrap()
        .retain(|offer| Ok(std::sync::Arc::new(offer.token)), |_| false);
    assert!(matches!(refused, Err(errno) if errno == -abi::errno::ENOMEM));
    assert_eq!(offers.lock().take_returned(domain, 9), Some(4));

    offers.lock().issue(row, domain, 9, || Ok(())).unwrap();
    let (issued, retained) = FileOffers::claim(&offers, 2, 3, 9, || Ok(()))
        .unwrap()
        .retain(
            |offer| Ok(std::sync::Arc::new(offer.token)),
            |token| **token == 4,
        )
        .ok()
        .expect("recorded description owns retirement");
    assert_eq!((issued.token, *retained), (4, 4));
    offers.lock().end_connection(2);
    assert_eq!(offers.lock().take_returned(domain, 9), None);
}

#[test]
fn an_image_build_connection_coexists_with_files_and_only_answers_its_exact_waiter() {
    use abi::compat_connection::{FILES_OP_IMAGE_BUILD_V1, FILES_OP_NAME_V1};

    let ordinary = stamp(4200);
    let build = Stamp {
        image_build_origin: Some((7, 8, 9)),
        ..ordinary
    };
    let mut table = Table::new();
    let files = table.connect(ordinary, 11, 12, pages(1)).unwrap().id;
    let image = table.open(build, pages(2)).unwrap().id;
    table.get_mut(files).unwrap().client_window = 0x8000_0000;
    table.get_mut(image).unwrap().client_window = 0x8002_0000;
    assert_eq!(table.own(&ordinary), Ok(Some(files)));
    assert_eq!(table.own(&build), Ok(Some(image)));
    assert_eq!(table.image_build_window(build.leader).unwrap().id, image);
    assert_eq!(table.binding(&ordinary, 11), Ok((files, 12)));
    assert_eq!(
        table.ring_connection(image, 0, FILES_OP_NAME_V1, &ordinary, build.leader),
        Err(-ESTALE)
    );
    assert_eq!(table.ring_image_build(files, 1, &build), Err(-ESTALE));
    assert_eq!(table.issue(image, build.server, 21, 22), Err(-EPERM));
    assert_eq!(
        table.ring_adopt(image, 0, 11, &build, build.leader),
        Err(-EPERM)
    );
    assert_eq!(
        table.ring_connection(image, 0, FILES_OP_IMAGE_BUILD_V1, &build, build.leader),
        Err(-EPERM)
    );

    assert_eq!(table.ring_image_build(image, 1, &build), Ok(build.server));
    let mut events = [EventV1::default(); 2];
    let (count, ended) = table.poll(build.server, &mut events);
    assert_eq!(count, 1);
    assert!(ended.is_empty());
    assert_eq!(
        events[0],
        EventV1 {
            kind: EVENT_RUNG_V1,
            connection: image,
            reference: 1,
            operation: FILES_OP_IMAGE_BUILD_V1,
            slot: 0,
        }
    );
    assert_eq!(table.image_build_waiter(image, build.server, 1), Ok(build));
    assert_eq!(
        table.image_build_waiter(image, build.server + 1, 1),
        Err(-EPERM)
    );
    assert_eq!(table.wake(image, 0, build.server), Err(-ENOENT));

    table.withdraw(image, 0, build.leader);
    assert_eq!(table.ring_image_build(image, 2, &build), Ok(build.server));
    assert_eq!(
        table.image_build_waiter(image, build.server, 1),
        Err(-ENOENT)
    );
    assert_eq!(
        table.wake_image_build(image, build.server, 9, 1),
        Err(-ENOENT)
    );
    assert_eq!(
        table.wake_image_build(image, build.server, 10, 2),
        Err(-ESTALE)
    );
    assert_eq!(table.settle(image, 0, build.leader), Settled::Waiting);
    assert_eq!(table.image_build_waiter(image, build.server, 2), Ok(build));
    assert_eq!(
        table.wake_image_build(image, build.server, 9, 2),
        Ok(build.leader)
    );
    assert_eq!(table.settle(image, 0, build.leader), Settled::Answered);
    assert_eq!(table.revoke_leader(build.leader), 2);
}

fn kernel_source(path: &str) -> String {
    std::fs::read_to_string(format!("{}/src/{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn poll<C: Copy + Eq, P>(
    table: &mut Table<C, P>,
    server: u32,
    capacity: usize,
) -> (Vec<EventV1>, Vec<compat_connection::Entry<C, P>>) {
    let mut events = vec![EventV1::default(); capacity];
    let (len, ended) = table.poll(server, &mut events);
    events.truncate(len);
    (events, ended)
}

#[test]
fn one_connection_per_group_binds_each_description_of_its_opens() {
    let mut table = Table::<u32, u32>::new();
    let a = table.connect(stamp(4200), 0x10, 1, pages(1)).unwrap();
    assert!(a.created);
    // A second open of the same group reuses the connection and its pages.
    let again = table
        .connect(stamp(4200), 0x11, 2, || panic!("no new pages"))
        .unwrap();
    assert_eq!((again.id, again.created), (a.id, false));
    assert_eq!(table.binding(&stamp(4200), 0x10), Ok((a.id, 1)));
    assert_eq!(table.binding(&stamp(4200), 0x11), Ok((a.id, 2)));
    // A description is bound once; another workspace generation of the
    // same group is not the connection's stamp.
    assert!(table.connect(stamp(4200), 0x10, 3, pages(9)).is_err());
    let mut later = stamp(4200);
    later.scope = 10;
    assert_eq!(table.binding(&later, 0x10), Err(-ESTALE));
    // The server does not name the peer: zero tokens, references or
    // identities are refused before any page is allocated.
    assert!(table.connect(stamp(4200), 0, 4, || panic!()).is_err());
    assert!(table.connect(stamp(4200), 0x12, 0, || panic!()).is_err());
    let mut nobody = stamp(0);
    nobody.root = 1;
    assert!(table.connect(nobody, 0x12, 4, || panic!()).is_err());
    // A retired description is bound nowhere.
    table.forget_token(9, 0x11);
    assert_eq!(table.binding(&stamp(4200), 0x11), Err(-ENOENT));
}

/// Kind Files (stage 5c): the server issues a reference for a description
/// to the group of its own live connection only, once per token and per
/// reference; the group's binding is then the caller's own. A table's
/// numbers stay in its kind's range.
#[test]
fn a_files_issue_binds_on_the_servers_own_live_connection_only() {
    let mut table = Table::<u32, u32>::within(1 << 31, 1 << 32);
    let opened = table.open(stamp(4200), pages(1)).unwrap();
    assert_eq!(opened.id, 1 << 31);
    assert_eq!(table.issue(opened.id, 4103, 0x10, 1), Err(-EPERM));
    assert_eq!(table.issue(opened.id, 4102, 0, 1), Err(-EINVAL));
    assert_eq!(table.issue(opened.id, 4102, 0x10, 0), Err(-EINVAL));
    assert_eq!(table.issue(opened.id + 1, 4102, 0x10, 1), Err(-ENOENT));
    assert_eq!(table.issue(opened.id, 4102, 0x10, 1), Ok(()));
    assert_eq!(table.issue(opened.id, 4102, 0x10, 2), Err(-EEXIST));
    assert_eq!(table.issue(opened.id, 4102, 0x11, 1), Err(-EEXIST));
    assert_eq!(table.binding(&stamp(4200), 0x10), Ok((opened.id, 1)));
    assert_eq!(table.binding(&stamp(4300), 0x10), Err(-ENOENT));
    // An ended connection takes no issue.
    assert_eq!(table.revoke_leader(4200), 1);
    assert_eq!(table.issue(opened.id, 4102, 0x12, 3), Err(-ENOENT));
    let mut small = Table::<u32, u32>::within(5, 6);
    assert!(small.open(stamp(4200), pages(1)).is_ok());
    assert_eq!(
        small.open(stamp(4300), pages(2)).map(|c| c.id),
        Err(-ENOSPC)
    );
}

/// A group with a private workspace asks its names on its own workspace
/// connection only. Another workspace's group, a group whose stamp changed
/// and a filtered caller are refused.
#[test]
fn a_workspace_group_asks_its_names_on_its_own_live_connection_only() {
    let mut table = Table::<u32, u32>::new();
    let own = table.open(stamp(4200), pages(1)).unwrap();
    assert_eq!(table.issue(own.id, 4103, 0x20, 1), Err(-EPERM));
    assert_eq!(table.issue(own.id, 4102, 0x20, 1), Ok(()));
    assert_eq!(table.binding(&stamp(4200), 0x20), Ok((own.id, 1)));
    assert_eq!(table.binding(&stamp(4300), 0x20), Err(-ENOENT));
    let mut later = stamp(4200);
    later.scope = 10;
    assert_eq!(table.admit(own.id, &later).map(|e| e.id), Err(-ESTALE));
    assert_eq!(table.admit(own.id, &stamp(4300)).map(|e| e.id), Err(-EPERM));

    in_order(
        "proc/resident_connections.rs",
        "fn open_files(",
        &["unfiltered(pid)?;", "names_admitted(pid)?;"],
    );
    in_order(
        "proc/resident_connections.rs",
        "fn names_admitted(",
        &[
            "Some(scope) => workspace_live(pid, scope)",
            "None => files_admitted(pid).map(drop)",
        ],
    );
    in_order(
        "proc/resident_connections.rs",
        "fn workspace_live(",
        &[
            "directory_context::jailed(pid)",
            "workspace::stale(pid, scope)",
        ],
    );
    in_order(
        "storage/workspace_runtime.rs",
        "pub(crate) fn stale(",
        &[
            "view(Some(scope)) == 0",
            "fs_namespace_for(pid).raw() != scope.fs_namespace",
        ],
    );
    in_order(
        "proc/resident_connections.rs",
        "fn ring_files(",
        &[
            "TASKS.check_filtered(pid, UNFILTERED_ONLY)?;",
            "caller_stamp(pid)?",
            "workspace_live(pid, scope)?",
            "TASKS.record_filtered(origin, UNFILTERED_ONLY,",
        ],
    );
    in_order(
        "proc/resident_connections.rs",
        "fn bind_file(",
        &[
            "TASKS.check_filtered(pid, UNFILTERED_ONLY)?;",
            "caller_stamp(pid)?;",
            "workspace_live(pid, scope)?;",
            "claim_file(kind, &caller, scope, id, reference)?",
        ],
    );
    in_order(
        "proc/resident_connections.rs",
        "fn claim_file(",
        &[
            "FileOffers::claim(&FILE_OFFERS, id, reference, scope.generation,",
            "table(kind).lock().admit(id, caller)",
            "workspace::record_file(file)",
        ],
    );
    in_order(
        "proc/compat_connection_active.rs",
        "fn issue_file",
        &[
            "table.served_mut(offer.connection, server)?.stamp.scope != generation",
            "table.issue(offer.connection, server, offer.token, offer.reference)",
        ],
    );
    in_order(
        "storage/workspace_runtime.rs",
        "pub(crate) fn record_file(",
        &[
            ".is_some_and(|grant| grant.identity == file.scope)",
            "files.record(file.token, file)",
        ],
    );
    // Lock order: the offers before the transport, neither held over the table.
    in_order(
        "storage/workspace_runtime.rs",
        "wire::TAKE_RETIRED if ",
        &[
            "FILE_OFFERS.lock()",
            "TRANSPORT.lock()",
            "drop(offers)",
            "connections::forget_token(",
        ],
    );
}

/// A vfork child asks on its parked parent's connection only in its parent's
/// address space, with its parent's workspace and credentials, and only while
/// the parent is parked. It opens and maps nothing in the parent's memory.
#[test]
fn a_vfork_child_asks_on_its_parents_connection_only_as_its_parents_image() {
    let same = (7u64, Some(3u32), (1000u32, 1000u32));
    assert!(vfork_child_asks_as_parent(same, Some(same)));
    for parent in [
        // No parked parent: after the exec, or the parent is gone.
        None,
        // Another address space, workspace or credentials.
        Some((8, Some(3), (1000, 1000))),
        Some((7, Some(4), (1000, 1000))),
        Some((7, None, (1000, 1000))),
        Some((7, Some(3), (0, 1000))),
    ] {
        assert!(!vfork_child_asks_as_parent(same, parent), "{parent:?}");
    }
    let rootless = (0u64, Some(3u32), (1000u32, 1000u32));
    assert!(!vfork_child_asks_as_parent(rootless, Some(rootless)));
    in_order(
        "proc/compat_connection_active.rs",
        "pub(crate) fn open_files_window<",
        &[
            "_ if child => return Err(-abi::errno::EPERM),",
            "if !child { map_client(",
        ],
    );
}

/// Adoption (stage 5b-2): a ring for a description the caller holds and its
/// connection does not bind names the description's token for the server;
/// only that connection's server answers it, once, binding a reference of
/// its own to exactly that token on exactly that connection.
#[test]
fn an_adoption_binds_only_the_held_token_on_the_callers_connection_once() {
    let mut table = Table::<u32, u32>::new();
    let parent = table.connect(stamp(4200), 0x10, 1, pages(1)).unwrap();
    let child = table.open(stamp(4300), pages(2)).unwrap();
    // Not mapped in the child yet: nothing to ring on.
    assert_eq!(
        table.ring_adopt(child.id, 0, 0x10, &stamp(4300), 4301),
        Err(-ENOENT)
    );
    table.get_mut(child.id).unwrap().client_window = 0x3_6000_0000;
    // Another group cannot ring on the child's connection, nor a changed
    // identity of the child; a slot or a token that cannot be.
    assert_eq!(
        table.ring_adopt(child.id, 0, 0x10, &stamp(4200), 4201),
        Err(-EPERM)
    );
    let mut exec = stamp(4300);
    exec.epoch += 1;
    assert_eq!(
        table.ring_adopt(child.id, 0, 0x10, &exec, 4301),
        Err(-ESTALE)
    );
    assert_eq!(
        table.ring_adopt(child.id, RING_SLOTS_V1, 0x10, &stamp(4300), 4301),
        Err(-EINVAL)
    );
    assert_eq!(
        table.ring_adopt(child.id, 0, 0, &stamp(4300), 4301),
        Err(-EINVAL)
    );
    assert_eq!(
        table.ring_adopt(child.id, 2, 0x10, &stamp(4300), 4301),
        Ok(4102)
    );
    // A slot whose ring waits takes no other.
    assert_eq!(
        table.ring_adopt(child.id, 2, 0x11, &stamp(4300), 4302),
        Err(-EAGAIN)
    );
    let (events, _) = poll(&mut table, 4102, MAX_EVENTS);
    assert_eq!(events.len(), 1);
    assert_eq!(
        (
            events[0].kind,
            events[0].connection,
            events[0].reference,
            events[0].operation,
            events[0].slot
        ),
        (EVENT_RUNG_V1, child.id, 0x10, OP_ADOPT_V1, 2)
    );
    // Only the connection's own server, only a pending adoption, only in
    // the live workspace generation.
    assert_eq!(table.adopt(child.id, 2, 7, 4999, 9).err(), Some(-EPERM));
    assert_eq!(table.adopt(child.id, 1, 7, 4102, 9).err(), Some(-ENOENT));
    assert_eq!(
        table.adopt(child.id, RING_SLOTS_V1, 7, 4102, 9).err(),
        Some(-EINVAL)
    );
    assert_eq!(table.adopt(child.id, 2, 7, 4102, 10).err(), Some(-ESTALE));
    assert_eq!(table.adopt(parent.id, 2, 7, 4102, 9).err(), Some(-ENOENT));
    let (stamped, window, bound) = table.adopt(child.id, 2, 7, 4102, 9).unwrap();
    assert_eq!(
        (stamped, window, bound),
        (stamp(4300), 0x7000_0000 + 2 * 0x20000, Ok(()))
    );
    // Bound once, on the child's connection only.
    assert_eq!(table.adopt(child.id, 2, 8, 4102, 9).err(), Some(-ENOENT));
    assert_eq!(table.binding(&stamp(4300), 0x10), Ok((child.id, 7)));
    assert_eq!(table.binding(&stamp(4200), 0x10), Ok((parent.id, 1)));
    // The answer ends the wait as any ring's does.
    assert_eq!(table.wake(child.id, 2, 4102), Ok(4301));
    assert_eq!(table.settle(child.id, 2, 4301), Settled::Answered);
    // A bound description is not adopted again.
    assert_eq!(
        table.ring_adopt(child.id, 0, 0x10, &stamp(4300), 4301),
        Err(-EEXIST)
    );
    // The server may decline: nothing is bound.
    assert_eq!(
        table.ring_adopt(child.id, 0, 0x11, &stamp(4300), 4301),
        Ok(4102)
    );
    let (_, _, declined) = table.adopt(child.id, 0, 0, 4102, 9).unwrap();
    assert_eq!(declined, Ok(()));
    assert_eq!(table.binding(&stamp(4300), 0x11), Err(-ENOENT));
    assert_eq!(table.wake(child.id, 0, 4102), Ok(4301));
    assert_eq!(table.settle(child.id, 0, 4301), Settled::Answered);
    // Two numbers of one description adopted at once: the second finds it
    // bound and binds nothing.
    for (slot, waiter) in [(0, 4301), (1, 4302)] {
        assert_eq!(
            table.ring_adopt(child.id, slot, 0x12, &stamp(4300), waiter),
            Ok(4102)
        );
    }
    assert_eq!(table.adopt(child.id, 0, 9, 4102, 9).unwrap().2, Ok(()));
    assert_eq!(
        table.adopt(child.id, 1, 10, 4102, 9).unwrap().2,
        Err(-EEXIST)
    );
    assert_eq!(table.binding(&stamp(4300), 0x12), Ok((child.id, 9)));
    // A withdrawn adoption (deadline, exit) is never answered.
    table.withdraw(child.id, 0, 4301);
    table.withdraw(child.id, 1, 4302);
    assert_eq!(
        table.ring_adopt(child.id, 3, 0x13, &stamp(4300), 4303),
        Ok(4102)
    );
    table.withdraw(child.id, 3, 4303);
    assert_eq!(table.adopt(child.id, 3, 11, 4102, 9).err(), Some(-ENOENT));
    assert_eq!(table.binding(&stamp(4300), 0x13), Err(-ENOENT));
    assert_eq!(table.get_mut(child.id).unwrap().rings, 5);
}

#[test]
fn a_workspace_grant_activates_only_the_exact_full_pid_namespace_and_generation() {
    use abi::errno::{EAGAIN, EPERM, ESTALE, ETIMEDOUT};
    use workspace_lease::{Grant, Lease, ever_attached, live_generation};

    let grant = Grant::reserve(4103, 18, 4096, 7, 10).unwrap();
    let mut lease = Lease::new();
    assert_eq!(lease.available(4103, 18, None, 10), Err(-EAGAIN));
    lease.grant = Some(grant);
    assert_eq!(
        lease.available(4103, 18, Some(grant.identity), 16),
        Ok(grant.identity)
    );
    assert_eq!(lease.available(8199, 18, None, 10), Err(-EPERM));
    assert_eq!(lease.available(4103, 19, None, 10), Err(-EPERM));
    assert_eq!(lease.available(4103, 18, None, 17), Err(-ETIMEDOUT));
    let next = Grant::reserve(4103, 18, 4096, 7, 20).unwrap();
    lease.clear();
    lease.grant = Some(next);
    assert_eq!(lease.activate(grant.identity), Err(-ESTALE));
    assert_eq!(live_generation(), 0);
    lease.activate(next.identity).unwrap();
    assert_eq!(live_generation(), next.identity.generation);
    assert!(lease.attached().is_some());
    lease.clear();
    assert_eq!(live_generation(), 0);
    assert!(ever_attached());
}

/// 12-31: a program that gave up rights and went on in the same image got no
/// connection any more, so its names were looked up in the boot image: `/home`
/// was there and empty.
#[test]
fn a_group_that_gives_up_rights_goes_on_with_another_connection() {
    // The credentials of these stamps stand for what their group gave up.
    let gave_up = |then: &u32, now: &u32| then & !now == 0;
    let mut table = Table::new();
    let all = Stamp {
        creds: 0,
        ..stamp(4201)
    };
    let less = Stamp { creds: 0b10, ..all };
    let first = table.open(all, pages(1)).unwrap();
    assert_eq!(table.own_since(&all, gave_up), Ok(Some(first.id)));
    // The first answers it no more, and it may open the next.
    assert_eq!(table.admit(first.id, &less).err(), Some(-ESTALE));
    assert_eq!(table.own(&less), Err(-ESTALE));
    assert_eq!(table.own_since(&less, gave_up), Ok(None));
    let second = table.open(less, pages(2)).unwrap();
    assert!(second.created && second.id != first.id);
    assert_eq!(table.own_since(&less, gave_up), Ok(Some(second.id)));
    assert!(table.admit(second.id, &less).is_ok());
    // The server collects the first, whose window is its own to unmap.
    let mut events = [EventV1::default(); MAX_EVENTS];
    let (_, ended) = table.poll(all.server, &mut events);
    let ended: Vec<_> = ended.iter().map(|entry| entry.id).collect();
    assert_eq!(ended, [first.id]);
    // Nothing given up comes back, and nothing else may have changed.
    let more = Stamp {
        creds: 0b110,
        ..less
    };
    for other in [
        all,
        Stamp {
            creds: 0b100,
            ..less
        },
        Stamp { root: 1, ..more },
        Stamp { epoch: 1, ..more },
        Stamp { scope: 1, ..more },
        Stamp { server: 1, ..more },
    ] {
        assert_eq!(table.own_since(&other, gave_up), Err(-ESTALE), "{other:?}");
    }
    assert_eq!(table.own_since(&more, gave_up), Ok(None));
    // Another group has none of it.
    let elsewhere = Stamp {
        creds: 0b110,
        ..stamp(4202)
    };
    assert_eq!(table.own_since(&elsewhere, gave_up), Ok(None));
}

#[test]
fn only_an_equal_stamp_is_admitted_and_a_changed_identity_ends_the_connection() {
    let mut table = Table::<u32, u32>::new();
    let a = table.connect(stamp(4200), 0x10, 1, pages(1)).unwrap();
    assert!(table.admit(a.id, &stamp(4200)).is_ok());
    // A fork child is another group: it is not the connection's peer.
    assert_eq!(table.admit(a.id, &stamp(4300)).err(), Some(-EPERM));
    // The same group after an image replacement, with other credentials,
    // in another workspace generation or with another server.
    let changes: [fn(&mut Stamp<u32>); 5] = [
        |s: &mut Stamp<u32>| s.epoch += 1,
        |s: &mut Stamp<u32>| s.root += 0x1000,
        |s: &mut Stamp<u32>| s.creds += 1,
        |s: &mut Stamp<u32>| s.scope += 1,
        |s: &mut Stamp<u32>| s.server += 1,
    ];
    for change in changes {
        let mut other = stamp(4200);
        change(&mut other);
        assert_eq!(table.admit(a.id, &other).err(), Some(-ESTALE));
    }
    // An open of the group with a changed identity ends the old connection
    // and starts another; the old id is reported once as revoked.
    let mut exec = stamp(4200);
    exec.epoch = 1;
    let b = table.connect(exec, 0x20, 5, pages(2)).unwrap();
    assert!(b.created && b.id != a.id);
    assert_eq!(table.admit(a.id, &stamp(4200)).err(), Some(-ENOENT));
    assert_eq!(table.binding(&exec, 0x10), Err(-ENOENT));
    assert_eq!(table.binding(&stamp(4200), 0x10), Err(-ESTALE));
    let (events, ended) = poll(&mut table, 4102, 8);
    assert_eq!(events.len(), 1);
    assert_eq!(
        (events[0].kind, events[0].connection),
        (EVENT_REVOKED_V1, a.id)
    );
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].pages, 1);
    assert!(poll(&mut table, 4102, 8).0.is_empty());
}

#[test]
fn a_revoked_connection_is_retained_until_its_client_mapping_finishes() {
    let mut table = Table::<u32, u32>::new();
    let caller = stamp(4200);
    let connection = table.open(caller, pages(1)).unwrap();
    assert_eq!(
        table.begin_client_mapping(connection.id, &caller, |pages| *pages),
        Ok(Some(1))
    );
    table.revoke_leader(caller.leader);
    let mut events = [Default::default(); 1];
    let (count, ended) = table.poll(caller.server, &mut events);
    assert_eq!(count, 0);
    assert!(ended.is_empty());
    assert_eq!(
        table.finish_client_mapping(connection.id, Err(-EINVAL)),
        Err(-EINVAL)
    );
    let (count, ended) = table.poll(caller.server, &mut events);
    assert_eq!(count, 1);
    assert_eq!(ended[0].id, connection.id);
    assert_eq!(events[0].kind, EVENT_REVOKED_V1);
}

#[test]
fn a_ring_names_a_bound_reference_of_a_mapped_connection_and_wakes_its_ringer_once() {
    let mut table = Table::<u32, u32>::new();
    let a = table.connect(stamp(4200), 0x10, 1, pages(1)).unwrap();
    // Not mapped in the client yet, and no thread is mapping it.
    assert!(!table.get_mut(a.id).unwrap().mapping);
    assert_eq!(
        table.ring(a.id, 0, 1, OP_PREAD_V1, &stamp(4200), 4201),
        Err(-ENOENT)
    );
    let caller = stamp(4200);
    assert_eq!(
        table.begin_client_mapping(a.id, &caller, |pages| *pages),
        Ok(Some(1))
    );
    assert_eq!(
        table.begin_client_mapping(a.id, &caller, |pages| *pages),
        Err(-EAGAIN)
    );
    assert_eq!(
        table.finish_client_mapping(a.id, Err(-EINVAL)),
        Err(-EINVAL)
    );
    assert_eq!(
        table.begin_client_mapping(a.id, &caller, |pages| *pages),
        Ok(Some(1))
    );
    assert_eq!(table.finish_client_mapping(a.id, Ok(0x3_5000_0000)), Ok(()));
    assert_eq!(
        table.begin_client_mapping(a.id, &caller, |pages| *pages),
        Ok(None)
    );
    // A reference the server never bound on it.
    assert_eq!(
        table.ring(a.id, 0, 2, OP_PREAD_V1, &stamp(4200), 4201),
        Err(-ENOENT)
    );
    // Another group's ring; a slot the connection does not have.
    assert_eq!(
        table.ring(a.id, 0, 1, OP_PREAD_V1, &stamp(4300), 4300),
        Err(-EPERM)
    );
    assert_eq!(
        table.ring(a.id, RING_SLOTS_V1, 1, OP_PREAD_V1, &stamp(4200), 4201),
        Err(-EINVAL)
    );
    assert!(table.ringable(a.id, 1, &stamp(4200)).is_ok());
    assert_eq!(table.ringable(a.id, 2, &stamp(4200)).err(), Some(-ENOENT));
    assert_eq!(
        table.ring(a.id, 0, 1, OP_PREAD_V1, &stamp(4200), 4201),
        Ok(4102)
    );
    let (events, _) = poll(&mut table, 4102, 8);
    assert_eq!(events.len(), 1);
    assert_eq!(
        (
            events[0].kind,
            events[0].connection,
            events[0].reference,
            events[0].operation,
            events[0].slot
        ),
        (EVENT_RUNG_V1, a.id, 1, OP_PREAD_V1, 0)
    );
    // Rung once, reported once. Its thread waits until the server answers:
    // the slot takes no other ring meanwhile.
    assert!(poll(&mut table, 4102, 8).0.is_empty());
    assert_eq!(
        table.ring(a.id, 0, 1, OP_PREAD_V1, &stamp(4200), 4205),
        Err(-EAGAIN)
    );
    assert_eq!(table.wake(a.id, 0, 4102), Ok(4201));
    assert_eq!(table.settle(a.id, 0, 4201), Settled::Answered);
    assert_eq!(
        table.ring(a.id, 0, 1, OP_PREAD_V1, &stamp(4200), 4205),
        Ok(4102)
    );
    // Another server neither sees nor answers it.
    assert!(poll(&mut table, 4999, 8).0.is_empty());
    assert_eq!(table.wake(a.id, 0, 4999), Err(-EPERM));
    assert_eq!(table.wake(a.id, 0, 4102), Ok(4205));
    assert_eq!(table.wake(a.id, 0, 4102), Ok(0));
    assert_eq!(table.wake(a.id, RING_SLOTS_V1, 4102), Err(-EINVAL));
    assert_eq!(table.get_mut(a.id).unwrap().rings, 2);
}

/// A ring's thread waits for the server's answer: only its own server's
/// answer to its own slot ends the wait, once; a withdrawn ring (deadline,
/// exit) is never served; an ended connection ends the wait.
#[test]
fn a_ring_waits_for_its_servers_answer_and_a_withdrawn_ring_is_never_served() {
    let mut table = Table::<u32, u32>::new();
    let a = table.connect(stamp(4200), 0x10, 1, pages(1)).unwrap();
    table.get_mut(a.id).unwrap().client_window = 0x3_5000_0000;
    assert_eq!(
        table.ring(a.id, 0, 1, OP_PREAD_V1, &stamp(4200), 4201),
        Ok(4102)
    );
    assert_eq!(table.settle(a.id, 0, 4201), Settled::Waiting);
    assert_eq!(poll(&mut table, 4102, MAX_EVENTS).0.len(), 1);
    // Not the waiter, not its slot, not its connection.
    assert_eq!(table.settle(a.id, 0, 4202), Settled::Ended);
    assert_eq!(table.settle(a.id, 1, 4201), Settled::Ended);
    assert_eq!(table.settle(a.id + 1, 0, 4201), Settled::Ended);
    assert_eq!(table.settle(a.id, RING_SLOTS_V1, 4201), Settled::Ended);
    assert_eq!(table.settle(a.id, 0, 0), Settled::Ended);
    assert_eq!(table.wake(a.id, 0, 4999), Err(-EPERM));
    assert_eq!(table.settle(a.id, 0, 4201), Settled::Waiting);
    assert_eq!(table.wake(a.id, 0, 4102), Ok(4201));
    // A second answer to the same ring wakes nobody.
    assert_eq!(table.wake(a.id, 0, 4102), Ok(0));
    assert_eq!(table.settle(a.id, 0, 4201), Settled::Answered);
    // The answer ended the wait once; the slot is free.
    assert_eq!(table.settle(a.id, 0, 4201), Settled::Ended);
    assert_eq!(table.wake(a.id, 0, 4102), Ok(0));
    // A ring withdrawn before the server took it is never reported; only
    // its own waiter withdraws it.
    assert_eq!(
        table.ring(a.id, 1, 1, OP_STAT_V1, &stamp(4200), 4202),
        Ok(4102)
    );
    table.withdraw(a.id, 1, 4203);
    assert_eq!(table.settle(a.id, 1, 4202), Settled::Waiting);
    table.withdraw(a.id, 1, 4202);
    assert!(poll(&mut table, 4102, MAX_EVENTS).0.is_empty());
    assert_eq!(table.wake(a.id, 1, 4102), Ok(0));
    assert_eq!(table.settle(a.id, 1, 4202), Settled::Ended);
    // A wait outlives the server's take: withdrawing then frees the slot,
    // and the late answer wakes nobody.
    assert_eq!(
        table.ring(a.id, 1, 1, OP_STAT_V1, &stamp(4200), 4203),
        Ok(4102)
    );
    assert_eq!(poll(&mut table, 4102, MAX_EVENTS).0.len(), 1);
    table.withdraw(a.id, 1, 4203);
    assert_eq!(table.wake(a.id, 1, 4102), Ok(0));
    assert_eq!(
        table.ring(a.id, 1, 1, OP_STAT_V1, &stamp(4200), 4204),
        Ok(4102)
    );
    // The connection ends (the leader's exec or exit): the wait ends.
    assert_eq!(table.revoke_leader(4200), 1);
    assert_eq!(table.settle(a.id, 1, 4204), Settled::Ended);
    assert_eq!(table.wake(a.id, 1, 4102), Err(-ENOENT));
}

/// Several threads of a group each ring their own slot: every slot keeps its
/// own reference, operation and waiter, and the server sees each once.
#[test]
fn each_slot_keeps_its_own_ring_and_waiter() {
    let mut table = Table::<u32, u32>::new();
    let a = table.connect(stamp(4200), 0x10, 1, pages(1)).unwrap();
    table.connect(stamp(4200), 0x11, 2, || panic!()).unwrap();
    table.get_mut(a.id).unwrap().client_window = 0x3_5000_0000;
    let ops = [OP_PREAD_V1, OP_WRITE_V1, OP_STAT_V1, OP_PREAD_V1];
    for slot in 0..RING_SLOTS_V1 {
        let reference = 1 + (slot as u64 % 2);
        assert_eq!(
            table.ring(
                a.id,
                slot,
                reference,
                ops[slot],
                &stamp(4200),
                4300 + slot as u32
            ),
            Ok(4102)
        );
    }
    // A capacity smaller than the rung slots keeps the rest for the next poll.
    let (first, _) = poll(&mut table, 4102, 3);
    let (rest, _) = poll(&mut table, 4102, MAX_EVENTS);
    assert_eq!((first.len(), rest.len()), (3, 1));
    for (slot, event) in first.iter().chain(rest.iter()).enumerate() {
        assert_eq!(
            (event.reference, event.operation, event.slot),
            (1 + (slot as u64 % 2), ops[slot], slot as u64)
        );
    }
    for slot in (0..RING_SLOTS_V1).rev() {
        assert_eq!(table.wake(a.id, slot, 4102), Ok(4300 + slot as u32));
    }
}

#[test]
fn connections_and_bindings_are_bounded_and_ended_ones_are_collected() {
    let mut table = Table::<u32, u32>::new();
    for n in 0..MAX_CONNECTIONS_V1 as u32 {
        table.connect(stamp(5000 + n), 0x10, 1, pages(n)).unwrap();
    }
    assert_eq!(
        table
            .connect(stamp(9000), 0x10, 1, || panic!("no pages beyond the limit"))
            .err(),
        Some(-ENOSPC)
    );
    // Ending a connection frees its slot once the server collected it.
    assert_eq!(table.revoke_ids(&[1]), 1);
    assert_eq!(table.revoke_ids(&[1]), 0);
    assert!(table.connect(stamp(9000), 0x10, 1, pages(99)).is_err());
    let (events, ended) = poll(&mut table, 4102, 1);
    assert_eq!((events.len(), ended.len()), (1, 1));
    assert!(table.connect(stamp(9000), 0x10, 1, pages(99)).is_ok());
    let mut one = Table::<u32, u32>::new();
    one.connect(stamp(4200), 1, 1, pages(1)).unwrap();
    for token in 2..=MAX_BINDINGS as u64 {
        one.connect(stamp(4200), token, token, || panic!()).unwrap();
    }
    assert_eq!(
        one.connect(stamp(4200), 0xffff_0000, 7, || panic!()).err(),
        Some(-ENOSPC)
    );
    let mut seen = Vec::new();
    one.revoke_peek(|id, s| seen.push((id, s.leader)));
    assert_eq!(seen, [(1, 4200)]);
    assert!(one.has_live(&stamp(4200)) && !one.has_live(&stamp(4201)));
}

/// Who may call, what each call checks first and what it does only after the
/// checks. The Kernel binary's own code is read: the host cannot run it.
#[test]
fn the_glue_checks_the_bound_server_descriptor_and_current_filter() {
    in_order(
        "proc/resident_connections.rs",
        "pub(crate) fn service(",
        &[
            "*pid != 0 && *pid == endpoint::server()",
            "wire::SERVICE_OP_RING_FIDO_FACTS_V1",
        ],
    );
    // The FIDO facts come from the grant record of the waiting thread of the
    // server's own unanswered ring.
    in_order(
        "proc/resident_connections.rs",
        "fn ring_fido_facts(",
        &[
            "TABLE.lock().ringing(id, slot, server)?",
            "fido_device::subject_facts(waiter)?",
            "io_copy::write_current(",
        ],
    );
    in_order(
        "proc/resident_connections.rs",
        "fn query(",
        &[
            "TASKS.require_unfiltered(pid)?",
            "caller_stamp(pid)?",
            "descriptor_binding(pid, fd, &caller, scope, kind)",
            "held(pid, fd, scope)?;",
            "open_own(&caller, scope, kind, maps)?",
        ],
    );
    in_order(
        "proc/resident_connections.rs",
        "fn held(",
        &["}) if file.scope == scope => Ok(file.token),"],
    );
    // An adopting query of a filtered caller opens and maps its connection
    // after the proof and its own possession, before the final admission.
    in_order(
        "proc/resident_connections.rs",
        "fn query_mapped(",
        &[
            "TASKS.check_filtered(pid, request)?;",
            "let token = held(pid, fd, scope)?;",
            "open_own(&caller, scope, kind, maps)?,",
            "map_own(id, &caller, origin, kind)?;",
            "TASKS.record_filtered(origin, request,",
            "connection_runtime::query_mapped(",
        ],
    );
    in_order(
        "proc/compat_connection_active.rs",
        "fn query_mapped<",
        &["table.admit(id, caller)?", "if entry.client_window == 0"],
    );
    in_order(
        "proc/compat_connection.rs",
        "pub fn begin_client_mapping",
        &["self.admit(id, caller)?"],
    );
    // The buffer is ready before the rung is recorded.
    in_order(
        "proc/resident_connections.rs",
        "fn ring(",
        &[
            "RingAdmissionV1::ring(op, fd, buffer, length as u64, name)",
            "TASKS.check_filtered(pid, request)?",
            "if op == wire::OP_ADOPT_V1 {",
            "let token = held(pid, fd, scope)?;",
            ".ring_adopt(id, slot, token, &caller, pid)?;",
            "descriptor_binding(pid, fd, &caller, scope, kind)?",
            "connection_runtime::prepare_transfer(",
            ".ring(id, slot, reference, op, &caller, pid)?",
        ],
    );
    // A sibling can install a filter after the early check: both rings are
    // recorded only under the filter's process-state lock.
    let resident = kernel_source("proc/resident_connections.rs");
    let ring = resident.split_once("fn ring(").unwrap().1;
    let ring = ring.split_once("\n}\n").unwrap().0;
    for publish in [
        ".ring_adopt(id, slot, token, &caller, pid)",
        ".ring(id, slot, reference, op, &caller, pid)",
    ] {
        let guarded = ring
            .split("TASKS.record_filtered(origin, request, || {")
            .skip(1)
            .filter_map(|body| body.split_once("})").map(|(record, _)| record))
            .filter(|record| record.contains(publish))
            .count();
        assert_eq!(guarded, 1, "{publish}");
        assert_eq!(ring.matches(publish).count(), 1, "{publish}");
    }
    in_order(
        "proc/call_filter_active.rs",
        "pub(crate) fn record_filtered<T>(",
        &[
            "self.lock()",
            "state.restriction.admit_operation(origin.pid, origin.root, request)?",
            "pin_proc_execution_address_identity_exact(origin)",
            "record()",
        ],
    );
    in_order(
        "proc/call_filter_active.rs",
        "fn admit_operation(",
        &[
            "self.require_live(pid)?;",
            "if !installed(pid) {",
            "!self.filters.proves_operation(operation.get()) && self.covered_ticket(root, request.ticket()).is_none()",
            "return Err(-EACCES);",
        ],
    );
    for invalid in [0, u64::MAX] {
        assert!(abi::compat_connection::RingAdmissionV1::adoption(invalid, 3).is_none());
    }
    // An input is copied only from outside the connection's own pages, and
    // only into the ringing slot's window.
    in_order(
        "proc/compat_connection_active.rs",
        "fn copy_input<",
        &[
            "length > wire::SLOT_DATA_BYTES_V1",
            "buffer < window_end && window < end",
            "io_copy::from_user_for_pid(pid, source, &mut *window)",
        ],
    );
    // The server's adoption binds only what the Kernel recorded.
    in_order(
        "proc/resident_connections.rs",
        "\nfn adopt(",
        &["workspace::live_generation()", "connection_runtime::adopt("],
    );
    in_order(
        "proc/compat_connection_active.rs",
        "pub(crate) fn adopt<",
        &[".adopt(id, slot, reference, server, live)?"],
    );
}

#[test]
fn exec_ends_and_fork_drops_the_client_side_of_a_connection() {
    in_order(
        "proc/task_resources.rs",
        "pub(crate) fn commit_after_selector<T>(",
        &[
            "let notification = apply(state, attachment);",
            "state.creds.after_exec();",
            "super::svc_redirect::SVC_REDIRECTS.clear(self.pid);",
            "super::resident_connections::note_exec(self.pid);",
            "if leader != self.pid",
            "super::resident_connections::note_exec(leader);",
            "credential_custody::publish(self.pid, state.creds);",
            "state.replace_proc_image(next_image)",
        ],
    );
    // The exec commit and the exit of a leader end the group's connections
    // at once, not at the server's next sweep.
    for signature in [
        "pub(crate) fn note_exec(pid: u32) {",
        "pub(crate) fn retire(pid: u32) {",
    ] {
        for table in ["TABLE", "FILES", "NETWORK"] {
            let ended = format!("{table}.lock().revoke_leader(pid)");
            in_order("proc/resident_connections.rs", signature, &[&ended]);
        }
    }
    in_order(
        "storage/workspace_runtime.rs",
        "pub(crate) fn retire_subject(pid: u32) {",
        &["connections::retire(pid);"],
    );
    in_order(
        "memory/shared_mapping_fork.rs",
        "pub(crate) fn into_maps(",
        &["SharedMappingOwnerV1::drop_fork_private(&mut self.maps.lock());"],
    );
    // The client window is fork-private.
    in_order(
        "proc/compat_connection_active.rs",
        "fn map_window",
        &["owner.fork_private = client;"],
    );
    for ended in [
        "stamp.server != server",
        "stamp.scope != generation",
        "epoch(stamp.leader) != stamp.epoch",
        "!endpoint::alive(stamp.leader)",
    ] {
        in_order(
            "proc/resident_connections.rs",
            "fn sweep(kind: Kind)",
            &[ended],
        );
    }
}

/// Kind Network: a group's own connection to NetworkOS, rung for itself, in a
/// table of its own.
#[test]
fn a_network_connection_is_rung_for_itself_by_its_own_group_only() {
    const NETWORKOS: u32 = 4;
    let net = |leader: u32| Stamp {
        leader,
        root: 0x5000_0000 + u64::from(leader) * 0x1000,
        epoch: 0,
        scope: 0x11,
        // (credentials, grant holder)
        creds: (1000u32, 0u32),
        server: NETWORKOS,
        image_build_origin: None,
    };
    let mut table = Table::<(u32, u32), u32>::starting_at(1 << 32);
    let a = table.open(net(4200), pages(2)).unwrap().id;
    // Not before the caller's window is mapped.
    assert_eq!(
        table.ring_connection(a, 0, 1, &net(4200), 4201),
        Err(-ENOENT)
    );
    table.get_mut(a).unwrap().client_window = 0x9000_0000;
    // Another group is never admitted on it; another grant holder or net
    // namespace of the same group is stale.
    assert_eq!(
        table.ring_connection(a, 0, 1, &net(4300), 4300),
        Err(-EPERM)
    );
    let (mut holder, mut namespace) = (net(4200), net(4200));
    holder.creds.1 = 4102;
    namespace.scope = 0x12;
    for other in [holder, namespace] {
        assert_eq!(table.ring_connection(a, 0, 1, &other, 4201), Err(-ESTALE));
    }
    // No slot past the last, no zero operation, no anonymous waiter.
    for (slot, operation, waiter) in [(RING_SLOTS_V1, 1, 4201), (0, 0, 4201), (0, 1, 0)] {
        assert_eq!(
            table.ring_connection(a, slot, operation, &net(4200), waiter),
            Err(-EINVAL)
        );
    }
    assert_eq!(
        table.ring_connection(a, 2, 1, &net(4200), 4201),
        Ok(NETWORKOS)
    );
    assert_eq!(
        table.ring_connection(a, 2, 1, &net(4200), 4202),
        Err(-EAGAIN)
    );
    // Only NetworkOS answers, once.
    assert_eq!(table.wake(a, 2, 4102), Err(-EPERM));
    assert_eq!(table.wake(a, 2, NETWORKOS), Ok(4201));
    assert_eq!(table.wake(a, 2, NETWORKOS), Ok(0));
}

#[test]
fn the_network_kind_admits_only_networkos_and_its_own_unfiltered_group() {
    // NetworkOS reaches its own side only: the workspace server's operations
    // are refused to it, and only the bound server reaches them.
    in_order(
        "proc/resident_connections.rs",
        "pub(crate) fn service(",
        &[
            "if pid == Some(crate::storage::NETWORKOS_PID) {",
            "return network_transport::service(",
            "endpoint::server()",
        ],
    );
    in_order(
        "ipc/network_transport.rs",
        "pub(crate) fn service<",
        &["wire::SERVICE_OP_POLL_V1 | wire::SERVICE_OP_ADOPT_V1 => Err(-abi::errno::EPERM),"],
    );
    // The open: the filter, the network authority, then the caller's stamp.
    in_order(
        "proc/resident_connections.rs",
        "fn open_network(",
        &[
            "judged(pid)?;",
            "network_authority(pid)",
            "network_stamp(pid)?",
            "network_transport::open_client(",
        ],
    );
    in_order(
        "proc/resident_connections.rs",
        "fn judged(",
        &["call_filter_active::admit_call(pid, &wire::NETWORK_LINUX_CALLS_V1, None)"],
    );
    assert!(
        abi::compat_connection::NETWORK_LINUX_CALLS_V1
            .iter()
            .all(|&nr| abi::linux_seccomp::ticketed_linux_call_v1(nr as usize))
    );
    // The authority: the holder, exactly one NET slot of NetworkOS's own pages
    // authenticated by every capability, and a confined caller's own net
    // namespace.
    in_order(
        "proc/resident_connections.rs",
        "fn network_authority(",
        &[
            "let delegated = grant_holder(pid)?;",
            "socket_lending::authorize_slot(holder, crate::storage::NETWORKOS_PID, first, fallback)?",
            "if delegated.is_some() && crate::namespace::binding(pid).is_none_or(|task| task.net != namespace) {",
        ],
    );
    in_order(
        "ipc/socket_lending.rs",
        "pub(crate) fn authorize_slot(",
        &[
            "crate::cap::table::snapshot_owned_v1(",
            "crate::cap::shared_page_identity::exact_subset(",
            "crate::cap::verify",
        ],
    );
    in_order(
        "proc/resident_connections.rs",
        "fn grant_holder(",
        &[
            "if !credential_custody::changed(pid) { return Ok(None); }",
            "let states = TASKS.lock();",
            "state.grants.browser_net.holder(",
            "|grant| state.permits(grant)",
        ],
    );
    in_order(
        "proc/resident_connections.rs",
        "fn network_stamp(",
        &[
            "let holder = grant_holder(pid)?.unwrap_or(0);",
            "let (leader, Subject { creds, .. }) = subject(pid)?;",
            "NetworkIdentity { creds, holder }",
        ],
    );
    // A ring is checked first and again with its record under the filter's
    // process-state lock, after the caller's wait is registered.
    in_order(
        "proc/resident_connections.rs",
        "fn ring_network(",
        &[
            "wire::network_ring_v1(slot, operation)",
            "judged(pid)?;",
            "network_stamp(pid)?",
            "submit_ring(origin, (id, slot), caller.server, ||",
            "network_record(origin, judged, ||",
            "socket_lending::record_ring(",
        ],
    );
    in_order(
        "proc/resident_connections.rs",
        "fn network_record(",
        &["None => TASKS.record_filtered(origin, UNFILTERED_ONLY, record),"],
    );
    // The output is prepared before any event is taken and released before
    // this thread unmaps a window of the same space.
    in_order(
        "ipc/network_transport.rs",
        "fn poll_network<",
        &[
            "let output = prepare_service_output(out,",
            "socket_lending::poll_events(",
            "output.copy_prefix(",
            "unmap(server, entry.server_window);",
        ],
    );
    in_order(
        "ipc/network_transport.rs",
        "fn sweep_network<",
        &["epoch(stamp.leader) != stamp.epoch"],
    );
}

/// A workspace group's only writable path is its own workspace connection: it
/// cannot open a files connection, and the Kernel refuses any change of a name
/// it reaches by the ordinary call (`EROFS`).
#[test]
fn the_kernel_projects_no_call_and_a_workspace_group_writes_only_on_its_connection() {
    in_order(
        "proc/resident_call.rs",
        "pub(crate) fn dispatch(",
        &[
            "let (pid, nr) = call.into_parts();",
            "credential_custody::route(pid, nr, tf)",
            "matches!(route, Route::PrivateMount | Route::Initial)",
            "workspace_runtime::ever_attached()",
            "workspace_runtime::workspace_refusal(pid, nr, tf.x(2))",
            "tf.set_x(0, errno as u64); return true;",
            "credential_custody::unmounted(pid, nr, tf)",
            "handle_syscall(tf, nr, pid)",
        ],
    );
    in_order(
        "storage/workspace_runtime.rs",
        "pub(crate) fn workspace_refusal(",
        &[
            "let scope = process_workspace_scope(pid)?;",
            "wire::direct_refusal_v1(nr as u64, flags, stale(pid, scope))",
        ],
    );
    for nr in 0..=512 {
        let stale = abi::linux_workspace::direct_refusal_v1(nr, 0, true);
        assert_eq!(
            stale,
            (!matches!(nr, 93 | 94 | 260)).then_some(-abi::errno::ESTALE)
        );
        for flags in [0, 1, 2, 0o100, 0o1000, 0o20000000, 0o2000000] {
            let changes = matches!(nr, 33..=42 | 45 | 47 | 53..=55 | 88 | 276)
                || nr == 56 && flags & (3 | 0o100 | 0o1000 | 0o20000000) != 0;
            assert_eq!(
                abi::linux_workspace::direct_refusal_v1(nr, flags, false),
                changes.then_some(-abi::errno::EROFS)
            );
        }
    }
    // A files connection never grants a workspace caller a shared route.
    in_order(
        "proc/resident_connections.rs",
        "fn files_admitted(pid: u32)",
        &[
            "|| workspace::process_workspace_scope(pid).is_some()",
            "return Err(-abi::errno::EPERM);",
        ],
    );
    in_order(
        "proc/resident_connections.rs",
        "fn caller_stamp(",
        &["Some(scope) => (scope, Kind::Workspace),"],
    );
}

#[test]
fn name_only_boot_handles_are_checked_before_data_or_mapping_effects() {
    in_order(
        "proc/descriptor_io.rs",
        "fn transfer_captured<T: Tables>(",
        &[
            "fds.get(fd).cloned()",
            "if !permitted || entry.name_only() { return Err(-abi::errno::EBADF);",
            "file.read(buf, count, offset)",
        ],
    );
    in_order(
        "proc/resident_descriptors.rs",
        "fn capture_directory(",
        &[
            "if entry.name_only() { return Err(-abi::errno::EBADF);",
            "entry.directory()",
        ],
    );
    in_order(
        "storage/boot_open.rs",
        "fn pinned(",
        &[
            "fds.get(fd)",
            "if entry.name_only() { return Err(-abi::errno::EBADF);",
            "descriptions::pinned_file(&entry.kind)",
        ],
    );
    in_order(
        "memory/descriptor_mapping.rs",
        "fn map_fixed(",
        &[
            "let entry = held(fd)",
            "if entry.name_only() { return Err(check(Site::AdapterFd, EBADF));",
            "map_boot_file(",
        ],
    );
}

#[test]
fn name_only_file_offers_keep_their_restriction_through_binding_and_mapping() {
    use file_offers::{FileOffer, FileOffers, OfferDomain};
    let offers = sync::Mutex::new(FileOffers::new());
    let row = FileOffer {
        connection: 2,
        reference: 3,
        token: 4,
        inode: 5,
        flags: abi::boot_view::O_PATH | abi::boot_view::O_NOFOLLOW,
    };
    for domain in [OfferDomain::Files, OfferDomain::Workspace] {
        offers.lock().issue(row, domain, 9, || Ok(())).unwrap();
        let claim = FileOffers::claim(&offers, 2, 3, 9, || Ok(())).unwrap();
        assert_eq!(claim.offer().flags, row.flags);
        drop(claim);
        assert_eq!(offers.lock().take_returned(domain, 9), Some(row.token));
    }
    in_order(
        "proc/resident_connections.rs",
        "fn bind_file(",
        &[
            "claim_file(kind, &caller, scope, id, reference)?",
            "const KEPT: u32 =",
            "abi::boot_view::O_PATH",
            "issued.flags & KEPT | cloexec",
        ],
    );
    in_order(
        "proc/resident_connections.rs",
        "fn map_shared(",
        &[
            "if file.scope != scope { return Err(-abi::errno::ESTALE);",
            "if entry.name_only() { return Err(-abi::errno::EBADF);",
            "let access = entry.flags & abi::linux_descriptor::ACCESS;",
            "file_window::lend(",
        ],
    );
}

/// The Kernel lends a shared backing's pages only to a holder of a workspace
/// description of the file the bound server made the backing for, in the
/// caller's live workspace and within the description's access mode.
#[test]
fn a_shared_mapping_lends_only_its_files_pages_to_a_holder_of_its_description() {
    in_order(
        "proc/resident_connections.rs",
        "fn map_shared(",
        &[
            "Some(scope) => workspace_live(pid, scope).map(|()| scope)?,",
            "None => files_admitted(pid)?,",
            "let FdKind::Workspace { file } = &entry.kind else {",
            "if file.scope != scope { return Err(-abi::errno::ESTALE);",
            "if access == 1 || prot & PROT_WRITE != 0 && access == 0 { return Err(-abi::errno::EACCES);",
            "file_window::lend(",
        ],
    );
    in_order(
        "memory/file_window.rs",
        "pub(crate) fn lend(",
        &[
            ".filter(|inode| *inode != 0)",
            "let object = backing()?;",
            "object.lock().scope() != Some(scope)",
            "object.lock().retain_lending(inode)?;",
        ],
    );
    in_order(
        "memory/shared_object.rs",
        "fn retain_lending(",
        &[
            "backing.inode != inode || !backing.admits_aliases",
            "Ok(backing.aliases.clone())",
        ],
    );
}

/// Stage 5b-5 (`SERVICE_OP_RING_FIDO_FACTS_V1`): the server learns which
/// thread waits on a ring only for a ring it has not answered yet, on its own
/// connection. Another connection, an answered or withdrawn ring, another
/// server and a slot out of range name no thread.
#[test]
fn only_a_rings_own_server_learns_its_waiting_thread_before_answering() {
    let mut table = Table::<u32, u32>::new();
    let a = table.connect(stamp(4200), 0x10, 1, pages(1)).unwrap();
    let b = table.connect(stamp(4300), 0x20, 2, pages(2)).unwrap();
    table.get_mut(a.id).unwrap().client_window = 0x3_5000_0000;
    assert_eq!(table.ringing(a.id, 0, 4102), Err(-ENOENT));
    assert_eq!(
        table.ring(a.id, 0, 1, OP_PREAD_V1, &stamp(4200), 4201),
        Ok(4102)
    );
    assert_eq!(table.ringing(a.id, 0, 4102), Ok(4201));
    assert_eq!(table.ringing(b.id, 0, 4102), Err(-ENOENT));
    assert_eq!(table.ringing(a.id, 1, 4102), Err(-ENOENT));
    assert_eq!(table.ringing(a.id, 0, 4999), Err(-EPERM));
    assert_eq!(table.ringing(a.id, RING_SLOTS_V1, 4102), Err(-EINVAL));
    assert_eq!(table.ringing(a.id + b.id + 1000, 0, 4102), Err(-ENOENT));
    // Answered: its thread is no longer named.
    assert_eq!(table.wake(a.id, 0, 4102), Ok(4201));
    assert_eq!(table.ringing(a.id, 0, 4102), Err(-ENOENT));
    assert_eq!(table.settle(a.id, 0, 4201), Settled::Answered);
    // Withdrawn (its deadline, its exit): no thread either.
    assert_eq!(
        table.ring(a.id, 0, 1, OP_PREAD_V1, &stamp(4200), 4205),
        Ok(4102)
    );
    assert_eq!(table.ringing(a.id, 0, 4102), Ok(4205));
    table.withdraw(a.id, 0, 4205);
    assert_eq!(table.ringing(a.id, 0, 4102), Err(-ENOENT));
    // An ended connection names none.
    assert_eq!(
        table.ring(a.id, 0, 1, OP_PREAD_V1, &stamp(4200), 4206),
        Ok(4102)
    );
    table.revoke_leader(4200);
    assert_eq!(table.ringing(a.id, 0, 4102), Err(-ENOENT));
}

#[allow(dead_code)]
#[path = "../src/ipc/bell.rs"]
mod bell;

/// A socket NetworkOS issued on a network connection is bound once by its own
/// group to the waiting end of a bell whose other end the Kernel holds.
#[test]
fn a_socket_is_issued_by_networkos_bound_once_by_its_group_and_rung_by_the_kernel() {
    const NETWORKOS: u32 = 4;
    let net = Stamp {
        leader: 4200,
        root: 0x5000_0000,
        epoch: 0,
        scope: 0,
        creds: (1000u32, 0u32),
        server: NETWORKOS,
        image_build_origin: None,
    };
    let mut table = Table::<(u32, u32), Vec<u32>>::starting_at(1 << 32);
    let a = table.open(net, || Ok((Vec::new(), 0x7000_0000))).unwrap();
    // Only NetworkOS changes what it issued, on a live connection.
    assert_eq!(table.served_mut(a.id, 4102).err(), Some(-EPERM));
    table.served_mut(a.id, NETWORKOS).unwrap().pages.push(7);
    assert_eq!(table.get(a.id).unwrap().pages, [7]);
    assert_eq!(table.served_mut(a.id + 1, NETWORKOS).err(), Some(-ENOENT));
    table.revoke_leader(4200);
    assert_eq!(table.served_mut(a.id, NETWORKOS).err(), Some(-ENOENT));

    // A ring before the descriptor exists finds no peer: it is kept. A ring
    // may carry the socket's readiness levels, which the group's end reports
    // from then on; a plain ring keeps the levels set before.
    let (kernel, group) = (bell::End::Second, bell::End::First);
    let mut socket = bell::Bell::new();
    socket.retain(kernel);
    assert_eq!(socket.ring(kernel), Err(bell::PeerGone));
    socket.retain(group);
    let out = abi::compat_connection::LEVEL_OUT_V1;
    let both = out | abi::compat_connection::LEVEL_IN_V1;
    assert!(socket.ring_levels(kernel, Some(out)).is_ok());
    assert_eq!(
        socket.readiness(group).poll_bits(),
        abi::poll_arm::READY_WRITE_V1
    );
    assert!(socket.ring_levels(kernel, Some(both)).is_ok());
    assert!(socket.ring(kernel).is_ok());
    assert_eq!(socket.readiness(group).levels, Some(both));
    assert_eq!(socket.readiness(kernel).levels, None);
    // Levels are one word NetworkOS sets: only known bits, with the flag.
    use abi::compat_connection::{SOCKET_LEVELS_V1, socket_levels_v1};
    assert_eq!(socket_levels_v1(0), Some(None));
    assert_eq!(
        socket_levels_v1(SOCKET_LEVELS_V1 | u64::from(both)),
        Some(Some(both))
    );
    assert_eq!(socket_levels_v1(u64::from(both)), None);
    assert_eq!(socket_levels_v1(SOCKET_LEVELS_V1 | 0x40), None);

    in_order(
        "ipc/socket_lending.rs",
        "fn issue_socket<",
        &[
            "wire::socket_id_v1(sock).ok_or(-abi::errno::EINVAL)?",
            "table.served_mut(id, server)?",
            "return Err(-abi::errno::EEXIST);",
            "sockets.len() >= wire::MAX_SOCKETS_V1",
        ],
    );
    in_order(
        "ipc/socket_lending.rs",
        "fn ring_socket<",
        &[
            ".held_mut(id, server)?",
            "issued.rung = true;",
            ".ring_levels(KERNEL_END, levels)",
        ],
    );
    in_order(
        "proc/resident_connections.rs",
        "fn bind_socket(",
        &[
            "judged(pid)?;",
            "network_stamp(pid)?",
            "socket_lending::bind_socket(",
            "fds.alloc(FdEntry::fresh(FdKind::Bell { bell, end }, cloexec))",
        ],
    );
    in_order(
        "ipc/socket_lending.rs",
        "fn bind_socket<",
        &[
            ".admit(id, caller)?",
            "if issued.bell.is_some() {",
            "publish(bell.clone(), GROUP_END)",
            "bell.lock().ring_levels(KERNEL_END, levels)",
        ],
    );
}

/// Stage B4: a network connection that ended while a table holds one of its
/// bound sockets stays, ended, for its server to name until it may be
/// collected; another server cannot name it, and nothing ever admits it.
#[test]
fn an_ended_connection_is_kept_for_its_server_until_its_sockets_are_released() {
    const NETWORKOS: u32 = 4;
    let net = Stamp {
        leader: 4300,
        root: 0x5100_0000,
        epoch: 0,
        scope: 0,
        creds: (1000u32, 0u32),
        server: NETWORKOS,
        image_build_origin: None,
    };
    let mut table = Table::<(u32, u32), bool>::starting_at(1 << 32);
    // `pages` is "a table still holds a bound socket".
    let a = table.open(net, || Ok((true, 0x7000_0000))).unwrap();
    table.revoke_leader(4300);
    assert_eq!(table.served_mut(a.id, NETWORKOS).err(), Some(-ENOENT));
    assert_eq!(table.admit(a.id, &net).err(), Some(-ENOENT));
    assert!(table.held_mut(a.id, NETWORKOS).is_ok());
    assert_eq!(table.held_mut(a.id, 4102).err(), Some(-EPERM));
    assert_eq!(table.held_mut(a.id + 1, NETWORKOS).err(), Some(-ENOENT));
    let mut events = vec![EventV1::default(); 4];
    let (count, ended) = table.poll_where(NETWORKOS, &mut events, |entry| !entry.pages);
    assert_eq!((count, ended.len()), (0, 0));
    // A new connection of the same leader is opened meanwhile.
    let b = table
        .open(Stamp { epoch: 1, ..net }, || Ok((false, 0x7100_0000)))
        .unwrap();
    assert!(b.created && b.id != a.id);
    assert_eq!(table.entries_mut().count(), 2);
    // Released: reported once, then gone for good.
    table.held_mut(a.id, NETWORKOS).unwrap().pages = false;
    let (count, ended) = table.poll_where(NETWORKOS, &mut events, |entry| !entry.pages);
    assert_eq!((count, ended.len()), (1, 1));
    assert_eq!(
        (events[0].kind, events[0].connection),
        (EVENT_REVOKED_V1, a.id)
    );
    assert_eq!(table.held_mut(a.id, NETWORKOS).err(), Some(-ENOENT));
    let (count, _) = table.poll(NETWORKOS, &mut events);
    assert_eq!(count, 0);
    // The bell side: the group end is watched; its last release is noted.
    let (kernel, group) = (bell::End::Second, bell::End::First);
    bell::take_watched_release();
    let mut socket = bell::Bell::new();
    socket.retain(kernel);
    socket.watch(group);
    socket.register(kernel, NETWORKOS);
    socket.retain(group);
    socket.retain(group);
    assert!(socket.release(group).is_empty());
    assert!(!bell::take_watched_release());
    assert_eq!(socket.release(group), vec![NETWORKOS]);
    assert!(socket.readiness(kernel).hung_up);
    assert!(bell::take_watched_release());
    bell::note_watched_release();
    assert!(bell::take_watched_release());
}

/// The caller's possession is the Kernel's fact (the bell of a number of its
/// own table, found by the object); NetworkOS's answer only names the socket
/// the Kernel recorded; a socket ends when no table, message or wait holds
/// its bell; only an issuing record holds the Kernel's end.
#[test]
fn adoption_names_only_a_held_bell_and_a_socket_lives_while_a_table_holds_it() {
    in_order(
        "proc/resident_connections.rs",
        "fn adopt_socket(",
        &[
            ".filter(|slot| *slot < wire::RING_SLOTS_V1)",
            "judged(pid)?;",
            "return Err(-abi::errno::EPERM);",
            "network_stamp(pid)?",
            "held_bell(pid, fd)?",
            "return Err(-abi::errno::ENOTSOCK);",
            "submit_ring(origin, (id, slot), caller.server, ||",
            "network_record(origin, judged, ||",
            "socket_lending::record_adoption(",
        ],
    );
    in_order(
        "proc/resident_connections.rs",
        "fn held_bell(",
        &[
            "with_fds(pid, |fds| match fds.get(fd).map(|entry| &entry.kind)",
            "}) if *end == GROUP_END => Ok(Arc::clone(bell)),",
            "Some(_) => Err(-abi::errno::ENOTSOCK),",
            "None => Err(-abi::errno::EBADF),",
        ],
    );
    in_order(
        "ipc/socket_lending.rs",
        "fn record_adoption<",
        &[
            "issuer_of(table, bell).ok_or(-abi::errno::ENOTSOCK)?",
            "table.ring_connection(id, slot, wire::NETWORK_OP_ADOPT_V1, caller, pid)?",
            "entry.pages.adopting[slot] = Some(adopting);",
        ],
    );
    // An issuing record with that bell, never an adopted one.
    in_order(
        "ipc/socket_lending.rs",
        "fn issuer_of<",
        &["!issued.adopted && issued.bell.as_ref().is_some_and(|b| Arc::ptr_eq(b, bell))"],
    );
    // An RPC ring of the slot forgets an adoption recorded there before.
    in_order(
        "ipc/socket_lending.rs",
        "fn record_ring<",
        &[
            "table.ring_connection(id, slot, operation, caller, pid)?;",
            "pages.adopting[slot] = None;",
        ],
    );
    // NetworkOS reads and answers the pending adoption only while its ring
    // waits; the name shares the issuing record's bell.
    in_order(
        "ipc/socket_lending.rs",
        "fn pending_adoption<",
        &["table.ringing(id, slot, server)?;", ".adopting"],
    );
    in_order(
        "ipc/socket_lending.rs",
        "fn adopt_socket_answer<",
        &[
            "table.ringing(id, slot, server)?;",
            ".and_then(Option::take)",
            "wire::socket_id_v1(sock).ok_or(-abi::errno::EINVAL)?",
            "if issuer_of(&mut table, &adopting.bell).is_none() {",
            "return Err(-abi::errno::ESTALE);",
            "Err(-abi::errno::EEXIST)",
            "sockets.len() >= wire::MAX_SOCKETS_V1",
            "bell: Some(adopting.bell),",
            "adopted: true,",
        ],
    );
    // The binding watches the group end; a socket ends with its last holder,
    // before the ended connection is taken.
    in_order(
        "ipc/socket_lending.rs",
        "fn bind_socket<",
        &["socket.watch(GROUP_END);", "issued.installed = true;"],
    );
    for fact in [
        ".filter(|issued| issued.installed)",
        "bell.lock().readiness(KERNEL_END).hung_up",
        "strong <= records",
    ] {
        in_order("ipc/socket_lending.rs", "fn released_sockets<", &[fact]);
    }
    in_order(
        "ipc/socket_lending.rs",
        "fn poll_events<",
        &["released_sockets(", "table.poll_where("],
    );
    in_order(
        "ipc/socket_lending.rs",
        "fn retire_socket<",
        &[
            ".held_mut(id, server)?",
            "if !retired.adopted { release_bells(retired.bell, wake);",
        ],
    );
}

// Host adapters keep the execution identity stable. The pending request
// table, admission, exact withdrawal and collection are the kernel's.
mod proc {
    pub use abi::proc::{PID_SLOT_COUNT_V1 as MAX_ENVS, pid_slot_v1 as pid_index};
}

mod sched {
    pub mod config {
        pub fn begin_runtime_generation_operation(pid: u32) -> Option<()> {
            abi::proc::is_dynamic_pid_v1(pid).then_some(())
        }
    }
    pub mod waitset {
        pub fn signal_and_publish(_: u32) {}
    }
}

mod memory {
    pub mod mapping_lease {
        pub fn execution_address_identity_for_pid(pid: u32) -> Option<(u64, u64)> {
            Some((0x4000, u64::from(pid)))
        }
    }
}

mod execution_address_identity {
    pub type PinnedProcRootGenerationV1 = u64;

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub struct ProcExecutionAddressIdentityV1 {
        pub pid: u32,
        pub root: u64,
    }

    pub fn proc_execution_address_identity_for_pid(
        pid: u32,
    ) -> Option<ProcExecutionAddressIdentityV1> {
        Some(ProcExecutionAddressIdentityV1 { pid, root: 0x4000 })
    }

    pub struct Pin(ProcExecutionAddressIdentityV1);
    pub fn pin_proc_execution_address_identity_exact(
        id: ProcExecutionAddressIdentityV1,
    ) -> Option<Pin> {
        Some(Pin(id))
    }
    impl Pin {
        pub fn root(&self) -> u64 {
            self.0.root
        }
        pub fn revalidate(&self) -> bool {
            proc_execution_address_identity_for_pid(self.0.pid) == Some(self.0)
        }
        pub fn root_generation_for_scope_exact(&self) -> Result<u64, ()> {
            Ok(u64::from(self.0.pid))
        }
    }
}

#[path = "../src/proc/ring_request.rs"]
mod ring_request;

#[test]
fn thread_exit_withdraws_only_its_own_ring_before_pid_slot_reuse() {
    use execution_address_identity::proc_execution_address_identity_for_pid as identity;
    use ring_request::{collect, submit_ring, withdraw};

    let old = 4201;
    let next = old + abi::proc::PID_SLOT_COUNT_V1 as u32;
    assert_eq!(proc::pid_index(old), proc::pid_index(next));
    let submit = |pid| submit_ring(identity(pid).unwrap(), (7, 1), 4102, || Ok(()));
    submit(old).unwrap();
    // A new generation cannot cancel an earlier execution's request.
    withdraw(next, |_, _, _| panic!());
    assert_eq!(submit(next), Err(-abi::errno::EBUSY));
    withdraw(old, |id, slot, pid| {
        assert_eq!((id, slot, pid), (7, 1, old))
    });
    submit(next).unwrap();
    // A repeated withdrawal cannot consume the successor's answer.
    withdraw(old, |_, _, _| panic!());
    assert_eq!(
        collect(
            next,
            false,
            |id, slot, pid| {
                assert_eq!((id, slot, pid), (7, 1, next));
                Settled::Answered
            },
            |_, _| panic!(),
            |_, _, _| panic!(),
        ),
        Ok(true)
    );
}
