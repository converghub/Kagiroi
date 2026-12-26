use super::*;
use crate::cap::protected_input::BoundReader;
use crate::sync::Mutex;
use alloc::format;

pub(super) static TEST_LOCK: Mutex<()> = Mutex::new(());
static TEST_GENERATION: AtomicU64 = AtomicU64::new(1);

fn test_paths(label: &str) -> (String, String) {
    let generation = TEST_GENERATION.fetch_add(1, Ordering::SeqCst);
    let parent = format!("/root/.kagiroi-ephemeral-{label}-{generation}");
    let path = format!("{parent}/payload.bin");
    (parent, path)
}

fn cleanup(parent: &str, path: &str) {
    LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1.lock().remove(path);
    let mut fs = FS.lock();
    if let Some(generation) = fs.private_names.leaves().get(path).copied() {
        let name = abi::linux_compat_private_name::PrivateLeafNameV1::parse(path)
            .expect("test private path");
        let parents = linux_compat_ephemeral_private_parent_paths_v1(name);
        let _ = fs
            .private_names
            .remove(path, generation, parents.as_slice());
    }
    fs.nodes.remove(parent);
}

fn linux_compat_ephemeral_private_file_publish_v1(
    owner_pid: u32,
    path: &str,
    data: Vec<u8>,
    authorization: [u8; 32],
) -> Result<abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnerAuthorityV1, isize> {
    let mut source = authorization;
    let owner_root =
        abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnerRootV1::take_from_bytes(
            &mut source,
        )
        .map_err(|_| abi::errno::EINVAL)?;
    let lease_deadline_tick =
        abi::linux_compat_ephemeral::linux_compat_ephemeral_private_file_bounded_deadline_v1(
            crate::sched::arch::tick_count(),
            abi::linux_compat_ephemeral::LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_LEASE_MAX_TICKS_V1,
        )
        .map_err(|_| abi::errno::EINVAL)?;
    let mut publish_request = owner_root
        .publish_request(1, 1, 2, 1, lease_deadline_tick)
        .map_err(|_| abi::errno::EINVAL)?;
    let owner_root = publish_request
        .take_publish_owner_root()
        .map_err(|_| abi::errno::EINVAL)?;
    let generation =
        super::linux_compat_ephemeral_private_file_publish_v1(owner_pid, path, data, owner_root)?;
    assert_eq!(source, [0; 32], "publish must consume source authority");
    abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnerAuthorityV1::new(
        generation,
        authorization,
    )
    .map_err(|_| abi::errno::EINVAL)
}

#[test]
fn absent_only_publish_and_exact_revoke_are_private_and_zeroizing() {
    let _lock = TEST_LOCK.lock();
    assert!(core::mem::needs_drop::<ProtectedInput>());
    let (parent, path) = test_paths("positive");
    cleanup(&parent, &path);

    let capability = linux_compat_ephemeral_private_file_publish_v1(
        1,
        &path,
        b"opaque-secret".to_vec(),
        [0x41; 32],
    )
    .expect("publish");
    assert!(capability.is_valid());
    let capability_generation = capability.generation();
    {
        let fs = FS.lock();
        let parent_node = fs.nodes.get(&parent).expect("private parent");
        assert_eq!(parent_node.kind, FsNodeKind::Dir);
        assert_eq!(parent_node.mode, 0o700);
        assert!(
            !fs.nodes.contains_key(&path),
            "secret must not enter FsNode"
        );
        assert_eq!(
            fs.private_names.leaves().get(&path),
            Some(&capability_generation)
        );
        assert_eq!(fs.private_names.ancestors().get(&parent), Some(&1));
    }
    assert!(matches!(
        linux_compat_ephemeral_private_file_publish_v1(1, &path, b"other".to_vec(), [0x42; 32],),
        Err(abi::errno::EEXIST)
    ));
    assert_eq!(
        linux_compat_ephemeral_private_file_revoke_v1(2, &capability),
        Err(abi::errno::EPERM)
    );
    let stale = abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnerAuthorityV1::new(
        capability.generation() + 1,
        [0x41; 32],
    )
    .expect("stale authority");
    assert_eq!(
        linux_compat_ephemeral_private_file_revoke_v1(1, &stale),
        Err(abi::errno::ENOENT)
    );
    linux_compat_ephemeral_private_file_revoke_v1(1, &capability).expect("exact revoke");
    // Erasure is observed before deallocation by the host integration test;
    // checking file.data after Vec::clear would only inspect an empty slice.
    assert!(
        !LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1
            .lock()
            .contains_key(&path)
    );
    {
        let fs = FS.lock();
        assert!(!fs.private_names.leaves().contains_key(&path));
        assert!(!fs.private_names.ancestors().contains_key(&parent));
    }
    cleanup(&parent, &path);
}

