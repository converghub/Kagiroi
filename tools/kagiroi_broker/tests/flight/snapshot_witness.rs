//! Snapshot abort recovery with the verified-bytes witness
//! (`NativeSnapshotTreeWitnessV1`). Each phase reads the original tree
//! completely once; every later effect fence re-evaluates the phase's entry
//! predicates and compares every current tree byte with that read. These
//! cases mutate the evidence while a real phase runs, right after one of its
//! records becomes durable, and require the next fence to stop the phase.
use super::*;
use kagiroi_broker::{
    devcycle::snapshot::MAX_NODES,
    hostproc, native_recovery,
    scheduler::{self, Active, HeldLock, LockOutcome, StateRoots},
};
use std::collections::BTreeSet;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::AtomicI32;
use std::sync::{Condvar, Mutex};

// libtest can launch a fixture for every logical CPU. Each fixture starts
// a broker and performs durable filesystem operations; their recovery phases
// share the same disk. Reserve capacity before the producer starts, outside
// the recovery deadline. The size-bound measurements use the disk alone
// among these fixtures. Other flight tests and independent checkouts retain
// their ordinary scheduling.
const SNAPSHOT_SLOTS: usize = 4;
// A four-slot test must get the next empty pool once it reaches the front.
// Otherwise one-slot tests repeatedly take the first release, leaving libtest
// workers parked for the rest of the suite. Only admission is ordered.
struct SlotQueue {
    issued: usize,
    serving: usize,
    available: usize,
}

impl SlotQueue {
    const fn new() -> Self {
        Self {
            issued: 0,
            serving: 0,
            available: SNAPSHOT_SLOTS,
        }
    }

    fn enqueue(&mut self) -> usize {
        let ticket = self.issued;
        self.issued += 1;
        ticket
    }

    fn admit(&mut self, ticket: usize, required: usize) -> bool {
        if self.serving != ticket || self.available < required {
            return false;
        }
        self.available -= required;
        self.serving += 1;
        true
    }
}

static SLOTS: Mutex<SlotQueue> = Mutex::new(SlotQueue::new());
static SLOT_CHANGED: Condvar = Condvar::new();

struct FixtureSlots(usize);

impl FixtureSlots {
    fn acquire(required: usize) -> Self {
        assert!((1..=SNAPSHOT_SLOTS).contains(&required));
        let mut queue = SLOTS.lock().unwrap();
        let ticket = queue.enqueue();
        while !queue.admit(ticket, required) {
            queue = SLOT_CHANGED.wait(queue).unwrap();
        }
        // The next ticket may fit alongside this one without another release.
        SLOT_CHANGED.notify_all();
        Self(required)
    }
}

impl Drop for FixtureSlots {
    fn drop(&mut self) {
        SLOTS.lock().unwrap().available += self.0;
        SLOT_CHANGED.notify_all();
    }
}

#[test]
fn exclusive_snapshot_waiter_drains_the_pool_before_later_shared_work() {
    let mut queue = SlotQueue::new();
    let first = queue.enqueue();
    let exclusive = queue.enqueue();
    let next = queue.enqueue();
    let last = queue.enqueue();
    assert!(queue.admit(first, 1));
    assert!(!queue.admit(exclusive, SNAPSHOT_SLOTS));
    assert!(!queue.admit(next, 1));
    queue.available += 1;
    assert!(!queue.admit(next, 1));
    assert!(queue.admit(exclusive, SNAPSHOT_SLOTS));
    assert!(!queue.admit(next, 1));
    queue.available += SNAPSHOT_SLOTS;
    assert!(queue.admit(next, 1));
    assert!(queue.admit(last, 1));
    assert_eq!(queue.available, SNAPSHOT_SLOTS - 2);
}

struct Stale {
    fixture: Checkout,
    roots: StateRoots,
    active: Active,
    cleanup: native_recovery::Cleanup,
    interrupt: AtomicI32,
    owner: PathBuf,
    canonical: PathBuf,
    invalidated: PathBuf,
    active_bytes: Vec<u8>,
    _lock: HeldLock,
    _slots: FixtureSlots,
}

