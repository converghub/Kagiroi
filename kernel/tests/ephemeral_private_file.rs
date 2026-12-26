//! Host execution of the production private-file mechanism and its original tests.
//!
//! Only the explicitly defined environment below is synthetic: process liveness
//! and creation phase, TGID membership, clock, initial filesystem, prepared user
//! mapping and DAIF custody. These tests explore C0/C1 faults; they do not prove
//! real process-table, MMU, IRQ, scheduler, guest or execution-authority custody.

#![allow(dead_code)]

extern crate alloc;

#[path = "fixtures/source_order.rs"]
mod source_order;
use source_order::in_order;
#[path = "../src/storage/boot_files.rs"]
mod boot_files;
#[path = "../src/storage/boot_names.rs"]
mod boot_names;
#[path = "../src/storage/boot_namespace.rs"]
mod boot_namespace;
#[path = "../src/storage/name_walk.rs"]
mod name_walk;
#[path = "../src/storage/path_reservations.rs"]
mod path_reservations;

use crate::sync::Mutex;
use alloc::collections::BTreeMap;
#[cfg(target_arch = "aarch64")]
use core::sync::atomic::AtomicBool;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[path = "../src/cap/protected_input.rs"]
pub(crate) mod protected_input;
#[path = "../src/cap/secret_bytes.rs"]
pub(crate) mod secret_bytes;
mod cap {
    pub(crate) use crate::{protected_input, secret_bytes};
}

include!("fixtures/boot_namespace.rs");
fn fs_nodes_changed(_: &str) {}
#[path = "../src/storage/private_input.rs"]
mod private_input;
use crate::cap::protected_input::ProtectedInput;
use abi::linux_compat_ephemeral::{
    LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_DATA_MAX_V1 as LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_MAX_BYTES_V1,
    LinuxCompatEphemeralPrivateFileOperationOutcomeV1 as LeaseOutcome,
};
use private_input::*;
mod linux_compat_ephemeral_private_file_v1_tests {
    include!("fixtures/ephemeral_private_file_cases.rs");
}

use crate::boot_names::*;

#[test]
fn namespace_walk_splices_link_targets_before_the_pending_suffix() {
    let mut fs = KernelFs::default();
    for (path, target) in [
        ("/dir/relative", b"../target".as_slice()),
        ("/absolute", b"/dir/relative"),
        ("/loop", b"loop"),
        ("/invalid", &[0xff]),
    ] {
        fs.nodes.insert(
            path.into(),
            FsNode {
                kind: FsNodeKind::Symlink,
                mode: 0o777,
                data: FsNodeData::Inline(target.to_vec()),
            },
        );
    }
    fs.nodes.insert(
        "/target/leaf".into(),
        FsNode {
            kind: FsNodeKind::File,
            mode: 0o600,
            data: FsNodeData::Inline(Vec::new()),
        },
    );
    let resolve = |path, follow, missing| {
        resolve_path_components_with_fs_mode(&fs, "/", path, follow, 2, missing)
    };
    assert_eq!(
        resolve("/absolute//./leaf", true, false).as_deref(),
        Ok("/target/leaf")
    );
    assert_eq!(
        resolve("/absolute", false, false).as_deref(),
        Ok("/absolute")
    );
    assert_eq!(
        resolve("/absolute/leaf/x", true, false),
        Err(-abi::errno::ENOTDIR)
    );
    assert_eq!(resolve("/absent/x", true, false), Err(-abi::errno::ENOENT));
    assert_eq!(resolve("/absent/../new", true, true).as_deref(), Ok("/new"));
    assert_eq!(resolve("/loop", true, false), Err(-abi::errno::ELOOP));
    assert_eq!(resolve("/invalid", true, false), Err(-abi::errno::EINVAL));
}