#[test]
fn shared_private_ancestor_pin_is_reference_counted_until_last_revoke() {
    let _lock = TEST_LOCK.lock();
    let (parent, first_path) = test_paths("shared-parent");
    let second_path = format!("{parent}/second.bin");
    cleanup(&parent, &first_path);
    cleanup(&parent, &second_path);
    let first = linux_compat_ephemeral_private_file_publish_v1(
        1,
        &first_path,
        b"first".to_vec(),
        [0x11; 32],
    )
    .expect("first publish");
    let second = linux_compat_ephemeral_private_file_publish_v1(
        1,
        &second_path,
        b"second".to_vec(),
        [0x12; 32],
    )
    .expect("second publish");
    assert_eq!(FS.lock().private_names.ancestors().get(&parent), Some(&2));

    linux_compat_ephemeral_private_file_revoke_v1(1, &first).expect("first revoke");
    {
        let fs = FS.lock();
        assert_eq!(fs.private_names.ancestors().get(&parent), Some(&1));
        assert!(fs.private_names.leaves().contains_key(&second_path));
    }
    linux_compat_ephemeral_private_file_revoke_v1(1, &second).expect("second revoke");
    assert!(!FS.lock().private_names.ancestors().contains_key(&parent));
    cleanup(&parent, &first_path);
    cleanup(&parent, &second_path);
}

#[test]
fn private_reservation_rejects_new_leaf_ancestor_of_existing_leaf() {
    let mut fs = KernelFs::default();
    fs.private_names
        .force_leaf("/private/leaf/child".to_string(), 7);
    let parents = vec!["/private".to_string()];

    assert_eq!(
        fs.private_names
            .reserve("/private/leaf", 8, parents.as_slice(),),
        Err(abi::errno::EEXIST)
    );
    assert_eq!(
        fs.private_names.leaves().get("/private/leaf/child"),
        Some(&7)
    );
    assert!(!fs.private_names.leaves().contains_key("/private/leaf"));
    assert!(fs.private_names.ancestors().is_empty());
}

#[test]
fn use_time_identity_accepts_same_tgid_sibling_and_rejects_foreign_or_stale() {
    let _lock = TEST_LOCK.lock();
    let (parent, path) = test_paths("same-tgid");
    cleanup(&parent, &path);
    let leader = crate::proc::alloc_pid().expect("leader pid");
    let sibling = crate::proc::alloc_pid().expect("sibling pid");
    let foreign = crate::proc::alloc_pid().expect("foreign pid");
    assert_eq!(linux_register_thread_clone(leader, sibling, 0), leader);
    let capability =
        linux_compat_ephemeral_private_file_publish_v1(1, &path, b"secret".to_vec(), [0x31; 32])
            .expect("publish");
    LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1
        .lock()
        .get_mut(&path)
        .expect("custody")
        .consumer = Some(BoundReader {
        binder_pid: 2,
        consumer_pid: leader,
        consumer_tgid: leader,
        epoch: 1,
        binding_context: [0x61; 32],
        permit_commitment: [0x62; 32],
    });

    assert!(linux_compat_ephemeral_private_file_open_v1(leader, &path).is_ok());
    assert!(linux_compat_ephemeral_private_file_open_v1(sibling, &path).is_ok());
    assert_eq!(
        linux_compat_ephemeral_private_file_open_v1(foreign, &path),
        Err(abi::errno::EPERM)
    );
    FS.lock()
        .private_names
        .force_leaf(path.clone(), capability.generation() + 1);
    assert_eq!(
        linux_compat_ephemeral_private_file_open_v1(sibling, &path),
        Err(abi::errno::ESTALE)
    );
    FS.lock()
        .private_names
        .force_leaf(path.clone(), capability.generation());

    linux_compat_ephemeral_private_file_revoke_v1(1, &capability).expect("revoke");
    let _ = linux_unregister_thread(sibling);
    linux_reset_proc_tracking_for_test(foreign);
    linux_reset_proc_tracking_for_test(sibling);
    linux_reset_proc_tracking_for_test(leader);
    let _ = crate::proc::release(foreign);
    let _ = crate::proc::release(sibling);
    let _ = crate::proc::release(leader);
    cleanup(&parent, &path);
}