/// A stopped DevelopmentCycle owner whose interrupted original terminal
/// requires abort, as in the existing abort test. `payload` adds that many
/// preflight files of that many bytes to the copied snapshot.
fn stale(payload: Option<(u64, u64)>) -> Stale {
    stale_shaped(
        payload.map(|(files, bytes)| ("devcycle-payload.txt", format!("{files} {bytes}\n"))),
    )
}

/// Nodes of the `history-conflict` snapshot without any shape file, counted
/// as the producer roster counts them: copied files, copied directories, the
/// generated root and the manifest.
const BASE_NODES: usize = 10;

/// A stopped owner whose snapshot has exactly `nodes` roster nodes: the base
/// snapshot plus `preflight/nodes/`, 4 directories in it and 1-byte files.
fn node_stale(nodes: usize) -> Stale {
    let files = nodes - BASE_NODES - 1 - 4;
    let s = stale_shaped(Some(("devcycle-nodes.txt", format!("4 {files}\n"))));
    let intent = json_at(&s.owner, "snapshot-publication-intent.json");
    let roster = intent["snapshot"]["original_tree"]["nodes"]
        .as_object()
        .unwrap()
        .len();
    assert_eq!(roster, nodes, "roster nodes (BASE_NODES={BASE_NODES})");
    s
}

fn stale_shaped(shape: Option<(&str, String)>) -> Stale {
    let slots = FixtureSlots::acquire(if shape.is_some() { SNAPSHOT_SLOTS } else { 1 });
    let fixture = devcycle_checkout("history-conflict");
    let root = fixture.root.clone();
    if let Some((name, text)) = shape {
        fs::write(root.join(name), text).unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "snapshot shape"]);
    }
    let (output, _) = run_devcycle(&root, false);
    assert_eq!(output.status.code(), Some(73), "{output:?}");
    let (roots, active) = validated_active(&root);
    let LockOutcome::Acquired(lock) =
        scheduler::acquire_scheduler_interruptibly(&roots, hostproc::monotonic_ms() + 5000)
    else {
        panic!("scheduler lock");
    };
    let interrupt = AtomicI32::new(0);
    let cleanup = native_recovery::recover(&roots.active, &active, &interrupt).unwrap();
    let owner = active.owner_evidence_root.clone();
    let intent = json_at(&owner, "snapshot-publication-intent.json");
    let canonical = PathBuf::from(intent["snapshot"]["canonical_directory"].as_str().unwrap());
    let invalidated = PathBuf::from(
        intent["snapshot"]["invalidated_directory"]
            .as_str()
            .unwrap(),
    );
    let launch: Value =
        serde_json::from_slice(&fs::read(kagiroi_broker::native_launch::path(&owner)).unwrap())
            .unwrap();
    let reservation = PathBuf::from(
        launch["execution_resources"]["owner_publications"]["files"]["terminal"]["path"]
            .as_str()
            .unwrap(),
    );
    let terminal = fs::read(&active.terminal_path).unwrap();
    fs::rename(&active.terminal_path, &reservation).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&reservation)
        .unwrap()
        .set_len((terminal.len() / 2) as u64)
        .unwrap();
    let active_bytes = fs::read(&roots.active).unwrap();
    Stale {
        fixture,
        roots,
        active,
        cleanup,
        interrupt,
        owner,
        canonical,
        invalidated,
        active_bytes,
        _lock: lock,
        _slots: slots,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    RecoverAbort,
    MaterializeFailure,
    FinalizeAbort,
}
impl Phase {
    fn run(self, s: &Stale) -> std::io::Result<()> {
        match self {
            Self::RecoverAbort => native_recovery::snapshot::recover_abort(
                &s.roots.active,
                &s.active,
                &s.cleanup,
                &s.interrupt,
            )
            .map(drop),
            Self::MaterializeFailure => native_recovery::owner::materialize_failure(
                &s.roots.active,
                &s.active,
                &s.cleanup,
                &s.active.generation,
                &s.interrupt,
            )
            .map(drop),
            Self::FinalizeAbort => native_recovery::snapshot::finalize_abort(
                &s.roots.active,
                &s.active,
                &s.cleanup,
                &s.interrupt,
            )
            .map(drop),
        }
    }
    /// The phase's first durable record after its entry and the record whose
    /// publication needs several further fenced effects.
    fn frontier(self, s: &Stale) -> (PathBuf, PathBuf) {
        match self {
            Self::RecoverAbort => (
                s.invalidated.clone(),
                s.owner.join("snapshot-abort-terminal.json"),
            ),
            Self::MaterializeFailure => (
                s.owner.join("recovery-owner-plan.json"),
                s.owner.join("result.json"),
            ),
            Self::FinalizeAbort => (
                s.owner.join("development-writer-retirement-plan.json"),
                s.owner.join("development-writer-retirement-terminal.json"),
            ),
        }
    }
    fn prepare(self, s: &Stale) {
        let order = [
            Self::RecoverAbort,
            Self::MaterializeFailure,
            Self::FinalizeAbort,
        ];
        for earlier in order.into_iter().take_while(|p| *p != self) {
            earlier.run(s).unwrap();
        }
    }
}