#[test]
fn directory_lookup_and_listing_follow_whole_components_in_key_order() {
    use FsNodeKind::{Dir, File, Symlink};
    let mut fs = KernelFs::default();
    for (path, kind) in [
        ("/v-older/unrelated", File),
        ("/v.next/unrelated", File),
        ("/v/a", Dir),
        ("/v/a-1", File),
        ("/v/a.sibling", File),
        ("/v/a0", File),
        ("/v/a01/deep", File),
        ("/v/a/first", File),
        ("/v/a/another/leaf", File),
        ("/v/alias", Symlink),
        ("/v/empty", Dir),
        ("/v/木/枝", File),
        ("/va/unrelated", File),
    ] {
        fs.nodes.insert(
            path.into(),
            FsNode {
                kind,
                data: FsNodeData::Inline(Vec::new()),
                mode: 0o755,
            },
        );
    }
    for path in ["/", "/v", "/v/", "/v/empty", "/v/木"] {
        assert!(is_dir_with_fs(&fs, path), "{path}");
    }
    for path in ["/v/a-1", "/v/alias", "/v/missing", "/v-"] {
        assert!(!is_dir_with_fs(&fs, path), "{path}");
    }
    let listed = |path| {
        fs.nodes
            .directory_entries(path)
            .into_iter()
            .map(|(name, kind)| (name.to_owned(), kind))
            .collect::<Vec<_>>()
    };
    let expected = [
        (".", Dir),
        ("..", Dir),
        ("a", Dir),
        ("a-1", File),
        ("a.sibling", File),
        ("a0", File),
        ("a01", Dir),
        ("alias", Symlink),
        ("empty", Dir),
        ("木", Dir),
    ]
    .map(|(name, ty)| (name.to_owned(), ty));
    assert_eq!(listed("/v"), expected);
    assert_eq!(listed("/v/"), expected);
    let empty = [(".".into(), Dir), ("..".into(), Dir)];
    assert_eq!(listed("/v/empty"), empty);
    assert_eq!(listed("/v-"), empty);
    assert_eq!(
        listed("/"),
        [".", "..", "v", "v-older", "v.next", "va"].map(|name| (name.into(), Dir))
    );
}

static FS: Mutex<KernelFs> = Mutex::new(KernelFs::new(fs_nodes_changed));

fn fs_init_if_needed() {
    let mut fs = FS.lock();
    for (path, mode) in [("/", 0o755), ("/root", 0o700)] {
        if !fs.nodes.contains_key(path) {
            fs.nodes.insert(
                path.into(),
                FsNode {
                    kind: FsNodeKind::Dir,
                    data: FsNodeData::Inline(Vec::new()),
                    mode,
                },
            );
        }
    }
}

// Mounted Kernel sources name `crate::sync::Mutex`; its witness has no stop
// mirror on the host.
#[path = "../src/stop/host_witness.rs"]
mod stop;
#[allow(dead_code)]
#[path = "../src/sync.rs"]
mod sync;

mod proc {
    use super::*;

    pub struct Entry {
        pub creation_phase: u8,
        pub creation_creator_pid: u32,
    }
    const OWNER: Entry = Entry {
        creation_phase: 0,
        creation_creator_pid: 0,
    };
    pub struct Table(pub BTreeMap<u32, Entry>);
    impl Table {
        pub fn get_opt(&self, pid: u32) -> Option<&Entry> {
            if pid == 1 {
                Some(&OWNER)
            } else {
                self.0.get(&pid)
            }
        }
    }
    pub static PROC_TABLE: Mutex<Table> = Mutex::new(Table(BTreeMap::new()));
    static NEXT: AtomicU32 = AtomicU32::new(0x10040);

    pub fn alloc_pid() -> Result<u32, ()> {
        let pid = NEXT.fetch_add(1, Ordering::SeqCst);
        assert!(abi::proc::exact_pid_identity_is_valid_v1(pid));
        PROC_TABLE.lock().0.insert(
            pid,
            Entry {
                creation_phase: abi::proc::ENV_CREATION_PHASE_CREATING,
                creation_creator_pid: 2,
            },
        );
        Ok(pid)
    }
    pub fn release(pid: u32) -> Result<(), ()> {
        PROC_TABLE.lock().0.remove(&pid).map(|_| ()).ok_or(())
    }
}