#[test]
fn stale_generation_cannot_revoke_a_replacement() {
    let _lock = TEST_LOCK.lock();
    let (parent, path) = test_paths("replay");
    cleanup(&parent, &path);
    let first =
        linux_compat_ephemeral_private_file_publish_v1(1, &path, b"first".to_vec(), [0x51; 32])
            .expect("first publish");
    linux_compat_ephemeral_private_file_revoke_v1(1, &first).expect("first revoke");
    let second =
        linux_compat_ephemeral_private_file_publish_v1(1, &path, b"second".to_vec(), [0x52; 32])
            .expect("second publish");
    assert_ne!(first.generation(), second.generation());
    assert_eq!(
        linux_compat_ephemeral_private_file_revoke_v1(1, &first),
        Ok(LeaseOutcome::AlreadyTerminal)
    );
    assert_eq!(
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1
            .lock()
            .get(&path)
            .expect("replacement survives")
            .data
            .as_slice(),
        b"second"
    );
    linux_compat_ephemeral_private_file_revoke_v1(1, &second).expect("replacement revoke");
    cleanup(&parent, &path);
}

#[test]
fn stale_permit_replay_is_rejected_after_idempotent_owner_unbind() {
    let _lock = TEST_LOCK.lock();
    let (parent, path) = test_paths("permit-replay");
    cleanup(&parent, &path);
    let mut authority =
        linux_compat_ephemeral_private_file_publish_v1(1, &path, b"secret".to_vec(), [0x63; 32])
            .expect("publish");
    let context =
        abi::linux_compat_ephemeral::linux_compat_ephemeral_private_file_consumer_binding_context_v1(
            &[1; 16],
            &[2; 16],
            &[3; 16],
            1,
        );
    let permit = authority
        .issue_consumer_permit(context)
        .expect("consumer permit");
    let permit_commitment = abi::linux_compat_ephemeral::linux_compat_ephemeral_private_file_consumer_permit_commitment_v1(&permit)
        .expect("permit commitment");
    let consumer_pid = 0x0001_0040;
    LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1
        .lock()
        .get_mut(&path)
        .expect("custody")
        .consumer = Some(BoundReader {
        binder_pid: 2,
        consumer_pid,
        consumer_tgid: consumer_pid,
        epoch: permit.epoch(),
        binding_context: *permit.binding_context(),
        permit_commitment,
    });

    assert_eq!(
        linux_compat_ephemeral_private_file_unbind_consumer_owner_v1(
            1,
            &authority,
            consumer_pid,
            consumer_pid,
            permit.epoch(),
            context,
        ),
        Ok(LeaseOutcome::Applied)
    );
    assert_eq!(
        linux_compat_ephemeral_private_file_unbind_consumer_owner_v1(
            1,
            &authority,
            consumer_pid,
            consumer_pid,
            permit.epoch(),
            context,
        ),
        Ok(LeaseOutcome::AlreadyTerminal)
    );
    authority
        .advance_after_unbind(permit.epoch())
        .expect("local owner epoch");
    assert!(!authority.accepts_consumer_permit(&permit));
    linux_compat_ephemeral_private_file_revoke_v1(1, &authority).expect("revoke");
    cleanup(&parent, &path);
}