/// Run the real phase and sample the ordering seen by the test observer.
fn interrupted_by(
    s: &Stale,
    phase: Phase,
    trigger: &Path,
    next: &Path,
    mutate: impl FnOnce(&Stale) -> Option<(*mut libc::c_void, usize)>,
) -> (std::io::Result<()>, Option<String>) {
    std::thread::scope(|scope| {
        let start = Instant::now();
        let handle = scope.spawn(|| phase.run(s));
        let mut observation = None;
        let mut mapping = None;
        while !handle.is_finished() {
            if fsio_exists(trigger) {
                let observed_at = start.elapsed();
                let next_already_visible = fsio_exists(next);
                mapping = mutate(s).map(|(a, l)| (a as usize, l));
                observation = Some(format!(
                    "trigger at {observed_at:?}, fixture updated at {:?}, next visible at observation: {next_already_visible}",
                    start.elapsed()
                ));
                break;
            }
            std::thread::sleep(Duration::from_micros(100));
        }
        let result = handle.join().unwrap();
        if let Some((address, len)) = mapping {
            unsafe { libc::munmap(address as *mut libc::c_void, len) };
        }
        (result, observation)
    })
}
/// The path an open descriptor of this process names, if it names one.
#[cfg(target_os = "macos")]
fn descriptor_path(fd: i32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut buffer = [0u8; libc::PATH_MAX as usize];
    if unsafe { libc::fcntl(fd, libc::F_GETPATH, buffer.as_mut_ptr()) } != 0 {
        return None;
    }
    let end = buffer.iter().position(|b| *b == 0).unwrap_or(buffer.len());
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&buffer[..end])))
}
#[cfg(not(target_os = "macos"))]
fn descriptor_path(fd: i32) -> Option<PathBuf> {
    fs::read_link(format!("/proc/self/fd/{fd}")).ok()
}
/// This process's descriptors that name an object of this fixture. Parallel
/// tests never open another fixture's private paths, so the set is exact for
/// one fixture. It always holds the scheduler lock.
fn fixture_descriptors(s: &Stale) -> BTreeSet<(i32, PathBuf)> {
    let base = s.fixture.root.parent().unwrap();
    let mut found = BTreeSet::new();
    for entry in fs::read_dir("/dev/fd").unwrap().flatten() {
        let Some(fd) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<i32>().ok())
        else {
            continue;
        };
        let Some(path) = descriptor_path(fd) else {
            continue;
        };
        if path.starts_with(base) {
            found.insert((fd, path));
        }
    }
    assert!(!found.is_empty(), "the scheduler lock is not visible");
    found
}
fn fsio_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn tree_file(s: &Stale) -> PathBuf {
    s.invalidated.join("artifact-hashes.json")
}
fn rewrite_same_length(path: &Path, restore_mtime: bool) {
    let before = fs::metadata(path).unwrap();
    let mut bytes = fs::read(path).unwrap();
    bytes[0] ^= 0x20;
    let mut file = fs::OpenOptions::new().write(true).open(path).unwrap();
    std::io::Write::write_all(&mut file, &bytes).unwrap();
    if restore_mtime {
        file.set_times(fs::FileTimes::new().set_modified(before.modified().unwrap()))
            .unwrap();
    }
}
fn replace_same_bytes(path: &Path, aside: &Path) {
    let bytes = fs::read(path).unwrap();
    let mode = fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    fs::rename(path, aside).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .unwrap();
    fs::write(path, bytes).unwrap();
}
/// A shared writable mapping store: read(2) returns the new byte. On macOS
/// ctime and mtime stay unchanged until msync/munmap, so only a byte witness
/// sees it. Linux stamps the file at the first store into a clean page.
fn mmap_store(path: &Path) -> (*mut libc::c_void, usize) {
    use std::os::fd::AsRawFd;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    let len = file.metadata().unwrap().len() as usize;
    let before = fs::metadata(path).unwrap();
    unsafe {
        let address = libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            file.as_raw_fd(),
            0,
        );
        assert_ne!(address, libc::MAP_FAILED);
        *(address as *mut u8) ^= 0x20;
        let after = fs::metadata(path).unwrap();
        if cfg!(target_os = "macos") {
            assert_eq!(
                (
                    after.ctime(),
                    after.ctime_nsec(),
                    after.mtime(),
                    after.mtime_nsec()
                ),
                (
                    before.ctime(),
                    before.ctime_nsec(),
                    before.mtime(),
                    before.mtime_nsec()
                ),
                "an unflushed store keeps every timestamp"
            );
        }
        (address, len)
    }
}
fn private_directory(path: &Path) {
    fs::create_dir(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}
fn private_file(path: &Path, bytes: &[u8]) {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    fs::write(path, bytes).unwrap();
}
fn matching(owner: &Path, prefix: &str) -> PathBuf {
    fs::read_dir(owner)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(prefix))
        })
        .unwrap_or_else(|| panic!("{prefix} in {owner:?}"))
}