static TGIDS: Mutex<BTreeMap<u32, u32>> = Mutex::new(BTreeMap::new());
fn group_leader(pid: u32) -> u32 {
    TGIDS.lock().get(&pid).copied().unwrap_or(pid)
}
fn linux_register_thread_clone(leader: u32, sibling: u32, _flags: u64) -> u32 {
    TGIDS.lock().insert(sibling, leader);
    leader
}
fn linux_unregister_thread(pid: u32) -> Option<u32> {
    TGIDS.lock().remove(&pid)
}
fn linux_reset_proc_tracking_for_test(pid: u32) {
    TGIDS.lock().remove(&pid);
}

mod sched {
    pub mod arch {
        pub fn tick_count() -> u64 {
            super::super::TICK.load(core::sync::atomic::Ordering::SeqCst)
        }
    }
}
static TICK: AtomicU64 = AtomicU64::new(1);

#[cfg(target_arch = "aarch64")]
mod arch {
    pub mod aarch64 {
        pub mod cpu {
            pub struct Guard;
            pub fn reversible_daif_mask() -> Result<Guard, ()> {
                if crate::MASK_FAIL.load(core::sync::atomic::Ordering::SeqCst) {
                    Err(())
                } else {
                    Ok(Guard)
                }
            }
            impl Guard {
                pub fn rollback(self) -> Result<(), ()> {
                    // The production adapter must release custody before IRQs.
                    assert!(
                        crate::LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1
                            .try_lock()
                            .is_some()
                    );
                    if crate::RESTORE_FAIL.load(core::sync::atomic::Ordering::SeqCst) {
                        Err(())
                    } else {
                        Ok(())
                    }
                }
            }
        }
    }
}

// A synthetic guest address never becomes a host pointer. Copies can touch only
// this owned, bounded array. Real prepared mappings are outside this harness.
#[cfg(target_arch = "aarch64")]
const USER_BASE: u64 = 0x4000;
#[cfg(target_arch = "aarch64")]
static USER_BYTES: Mutex<[u8; 8192]> = Mutex::new([0; 8192]);
#[cfg(target_arch = "aarch64")]
static MASK_FAIL: AtomicBool = AtomicBool::new(false);
#[cfg(target_arch = "aarch64")]
static RESTORE_FAIL: AtomicBool = AtomicBool::new(false);
#[cfg(target_arch = "aarch64")]
static BEFORE_PREPARE: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
#[cfg(target_arch = "aarch64")]
struct Prepared {
    offset: usize,
    len: usize,
}
#[cfg(target_arch = "aarch64")]
fn prepare_unlocked_user_write(address: u64, len: usize) -> Result<Prepared, ()> {
    assert!(LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1.try_lock().is_some());
    let hook = BEFORE_PREPARE.lock().take();
    if let Some(hook) = hook {
        hook();
    }
    let offset = usize::try_from(address.checked_sub(USER_BASE).ok_or(())?).map_err(|_| ())?;
    if offset.checked_add(len).ok_or(())? > USER_BYTES.lock().len() {
        return Err(());
    }
    Ok(Prepared { offset, len })
}

mod host_fault_tests {
    use super::*;
    use abi::linux_compat_ephemeral::{
        LinuxCompatEphemeralPrivateFileOperationOutcomeV1 as Outcome,
        LinuxCompatEphemeralPrivateFileOwnerAuthorityV1 as Authority,
        LinuxCompatEphemeralPrivateFileOwnerRootV1 as Root,
    };