#[test]
fn wrong_permit_tag_is_rejected_for_active_and_terminal_binding() {
    let _lock = TEST_LOCK.lock();
    let (parent, path) = test_paths("wrong-permit-tag");
    cleanup(&parent, &path);
    let mut authority =
        linux_compat_ephemeral_private_file_publish_v1(1, &path, b"secret".to_vec(), [0x64; 32])
            .expect("publish");
    let context =
        abi::linux_compat_ephemeral::linux_compat_ephemeral_private_file_consumer_binding_context_v1(
            &[4; 16],
            &[5; 16],
            &[6; 16],
            1,
        );
    let permit = authority
        .issue_consumer_permit(context)
        .expect("consumer permit");
    let wrong =
        abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1::new(
            permit.generation(),
            permit.epoch(),
            *permit.binding_context(),
            [0x99; 32],
        )
        .expect("well-shaped wrong permit");
    let consumer_pid = 0x0001_0041;
    let bound =
        BoundReader::from_permit(2, consumer_pid, consumer_pid, &permit).expect("bound commitment");
    LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1
        .lock()
        .get_mut(&path)
        .expect("custody")
        .consumer = Some(bound);

    assert_eq!(
        linux_compat_ephemeral_private_file_unbind_consumer_permit_v1(
            2,
            &wrong,
            consumer_pid,
            consumer_pid,
        ),
        Err(abi::errno::EPERM)
    );
    assert_eq!(
        linux_compat_ephemeral_private_file_unbind_consumer_permit_v1(
            2,
            &permit,
            consumer_pid,
            consumer_pid,
        ),
        Ok(LeaseOutcome::Applied)
    );
    assert_eq!(
        linux_compat_ephemeral_private_file_unbind_consumer_permit_v1(
            2,
            &wrong,
            consumer_pid,
            consumer_pid,
        ),
        Err(abi::errno::ESTALE)
    );
    assert_eq!(
        linux_compat_ephemeral_private_file_unbind_consumer_permit_v1(
            2,
            &permit,
            consumer_pid,
            consumer_pid,
        ),
        Ok(LeaseOutcome::AlreadyTerminal)
    );
    linux_compat_ephemeral_private_file_revoke_v1(1, &authority).expect("revoke");
    cleanup(&parent, &path);
}

#[test]
fn absolute_lease_expiry_denies_access_zeroizes_and_keeps_late_revoke_idempotent() {
    let _lock = TEST_LOCK.lock();
    let (parent, path) = test_paths("lease-expiry");
    cleanup(&parent, &path);
    let authority = linux_compat_ephemeral_private_file_publish_v1(
        1,
        &path,
        b"lease-secret".to_vec(),
        [0x74; 32],
    )
    .expect("publish");
    let files = &LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1;
    let deadline = files.lock().get(&path).unwrap().lease_deadline_tick;
    linux_compat_ephemeral_private_file_on_tick_v1(deadline - 1);
    assert!(!files.lock().get(&path).unwrap().data.is_empty());
    linux_compat_ephemeral_private_file_on_tick_v1(deadline);
    assert!(files.lock().get(&path).unwrap().data.is_empty());
    assert!(!files.lock().get(&path).unwrap().authority.is_valid());
    assert_eq!(
        linux_compat_ephemeral_private_file_open_v1(1, &path),
        Err(abi::errno::ESTALE)
    );
    assert_eq!(
        linux_compat_ephemeral_private_file_revoke_v1(1, &authority),
        Ok(LeaseOutcome::AlreadyTerminal)
    );
    cleanup(&parent, &path);
}