fn prebound(s: &Stale) -> PathBuf {
    kagiroi_broker::native_launch::path(&s.owner)
        .parent()
        .unwrap()
        .join("supervision-prebound.json")
}
/// The original child receipt that the intent's candidate result binds.
fn child_receipt(s: &Stale) -> PathBuf {
    use base64::Engine;
    let intent = json_at(&s.owner, "snapshot-publication-intent.json");
    let candidate = base64::engine::general_purpose::STANDARD
        .decode(intent["candidate_result"]["payload_b64"].as_str().unwrap())
        .unwrap();
    let candidate: Value = serde_json::from_slice(&candidate).unwrap();
    PathBuf::from(candidate["child_receipt"]["path"].as_str().unwrap())
}

type Mutation = fn(&Stale, Phase) -> Option<(*mut libc::c_void, usize)>;
/// Declare each mutation once. The same identifiers generate the three
/// libtest modules and their dispatch, so duplicate cases fail to compile.
macro_rules! fence_cases {
    ($(($case:ident, $mutate:expr $(,)?)),+ $(,)?) => {
        fn mutation(case: &str) -> Mutation {
            match case {
                $(stringify!($case) => $mutate,)+
                _ => unreachable!("unknown snapshot mutation {case}"),
            }
        }

        case_tests!(
            snapshot_recover_abort_stops_at_the_next_fence_for_every_evidence_change,
            recover_abort_case,
            [$($case),+]
        );
        case_tests!(
            snapshot_failure_materialization_stops_at_the_next_fence_for_every_evidence_change,
            materialize_failure_case,
            [$($case),+]
        );
        case_tests!(
            snapshot_abort_finalization_stops_at_the_next_fence_for_every_evidence_change,
            finalize_abort_case,
            [$($case),+]
        );
    };
}