    struct Fixture {
        path: String,
        owner: Authority,
        consumer: u32,
    }
    impl Fixture {
        fn new(bytes: Vec<u8>) -> Self {
            let consumer = proc::alloc_pid().unwrap();
            let path = format!("/root/.harness-{consumer}/payload.bin");
            let mut source = [0x9a; 32];
            let root = Root::take_from_bytes(&mut source).unwrap();
            assert_eq!(source, [0; 32]);
            let mut request = root.publish_request(1, 1, 2, 1, 100).unwrap();
            let generation = linux_compat_ephemeral_private_file_publish_v1(
                1,
                &path,
                bytes,
                request.take_publish_owner_root().unwrap(),
            )
            .unwrap();
            let owner = Authority::new(generation, [0x9a; 32]).unwrap();
            Self {
                path,
                owner,
                consumer,
            }
        }
        fn bind(
            &mut self,
        ) -> abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1
        {
            let permit = self.owner.issue_consumer_permit([0x65; 32]).unwrap();
            linux_compat_ephemeral_private_file_bind_consumer_v1(
                2,
                &permit,
                self.consumer,
                self.consumer,
            )
            .unwrap();
            permit
        }
        #[cfg(target_arch = "aarch64")]
        fn read(&self, address: u64, count: usize) -> Result<usize, isize> {
            linux_compat_ephemeral_private_file_read_v1(
                self.consumer,
                &self.path,
                self.owner.generation(),
                self.consumer,
                0,
                address,
                count,
            )
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = linux_compat_ephemeral_private_file_revoke_v1(1, &self.owner);
            let mut fs = FS.lock();
            fs.nodes.remove(self.path.rsplit_once('/').unwrap().0);
            drop(fs);
            let _ = proc::release(self.consumer);
            TICK.store(1, Ordering::SeqCst);
            #[cfg(target_arch = "aarch64")]
            {
                *BEFORE_PREPARE.lock() = None;
                MASK_FAIL.store(false, Ordering::SeqCst);
                RESTORE_FAIL.store(false, Ordering::SeqCst);
                USER_BYTES.lock().fill(0);
            }
        }
    }

    fn watch(bytes: &mut Vec<u8>) {
        assert_eq!(WATCHED_PTR.load(Ordering::Acquire), 0);
        WATCHED_LEN.store(bytes.len(), Ordering::Relaxed);
        WATCHED_CAPACITY.store(bytes.capacity(), Ordering::Relaxed);
        DEALLOCATIONS.store(0, Ordering::Relaxed);
        OBSERVATION_ERRORS.store(0, Ordering::Relaxed);
        WATCHED_PTR.store(bytes.as_mut_ptr() as usize, Ordering::Release);
    }

    fn symlink(target: &str) -> FsNode {
        FsNode {
            kind: FsNodeKind::Symlink,
            data: FsNodeData::Inline(target.as_bytes().to_vec()),
            mode: 0o777,
        }
    }

    #[test]
    fn actual_publication_resolves_aliases_but_keeps_only_the_exact_identity() {
        let _lock = linux_compat_ephemeral_private_file_v1_tests::TEST_LOCK.lock();
        let fixture = Fixture::new(b"private".to_vec());
        let parent = fixture.path.rsplit_once('/').unwrap().0.to_string();
        let alias = format!("/namespace-alias-{}", fixture.consumer);
        let mut fs = FS.lock();
        // Fault injection places an alias to challenge use-time path
        // resolution against a live production reservation (stage U-3: no
        // Linux call makes a node, so no mutation guard is left).
        fs.nodes.insert(alias.clone(), symlink(&fixture.path));
        let exact = linux_compat_path_identity_with_fs_v1(&fs, "/", &fixture.path).unwrap();
        assert!(exact.is_exact_private_leaf(&fixture.path));
        for (base, requested) in [
            ("/".to_string(), fixture.path.clone()),
            (parent.clone(), "payload.bin".to_string()),
            ("/".to_string(), format!("{parent}/./payload.bin")),
            ("/".to_string(), format!("{parent}//payload.bin")),
            (
                "/".to_string(),
                format!(
                    "{parent}/../{}/payload.bin",
                    parent.rsplit('/').next().unwrap()
                ),
            ),
            ("/".to_string(), alias.clone()),
        ] {
            let identity = linux_compat_path_identity_with_fs_v1(&fs, &base, &requested).unwrap();
            assert_eq!(identity.resolved(), fixture.path);
            assert_eq!(
                identity.is_exact_private_leaf(&fixture.path),
                requested == fixture.path
            );
        }
        assert!(!fs.nodes.contains_key(&fixture.path));
        fs.nodes.remove(&alias);
    }