#[test]
fn irq_expiry_cannot_linearize_through_commit_custody() {
    let _lock = TEST_LOCK.lock();
    let (parent, path) = test_paths("lease-copy-race");
    cleanup(&parent, &path);
    let authority = linux_compat_ephemeral_private_file_publish_v1(
        1,
        &path,
        b"race-secret".to_vec(),
        [0x75; 32],
    )
    .expect("publish");
    let custody = LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1.lock();
    let deadline = custody.get(&path).expect("custody").lease_deadline_tick;

    // The timer path is IRQ-safe and non-blocking. While the read-side
    // commit owns custody it cannot publish the expiry transition through
    // that critical section or clear bytes being copied.
    linux_compat_ephemeral_private_file_on_tick_v1(deadline);
    assert_eq!(
        custody.get(&path).expect("commit custody").data.as_slice(),
        b"race-secret"
    );
    drop(custody);

    // Once commit custody is released, the same deadline linearizes and
    // canonical secret bytes are gone before any later reader can bind.
    linux_compat_ephemeral_private_file_on_tick_v1(deadline);
    assert!(
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1
            .lock()
            .get(&path)
            .expect("expired custody")
            .data
            .is_empty()
    );
    assert_eq!(
        linux_compat_ephemeral_private_file_revoke_v1(1, &authority),
        Ok(LeaseOutcome::AlreadyTerminal)
    );
    cleanup(&parent, &path);
}

#[test]
fn kernel_publish_rejects_zero_or_overflowed_absolute_deadline() {
    let _lock = TEST_LOCK.lock();
    let (parent, zero_path) = test_paths("lease-zero");
    let overflow_path = format!("{parent}/overflow.bin");
    cleanup(&parent, &zero_path);
    cleanup(&parent, &overflow_path);

    let mut zero_bytes = [0x75; 32];
    let zero_root =
        abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnerRootV1::take_from_bytes(
            &mut zero_bytes,
        )
        .expect("zero root");
    assert_eq!(
        super::linux_compat_ephemeral_private_file_publish_v1(
            1,
            &zero_path,
            b"secret".to_vec(),
            zero_root,
        ),
        Err(abi::errno::EINVAL)
    );

    let mut overflow_bytes = [0x76; 32];
    let overflow_root =
        abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnerRootV1::take_from_bytes(
            &mut overflow_bytes,
        )
        .expect("overflow root");
    let mut overflow_request = overflow_root
        .publish_request(1, 1, 2, 1, u64::MAX)
        .expect("nonzero wire deadline");
    let overflow_root = overflow_request
        .take_publish_owner_root()
        .expect("overflow request root");
    assert_eq!(
        super::linux_compat_ephemeral_private_file_publish_v1(
            1,
            &overflow_path,
            b"secret".to_vec(),
            overflow_root,
        ),
        Err(abi::errno::EINVAL)
    );
    assert!(
        !LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1
            .lock()
            .contains_key(&overflow_path)
    );
    cleanup(&parent, &zero_path);
    cleanup(&parent, &overflow_path);
}

#[test]
fn malformed_oversized_and_nonprivate_parent_inputs_fail_closed() {
    let _lock = TEST_LOCK.lock();
    for path in ["", "relative", "/", "/root//x", "/root/../x", "/root/x/"] {
        assert!(
            matches!(
                linux_compat_ephemeral_private_file_publish_v1(1, path, vec![1], [1; 32]),
                Err(abi::errno::EINVAL)
            ),
            "{path:?}"
        );
    }
    let (parent, path) = test_paths("negative");
    cleanup(&parent, &path);
    assert!(matches!(
        linux_compat_ephemeral_private_file_publish_v1(
            1,
            &path,
            vec![0x5a; LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_MAX_BYTES_V1 + 1],
            [1; 32],
        ),
        Err(abi::errno::EINVAL)
    ));
    fs_init_if_needed();
    FS.lock().nodes.insert(
        parent.clone(),
        FsNode {
            kind: FsNodeKind::Dir,
            data: FsNodeData::Inline(Vec::new()),
            mode: 0o755,
        },
    );
    assert!(matches!(
        linux_compat_ephemeral_private_file_publish_v1(1, &path, vec![1], [1; 32]),
        Err(abi::errno::EPERM)
    ));
    assert!(!FS.lock().nodes.contains_key(&path));
    cleanup(&parent, &path);
}
