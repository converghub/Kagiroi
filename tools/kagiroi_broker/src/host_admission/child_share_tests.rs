//! A child asks for its parent's whole child budget, so the ledger refuses a
//! second child while the first is recorded, whatever its state.
use super::tests::{FD_TEST, Fixture, Inherited};
use super::*;
use std::time::Duration;

const GIB: u64 = 1 << 30;
/// Fixture root: 12 GiB development cycle, 4 GiB controller resident.
const CHILD_BUDGET: u64 = 8 * GIB;

/// A worker that runs until `release` exists (bounded by its own loop and
/// the supervisor deadline), so its grant stays Started meanwhile.
fn held_worker(f: &Fixture, release: &Path) -> supervise::Spawn {
    let script = format!(
        "i=0; while [ ! -e '{}' ]; do /bin/sleep 0.05; i=$((i+1)); [ $i -gt 1200 ] && exit 3; done; exit 0",
        release.display()
    );
    supervise::Spawn {
        argv: vec![b"/bin/sh".to_vec(), b"-c".to_vec(), script.into_bytes()],
        env: vec![],
        cwd: f.repo.clone(),
        timeout_secs: Some(90),
        stdout: None,
    }
}
fn true_worker(f: &Fixture) -> supervise::Spawn {
    supervise::Spawn {
        argv: vec![b"/usr/bin/true".to_vec()],
        env: vec![],
        cwd: f.repo.clone(),
        timeout_secs: Some(10),
        stdout: None,
    }
}
fn started(f: &Fixture) -> Vec<u64> {
    f.ledger()
        .child_grants
        .iter()
        .filter(|grant| grant.state == managed::State::Started)
        .map(|grant| grant.bytes)
        .collect()
}
fn wait_for_started(f: &Fixture, count: usize) -> Vec<u64> {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let bytes = started(f);
        if bytes.len() == count {
            return bytes;
        }
        assert!(
            Instant::now() < deadline,
            "expected {count} started children, ledger={:?}",
            f.ledger().child_grants
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn assert_budget_refusal(result: io::Result<supervise::Supervised>) {
    let error = result.err().expect("an overcommit must be refused");
    assert!(
        error
            .to_string()
            .contains("host_ram_parent_budget_exceeded"),
        "{error}"
    );
}
fn adopted(f: &Fixture) -> (OwnerAdmission, Handoff) {
    let root = f.root();
    root.begin(&AtomicI32::new(0)).unwrap();
    let handoff = root.handoff().unwrap();
    (root, handoff)
}

#[test]
fn a_running_child_holds_the_whole_budget_and_a_second_is_refused() {
    let _guard = FD_TEST.lock().unwrap();
    let f = Fixture::new();
    let (_root, handoff) = adopted(&f);
    let _inherited = Inherited::new(handoff.file());
    let parent = adopt_parent_from_inherited_fd(&f.repo).unwrap();
    let release = f.repo.join("release-first");
    std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            parent.supervise_child(
                ChildKind::Worker,
                &held_worker(&f, &release),
                &AtomicI32::new(0),
                |_| Ok(()),
            )
        });
        assert_eq!(wait_for_started(&f, 1), vec![CHILD_BUDGET]);
        assert_budget_refusal(parent.supervise_child(
            ChildKind::Worker,
            &true_worker(&f),
            &AtomicI32::new(0),
            |_| panic!("must not spawn"),
        ));
        assert_eq!(f.ledger().child_grants.len(), 1);
        fs::write(&release, b"").unwrap();
        let run = first.join().unwrap().unwrap();
        assert!(run.cleanup_complete() && run.exit_code == 0);
    });
    assert!(f.ledger().child_grants.is_empty());
    assert_eq!(f.ledger().held_bytes(), 12 * GIB);
}

#[test]
fn a_sibling_with_an_unknown_end_keeps_the_budget() {
    let _guard = FD_TEST.lock().unwrap();
    let f = Fixture::new();
    let (_root, handoff) = adopted(&f);
    let _inherited = Inherited::new(handoff.file());
    let parent = adopt_parent_from_inherited_fd(&f.repo).unwrap();
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                TEST_UNKNOWN_CLEANUP.with(|fault| fault.set(true));
                let result = parent.supervise_child(
                    ChildKind::Worker,
                    &true_worker(&f),
                    &AtomicI32::new(0),
                    |_| Ok(()),
                );
                assert!(result.is_err());
            })
            .join()
            .unwrap();
    });
    let ledger = f.ledger();
    assert_eq!(ledger.child_grants.len(), 1);
    assert_eq!(ledger.child_grants[0].bytes, CHILD_BUDGET);
    assert!(matches!(
        ledger.child_grants[0].state,
        managed::State::Held(_)
    ));
    assert_budget_refusal(parent.supervise_child(
        ChildKind::Worker,
        &true_worker(&f),
        &AtomicI32::new(0),
        |_| panic!("must not spawn"),
    ));
    let ledger = f.ledger();
    assert_eq!(ledger.child_grants.len(), 1);
    assert!(matches!(
        ledger.child_grants[0].state,
        managed::State::Held(_)
    ));
    assert_eq!(ledger.held_bytes(), 12 * GIB);
}