    #[test]
    fn actual_revoke_expiry_and_exit_erase_initialized_payload_before_deallocation() {
        let _lock = linux_compat_ephemeral_private_file_v1_tests::TEST_LOCK.lock();
        // Negative control: this observer must catch clear-without-wipe.
        let mut unwiped = vec![0xa5; 32];
        watch(&mut unwiped);
        unwiped.clear();
        drop(unwiped);
        assert_eq!(DEALLOCATIONS.load(Ordering::Acquire), 1);
        assert_ne!(OBSERVATION_ERRORS.load(Ordering::Relaxed), 0);

        for mode in 0..4 {
            for len in [1, 32, 4097, 65536] {
                let mut bytes = Vec::with_capacity(len + 7);
                bytes.resize(len, 0xa5);
                watch(&mut bytes);
                let fixture = Fixture::new(bytes);
                match mode {
                    0 => {
                        linux_compat_ephemeral_private_file_revoke_v1(1, &fixture.owner).unwrap();
                    }
                    1 => {
                        linux_compat_ephemeral_private_file_on_tick_v1(100);
                        // The initialized storage is still allocated in expired
                        // custody even though Vec::len is now zero.
                        let custody = LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1.lock();
                        assert_eq!(custody[&fixture.path].data.len(), 0);
                        let ptr = WATCHED_PTR.load(Ordering::Acquire) as *const u8;
                        assert!(!ptr.is_null());
                        for index in 0..len {
                            // SAFETY: custody owns the watched allocation; only
                            // previously initialized u8 bytes are read, not spare capacity.
                            assert_eq!(unsafe { ptr.add(index).read_volatile() }, 0);
                        }
                    }
                    2 => linux_compat_ephemeral_private_file_process_exit_v1(2, 1, true),
                    3 => {
                        FS.lock().private_names.forget_test_leaf(&fixture.path);
                        assert_eq!(
                            linux_compat_ephemeral_private_file_revoke_v1(1, &fixture.owner),
                            Ok(Outcome::TerminalNamespacePoisoned)
                        );
                        // A poisoned namespace is terminal; the harness restores
                        // only its test pin so later independent cases stay isolated.
                        FS.lock().private_names.clear_test_pins();
                    }
                    _ => unreachable!(),
                }
                drop(fixture);
                assert_eq!(WATCHED_PTR.load(Ordering::Acquire), 0);
                assert_eq!(DEALLOCATIONS.load(Ordering::Acquire), 1);
                assert_eq!(
                    OBSERVATION_ERRORS.load(Ordering::Relaxed),
                    0,
                    "mode={mode} len={len}"
                );
            }
        }
    }

    #[test]
    fn actual_bind_checks_closed_creator_then_open_rechecks_liveness_and_exact_namespace() {
        let _lock = linux_compat_ephemeral_private_file_v1_tests::TEST_LOCK.lock();
        let mut fixture = Fixture::new(b"owned-payload".to_vec());
        let permit = fixture.owner.issue_consumer_permit([0x65; 32]).unwrap();
        for (phase, creator) in [(0, 2), (abi::proc::ENV_CREATION_PHASE_CREATING, 3)] {
            let mut table = proc::PROC_TABLE.lock();
            let entry = table.0.get_mut(&fixture.consumer).unwrap();
            entry.creation_phase = phase;
            entry.creation_creator_pid = creator;
            drop(table);
            assert_eq!(
                linux_compat_ephemeral_private_file_bind_consumer_v1(
                    2,
                    &permit,
                    fixture.consumer,
                    fixture.consumer,
                ),
                Err(abi::errno::EPERM)
            );
            assert!(
                LINUX_COMPAT_EPHEMERAL_PRIVATE_FILES_V1.lock()[&fixture.path]
                    .consumer
                    .is_none()
            );
        }
        {
            let mut table = proc::PROC_TABLE.lock();
            let entry = table.0.get_mut(&fixture.consumer).unwrap();
            entry.creation_phase = abi::proc::ENV_CREATION_PHASE_CREATING;
            entry.creation_creator_pid = 2;
        }
        linux_compat_ephemeral_private_file_bind_consumer_v1(
            2,
            &permit,
            fixture.consumer,
            fixture.consumer,
        )
        .unwrap();
        assert_eq!(
            linux_compat_ephemeral_private_file_open_v1(fixture.consumer, &fixture.path),
            Ok((fixture.owner.generation(), fixture.consumer, 13))
        );
        proc::release(fixture.consumer).unwrap();
        assert_eq!(
            linux_compat_ephemeral_private_file_open_v1(fixture.consumer, &fixture.path),
            Err(abi::errno::EPERM)
        );
    }