fence_cases!(
    (tree_rewrite, |s, _| {
        rewrite_same_length(&tree_file(s), false);
        None
    }),
    (tree_rewrite_restored_mtime, |s, _| {
        rewrite_same_length(&tree_file(s), true);
        None
    }),
    (tree_same_bytes_new_inode, |s, _| {
        replace_same_bytes(&tree_file(s), &s.fixture.scratch.join("aside"));
        None
    }),
    (tree_mmap_store_without_msync, |s, _| {
        Some(mmap_store(&tree_file(s)))
    }),
    (tree_extra_file, |s, _| {
        private_file(&s.invalidated.join("extra.json"), b"{}\n");
        None
    }),
    (tree_extra_directory, |s, _| {
        private_directory(&s.invalidated.join("foreign"));
        None
    }),
    (tree_second_slot, |s, _| {
        private_directory(&s.canonical);
        None
    }),
    (tree_moved_to_another_slot, |s, _| {
        fs::rename(&s.invalidated, &s.canonical).unwrap();
        None
    }),
    (manifest_rewrite, |s, _| {
        rewrite_same_length(&s.invalidated.join("cycle-manifest.json"), true);
        None
    }),
    (candidate_rewrite, |s, _| {
        rewrite_same_length(&s.invalidated.join("provisional-broker-result.json"), true);
        None
    }),
    (reserved_root_reappears, |s, _| {
        private_directory(&s.owner.join("native-development-snapshot"));
        None
    }),
    (custody_terminal_new_inode, |s, _| {
        let path = native_recovery::terminal_path(&s.owner);
        replace_same_bytes(&path, &s.fixture.scratch.join("aside"));
        None
    }),
    (child_receipt_rewrite, |s, _| {
        rewrite_same_length(&child_receipt(s), true);
        None
    }),
    (child_receipt_new_inode, |s, _| {
        replace_same_bytes(&child_receipt(s), &s.fixture.scratch.join("aside"));
        None
    }),
    (preparation_node_new_inode, |s, _| {
        let path = matching(&s.owner, "snapshot-preparation-node-");
        replace_same_bytes(&path, &s.fixture.scratch.join("aside"));
        None
    }),
    (original_publication_slot_new_inode, |s, _| {
        let path = s.owner.join("native-original-result.bin");
        replace_same_bytes(&path, &s.fixture.scratch.join("aside"));
        None
    }),
    (reservation_unknown_name, |s, _| {
        let launch: Value = serde_json::from_slice(
            &fs::read(kagiroi_broker::native_launch::path(&s.owner)).unwrap(),
        )
        .unwrap();
        let reservation = PathBuf::from(
            launch["execution_resources"]["owner_publications"]["files"]["result"]["path"]
                .as_str()
                .unwrap(),
        );
        private_file(&reservation.parent().unwrap().join("unknown"), b"x");
        None
    }),
    (supervision_unknown_frontier, |s, _| {
        private_file(
            &s.owner
                .join("native-process-supervision-v1")
                .join("recovery-unknown.json"),
            b"{}",
        );
        None
    }),
    (next_record_foreign_stage, |s, phase| {
        let name = match phase {
            Phase::RecoverAbort => ".snapshot-abort-terminal.json.stage",
            Phase::MaterializeFailure => ".result.stage.json",
            Phase::FinalizeAbort => ".development-writer-retirement-terminal.json.stage",
        };
        private_file(&s.owner.join(name), b"{\"foreign\":true}");
        None
    }),
    // The trust root of the memoized chain verification: the prebound record
    // that carries the root verification key, and the signed launch.
    (trust_root_prebound_key_rewrite, |s, _| {
        let path = prebound(s);
        let before = fs::metadata(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        let key = value["launch_verification_key"]
            .as_str()
            .unwrap()
            .to_owned();
        let flipped: String = key
            .char_indices()
            .map(|(i, c)| {
                if i == 0 {
                    if c == '0' { '1' } else { '0' }
                } else {
                    c
                }
            })
            .collect();
        let rewritten = text.replacen(&key, &flipped, 1);
        assert_eq!(rewritten.len(), text.len());
        let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        std::io::Write::write_all(&mut file, rewritten.as_bytes()).unwrap();
        file.set_times(fs::FileTimes::new().set_modified(before.modified().unwrap()))
            .unwrap();
        None
    }),
    (trust_root_prebound_new_inode, |s, _| {
        replace_same_bytes(&prebound(s), &s.fixture.scratch.join("aside"));
        None
    }),
    (trust_root_launch_rewrite, |s, _| {
        rewrite_same_length(&kagiroi_broker::native_launch::path(&s.owner), true);
        None
    }),
    (intent_journal_new_inode, |s, _| {
        let path = s.owner.join("snapshot-publication-intent.json");
        replace_same_bytes(&path, &s.fixture.scratch.join("aside"));
        None
    }),
);

/// Each mutation starts with a separate stopped owner and a fresh witness.
fn assert_next_fence_stops(phase: Phase, name: &str) {
    let mutate = mutation(name);
    let s = stale(None);
    phase.prepare(&s);
    let (trigger, next) = phase.frontier(&s);
    let held = fixture_descriptors(&s);
    let (result, observation) = interrupted_by(&s, phase, &trigger, &next, |s| mutate(s, phase));
    assert_eq!(
        fixture_descriptors(&s),
        held,
        "{phase:?} {name}: a stopped phase kept a descriptor"
    );
    let observation =
        observation.unwrap_or_else(|| panic!("{phase:?} {name}: trigger never observed"));
    let error = result.expect_err(&format!(
        "{phase:?} {name}: phase completed ({observation})"
    ));
    assert!(
        !matches!(
            error.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted
        ),
        "{phase:?} {name}: {error}"
    );
    assert!(
        !fsio_exists(&next),
        "{phase:?} {name}: {next:?} published ({observation})"
    );
    assert_eq!(fs::read(&s.roots.active).unwrap(), s.active_bytes, "{name}");
    assert_eq!(
        fs::read(s.fixture.root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n",
        "{name}: Cargo replayed"
    );
}

fn recover_abort_case(declared: &str) {
    assert_next_fence_stops(Phase::RecoverAbort, declared);
}
fn materialize_failure_case(declared: &str) {
    assert_next_fence_stops(Phase::MaterializeFailure, declared);
}
fn finalize_abort_case(declared: &str) {
    assert_next_fence_stops(Phase::FinalizeAbort, declared);
}

/// After the original journals are consumed, the same bytes in a new inode
/// are a resurrection, never the retired journal.
#[test]
fn snapshot_abort_finalization_rejects_a_resurrected_journal_at_the_next_fence() {
    let s = stale(None);
    Phase::FinalizeAbort.prepare(&s);
    let intent = s.owner.join("snapshot-publication-intent.json");
    let saved = fs::read(&intent).unwrap();
    let terminal = s.owner.join("snapshot-journal-retirement-terminal.json");
    let (result, mutated) = std::thread::scope(|scope| {
        let handle = scope.spawn(|| Phase::FinalizeAbort.run(&s));
        let mut mutated = false;
        while !handle.is_finished() {
            if !fsio_exists(&intent) {
                private_file(&intent, &saved);
                mutated = true;
                break;
            }
            std::thread::sleep(Duration::from_micros(100));
        }
        (handle.join().unwrap(), mutated)
    });
    assert!(mutated);
    assert!(result.is_err());
    assert!(!fsio_exists(&terminal));
    assert_eq!(fs::read(&s.roots.active).unwrap(), s.active_bytes);
}

/// Every phase completes in one call at the given size, in the broker's own
/// order through the exact Active retirement (`recovery_completes_once`).
fn completes_once(label: &str, files: u64, bytes: u64) {
    recovery_completes_once(label, stale(Some((files, bytes))));
}

#[test]
fn snapshot_abort_recovery_completes_each_phase_once_at_64_mib() {
    completes_once("64mib", 1, 64 << 20);
}

/// The B2 regression at 1,000 roster nodes. Each phase authenticates the
/// signed chain (plan, every node record and the intent: nodes + 1
/// signatures) exactly once and reuses it at every later fence while all of
/// its inputs are unchanged, so the number of verifications does not grow
/// with the number of fences. Every phase, the closure recheck and the exact
/// Active retirement complete, and no phase keeps a descriptor. The elapsed
/// time of each step is a host diagnostic.
#[test]
fn snapshot_abort_recovery_at_the_node_bound_verifies_the_chain_once_per_phase_and_retires() {
    nodes_complete_once("node-bound", MAX_NODES);
}

fn nodes_complete_once(label: &str, nodes: usize) {
    recovery_completes_once(label, node_stale(nodes));
}

/// The recovery holds a descriptor for every node of the roster. The default
/// soft limit of a Linux login (1024) is less than that and the tests that run
/// at the same time need, so this process uses what its hard limit allows.
fn allow_many_descriptors() {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: both calls only access `limit`.
    unsafe {
        assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit), 0);
        let wanted = limit.rlim_max.min(16_384);
        if limit.rlim_cur < wanted {
            limit.rlim_cur = wanted;
            assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &limit), 0);
        }
    }
}