    #[test]
    fn actual_binder_unbind_replay_is_idempotent_but_cannot_rebind_retired_epoch() {
        let _lock = linux_compat_ephemeral_private_file_v1_tests::TEST_LOCK.lock();
        let mut fixture = Fixture::new(vec![0xa5; 32]);
        let permit = fixture.bind();
        for expected in [Outcome::Applied, Outcome::AlreadyTerminal] {
            assert_eq!(
                linux_compat_ephemeral_private_file_unbind_consumer_permit_v1(
                    2,
                    &permit,
                    fixture.consumer,
                    fixture.consumer,
                ),
                Ok(expected)
            );
        }
        assert_eq!(
            linux_compat_ephemeral_private_file_bind_consumer_v1(
                2,
                &permit,
                fixture.consumer,
                fixture.consumer,
            ),
            Err(abi::errno::EPERM)
        );
        assert_eq!(
            linux_compat_ephemeral_private_file_open_v1(fixture.consumer, &fixture.path),
            Err(abi::errno::EPERM)
        );
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn actual_read_spans_pages_and_rejects_wrong_generation_or_destination() {
        let _lock = linux_compat_ephemeral_private_file_v1_tests::TEST_LOCK.lock();
        let data: Vec<u8> = (0..5000).map(|i| (i % 251) as u8).collect();
        let mut fixture = Fixture::new(data.clone());
        let _permit = fixture.bind();
        assert_eq!(fixture.read(USER_BASE + 5, data.len()), Ok(data.len()));
        assert_eq!(&USER_BYTES.lock()[5..5005], &data);
        USER_BYTES.lock().fill(0);
        assert_eq!(fixture.read(u64::MAX, 1), Err(abi::errno::EFAULT));
        assert_eq!(
            linux_compat_ephemeral_private_file_read_v1(
                fixture.consumer,
                &fixture.path,
                fixture.owner.generation() + 1,
                fixture.consumer,
                0,
                USER_BASE,
                32,
            ),
            Err(abi::errno::ESTALE)
        );
        assert!(USER_BYTES.lock().iter().all(|byte| *byte == 0));
        // The first page was committed before preparation of page two failed.
        assert_eq!(fixture.read(USER_BASE + 8190, 32), Ok(2));
        assert_eq!(&USER_BYTES.lock()[8190..], &data[..2]);
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn actual_read_revalidates_expiry_and_namespace_after_fault_preparation() {
        let _lock = linux_compat_ephemeral_private_file_v1_tests::TEST_LOCK.lock();
        for expiry in [false, true] {
            let mut fixture = Fixture::new(vec![0xa5; 32]);
            let _permit = fixture.bind();
            let path = fixture.path.clone();
            *BEFORE_PREPARE.lock() = Some(Box::new(move || {
                if expiry {
                    TICK.store(100, Ordering::SeqCst);
                    linux_compat_ephemeral_private_file_on_tick_v1(100);
                } else {
                    let mut fs = FS.lock();
                    let wrong = fs.private_names.generation(&path).unwrap() + 1;
                    fs.private_names.force_leaf(path, wrong);
                }
            }));
            assert_eq!(fixture.read(USER_BASE, 32), Err(abi::errno::ESTALE));
            assert!(USER_BYTES.lock().iter().all(|byte| *byte == 0));
            if !expiry {
                FS.lock()
                    .private_names
                    .force_leaf(fixture.path.clone(), fixture.owner.generation());
            }
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn actual_read_reports_daif_failure_without_claiming_successful_copy() {
        let _lock = linux_compat_ephemeral_private_file_v1_tests::TEST_LOCK.lock();
        let mut fixture = Fixture::new(vec![0xa5; 32]);
        let _permit = fixture.bind();
        MASK_FAIL.store(true, Ordering::SeqCst);
        assert_eq!(fixture.read(USER_BASE, 32), Err(abi::errno::EIO));
        assert!(USER_BYTES.lock().iter().all(|byte| *byte == 0));
        MASK_FAIL.store(false, Ordering::SeqCst);
        RESTORE_FAIL.store(true, Ordering::SeqCst);
        assert_eq!(fixture.read(USER_BASE, 32), Err(abi::errno::EIO));
        // A restore failure cannot recall bytes already committed. The caller
        // must preserve this unknown-effect boundary instead of retrying.
        assert_eq!(&USER_BYTES.lock()[..32], &[0xa5; 32]);
    }
}
#[cfg(target_arch = "aarch64")]
impl Prepared {
    fn copy_exact_bounded(&self, bytes: &[u8]) -> Result<(), ()> {
        if bytes.len() != self.len {
            return Err(());
        }
        USER_BYTES.lock()[self.offset..self.offset + self.len].copy_from_slice(bytes);
        Ok(())
    }
}

use core::sync::atomic::AtomicUsize;
use std::alloc::{GlobalAlloc, Layout, System};

struct ObservedAllocator;

static WATCHED_PTR: AtomicUsize = AtomicUsize::new(0);
static WATCHED_LEN: AtomicUsize = AtomicUsize::new(0);
static WATCHED_CAPACITY: AtomicUsize = AtomicUsize::new(0);
static DEALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static OBSERVATION_ERRORS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: All allocations delegate to System unchanged. The sole watched
// allocation is registered while alive; only its initialized len is inspected
// before delegating its deallocation. No assertions or allocation occur here.
unsafe impl GlobalAlloc for ObservedAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        if WATCHED_PTR
            .compare_exchange(pointer as usize, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let len = WATCHED_LEN.load(Ordering::Relaxed);
            let capacity = WATCHED_CAPACITY.load(Ordering::Relaxed);
            let mut errors = usize::from(layout.size() != capacity || len > layout.size());
            if len <= layout.size() {
                for index in 0..len {
                    // SAFETY: The watched Vec is still allocated and this
                    // range contains only its initialized bytes, not capacity.
                    errors |= unsafe { pointer.add(index).read_volatile() } as usize;
                }
            }
            OBSERVATION_ERRORS.fetch_or(errors, Ordering::Relaxed);
            DEALLOCATIONS.fetch_add(1, Ordering::Release);
        }
        unsafe { System.dealloc(pointer, layout) };
    }
}

#[global_allocator]
static ALLOCATOR: ObservedAllocator = ObservedAllocator;

#[test]
fn restricted_callers_keep_the_public_root_and_only_the_owner_opens_a_kernel_node() {
    // A process with restricted credentials still sees only archive
    // extents readable by others.
    in_order(
        "proc/resident_descriptors.rs",
        "pub(crate) fn install_readonly(",
        &["if node.mode & 4 == 0 {"],
    );
    // The handle of a process with unchanged credentials: the owner check
    // runs before any descriptor is made (O_PATH needs no read right).
    in_order(
        "proc/resident_descriptors.rs",
        "pub(crate) fn install_node(",
        &[
            "abi::boot_view::owner_allows(node.mode, owner, group, euid, egid, 4)",
            "install_description(",
        ],
    );
    assert!(abi::boot_view::owner_allows(0o600, 0, 0, 0, 0, 4));
    assert!(!abi::boot_view::owner_allows(0o600, 0, 0, 1000, 1000, 4));
    in_order(
        "storage/boot_open.rs",
        "fn raw_name_call(",
        &["if public { Access::Public } else { Access::Initial(credential_custody::ids(pid)) }"],
    );
    for access in [
        "descriptions::install_node(put, path, node, flags, creds.uid.effective, creds.gid.effective",
        "Access::Public => descriptions::install_readonly(put, path, node, flags)",
    ] {
        in_order("storage/boot_open.rs", "fn install(", &[access]);
    }
    in_order(
        "storage/boot_open.rs",
        "fn resolve_path_base_from_str(",
        &[
            "if !credential_custody::changed(pid) {",
            "fds.held_directory(dirfd_i32)",
            ".filter(|file| !file.content)",
        ],
    );
}