/// The broker's own order (`recover_abort_owner`, then the flight's terminal
/// validation, closure recheck and exact retirement). Each step completes in
/// one call, verifies the signed chain exactly once (plan, every node record
/// and the intent: roster nodes + 1 signatures) and keeps no descriptor.
fn recovery_completes_once(label: &str, s: Stale) {
    allow_many_descriptors();
    let nodes = json_at(&s.owner, "snapshot-publication-intent.json")["snapshot"]["original_tree"]
        ["nodes"]
        .as_object()
        .unwrap()
        .len();
    let held = fixture_descriptors(&s);
    let step = |name: &str, run: &mut dyn FnMut() -> std::io::Result<()>| {
        let verified = native_recovery::snapshot::signature_verifications();
        let started = Instant::now();
        let result = run();
        println!("snapshot-recovery {label} {name} {:?}", started.elapsed());
        let signatures = native_recovery::snapshot::signature_verifications() - verified;
        result.unwrap_or_else(|e| panic!("{label} {name}: {e}"));
        assert_eq!(
            fixture_descriptors(&s),
            held,
            "{label} {name}: descriptor kept"
        );
        signatures
    };
    let one_chain = nodes as u64 + 1;
    let signatures = step("RecoverAbort", &mut || {
        native_recovery::snapshot::recover_abort(
            &s.roots.active,
            &s.active,
            &s.cleanup,
            &s.interrupt,
        )
        .map(drop)
    });
    assert_eq!(signatures, one_chain, "RecoverAbort");
    let mut source = None;
    let signatures = step("ValidateAbort", &mut || {
        let closed = native_recovery::snapshot::validate_abort(&s.active, &s.cleanup)?;
        source = Some(closed.source().to_owned());
        Ok(())
    });
    assert_eq!(signatures, one_chain, "ValidateAbort");
    let source = source.unwrap();
    let signatures = step("MaterializeFailure", &mut || {
        native_recovery::owner::materialize_failure(
            &s.roots.active,
            &s.active,
            &s.cleanup,
            &source,
            &s.interrupt,
        )
        .map(drop)
    });
    assert_eq!(signatures, one_chain, "MaterializeFailure");
    let mut finalized = None;
    let signatures = step("FinalizeAbort", &mut || {
        finalized = Some(native_recovery::snapshot::finalize_abort(
            &s.roots.active,
            &s.active,
            &s.cleanup,
            &s.interrupt,
        )?);
        Ok(())
    });
    assert_eq!(signatures, one_chain, "FinalizeAbort");
    let finalized = finalized.unwrap();
    let signatures = step("Retirement", &mut || {
        native_recovery::owner::validate(&s.active, None)?;
        native_recovery::recheck_current(&s.roots.active, &s.active, &s.cleanup, &s.interrupt)?;
        finalized.require_current_closed()?;
        scheduler::retire_active(&s.roots, &s.active)
            .map_err(|e| std::io::Error::other(format!("{e:?}")))
    });
    assert_eq!(signatures, one_chain, "Retirement");
    assert!(!fsio_exists(&s.roots.active), "the Active was not retired");
    assert_eq!(
        fs::read(s.fixture.root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
}
