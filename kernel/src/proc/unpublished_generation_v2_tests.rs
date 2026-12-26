use super::*;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Barrier, Mutex, MutexGuard};
use std::thread;

fn selector_candidate_present(cell: usize) -> bool {
    occupied_selector_candidates().any(|candidate| candidate == cell)
}

// The pre-index reader remains a test-only differential oracle. It never
// participates in product admission or supplies a compatibility fallback.
fn dense_selector_admission_oracle(full_pid: u32) -> Option<ExecutionGenerationAdmissionBindingV1> {
    if !abi::proc::exact_pid_identity_is_valid_v1(full_pid) {
        return None;
    }
    let mut found = None;
    for (cell, selector) in GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1.iter().enumerate() {
        let word = selector.load(Ordering::Acquire);
        if word == 0 {
            continue;
        }
        let record = record_for_word(word)?;
        if !CURRENT_ADMISSION_INTEGRITY_CACHE_V1.verifies(&record)
            || usize::from(record.selector_identity.cell()) != cell
            || GENERIC_COHORT_SELECTOR_OWNER_GENERATIONS_V1[cell].load(Ordering::Acquire)
                != record.selector_identity.owner_generation()
        {
            return None;
        }
        if let Some(admission) = record
            .admissions
            .iter()
            .flatten()
            .copied()
            .find(|admission| admission.identity().full_pid() == full_pid)
        {
            if found.is_some() || selector.load(Ordering::Acquire) != word {
                return None;
            }
            found = Some(admission);
        }
    }
    found
}

fn assert_indexed_readers_match_dense(full_pid: u32) {
    let expected = dense_selector_admission_oracle(full_pid);
    assert_eq!(
        published_execution_generation_admission_for_pid_exact(full_pid),
        expected
    );
    assert_eq!(
        current_execution_generation_record_observation_for_pid_exact(full_pid)
            .and_then(|observation| observation.identity_for_pid_exact(full_pid)),
        expected.map(|admission| admission.identity())
    );
}

#[test]
fn selector_candidate_lifetime_spans_prepare_rollback_close_and_retained_record() {
    let _serial = lock_generic_selector_test_state();
    let cell = 2047;
    let owner = reserve_execution_generation_selector_owner_exact(cell).unwrap();
    assert!(selector_candidate_present(usize::from(cell)));
    assert!(reserve_execution_generation_selector_owner_exact(cell).is_err());
    assert!(reserve_execution_generation_selector_owner_exact(4096).is_err());
    let expected = identity(0x10e1, ROOT_A);
    let pending = prepare_execution_generation_selector_exact(&owner).unwrap();
    assert_eq!(
        GENERIC_COHORT_SELECTOR_PREPARED_COUNTS_V1[usize::from(cell)].load(Ordering::Acquire),
        1
    );
    assert!(selector_candidate_present(usize::from(cell)));
    assert!(
        published_execution_generation_admission_for_pid_exact(expected.full_pid()).is_none(),
        "occupied is not published authority"
    );
    drop(pending);
    assert_eq!(
        GENERIC_COHORT_SELECTOR_PREPARED_COUNTS_V1[usize::from(cell)].load(Ordering::Acquire),
        0
    );
    assert!(selector_candidate_present(usize::from(cell)));
    let drops = Rc::new(Cell::new([0; 5]));
    let (resources, auxiliary, authority) =
        publish_single_for_image_replacement(expected, &drops, &owner);
    assert_eq!(
        published_execution_generation_admission_for_pid_exact(expected.full_pid())
            .unwrap()
            .identity(),
        expected
    );
    let record_slot = decode_generic_cohort_record_slot(authority.record_word).unwrap();
    let pin = TestRetirementIdentityPin {
        identity: expected,
        valid: true,
    };
    let permit = take_execution_generation_retirement_permit_set_exact([&pin], authority)
        .unwrap_or_else(|_| panic!("close exact candidate"));
    assert_eq!(
        GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[usize::from(cell)].load(Ordering::Acquire),
        0
    );
    assert!(
        copy_generic_cohort_commit_record_v1(&GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[record_slot])
            .is_some()
    );
    assert!(
        selector_candidate_present(usize::from(cell)),
        "noncurrent retained record keeps owner indexed"
    );
    drop(resources);
    drop(auxiliary);
    permit.retire_all_after_runtime_teardown_infallible();
    assert!(
        selector_candidate_present(usize::from(cell)),
        "record retirement does not retire its owner"
    );
    drop(owner);
    assert!(!selector_candidate_present(usize::from(cell)));
    assert_eq!(drops.get(), [1; 5]);
}

/// A selector-closing exit retains the real cohort gate from before its
/// context/capability terminal guards. Closing under that retained gate must
/// not re-take the gate, must keep a concurrent gate taker (a publication's
/// materializer) out until the gate is released, and a closure refused before
/// the CAS must return the authority with the selector still current.
#[test]
fn retained_cohort_gate_closes_selector_without_reentry_and_excludes_peers() {
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc;
    use std::time::Duration;
    let _serial = lock_generic_selector_test_state();
    let (done_tx, done_rx) = mpsc::channel();
    let worker = thread::spawn(move || {
        let cell = 2046;
        let owner = reserve_execution_generation_selector_owner_exact(cell).unwrap();
        let expected = identity(0x10e4, ROOT_C);
        let drops = Rc::new(Cell::new([0; 5]));
        let (resources, auxiliary, authority) =
            publish_single_for_image_replacement(expected, &drops, &owner);
        let record_word = authority.record_word;
        let current =
            || GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[usize::from(cell)].load(Ordering::Acquire);
        assert_eq!(current(), record_word);

        let peer_entered = Arc::new(AtomicBool::new(false));
        let peer_saw_closed = Arc::new(AtomicBool::new(false));
        let gate = acquire_generic_cohort_commit_gate_custody();
        let peer = {
            let entered = Arc::clone(&peer_entered);
            let saw_closed = Arc::clone(&peer_saw_closed);
            thread::spawn(move || {
                let peer_gate = acquire_generic_cohort_commit_gate_custody();
                entered.store(true, Ordering::Release);
                saw_closed.store(
                    GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[usize::from(cell)]
                        .load(Ordering::Acquire)
                        == 0,
                    Ordering::Release,
                );
                drop(peer_gate);
            })
        };

        // The exit's receipt check under the retained gate (Run C1 re-took it).
        let receipt = recover_generic_cohort_commit_receipt_under_gate_exact(
            &gate,
            authority.selector_identity,
            authority.commit_identity,
        )
        .expect("exact receipt under the retained gate");
        assert_eq!(receipt.record_word(), record_word);
        // Refused before the CAS: authority returned, selector still current.
        let stale = TestRetirementIdentityPin {
            identity: expected,
            valid: false,
        };
        let authority = match take_execution_generation_retirement_permit_set_under_gate_exact(
            &gate,
            [&stale],
            authority,
        ) {
            Ok(_) => panic!("stale identity pin closed the selector"),
            Err(authority) => authority,
        };
        assert!(authority.active);
        assert_eq!(current(), record_word);
        thread::sleep(Duration::from_millis(20));
        assert!(
            !peer_entered.load(Ordering::Acquire),
            "peer entered the retained gate"
        );

        let pin = TestRetirementIdentityPin {
            identity: expected,
            valid: true,
        };
        let permit = take_execution_generation_retirement_permit_set_under_gate_exact(
            &gate,
            [&pin],
            authority,
        )
        .unwrap_or_else(|_| panic!("close under retained gate"));
        assert_eq!(current(), 0);
        assert!(
            !peer_entered.load(Ordering::Acquire),
            "peer entered before release"
        );
        drop(gate);
        peer.join().unwrap();
        assert!(peer_entered.load(Ordering::Acquire));
        assert!(
            peer_saw_closed.load(Ordering::Acquire),
            "peer saw a half-closed selector"
        );

        drop(resources);
        drop(auxiliary);
        permit.retire_all_after_runtime_teardown_infallible();
        drop(owner);
        assert!(!selector_candidate_present(usize::from(cell)));
        assert_eq!(drops.get(), [1; 5]);
        done_tx.send(()).unwrap();
    });
    done_rx
        .recv_timeout(Duration::from_secs(20))
        .expect("closure under the retained gate re-entered the gate");
    worker.join().unwrap();
}

#[test]
fn selector_candidate_readers_match_dense_oracle_at_sparse_and_last_cells() {
    let _serial = lock_generic_selector_test_state();
    let mut published = alloc::vec::Vec::new();
    for (cell, pid, root) in [
        (63, 0x10e3, ROOT_A),
        (64, 0x10e4, ROOT_B),
        (4095, 0x10e5, ROOT_C),
    ] {
        let expected = identity(pid, root);
        let drops = Rc::new(Cell::new([0; 5]));
        let owner = reserve_execution_generation_selector_owner_exact(cell).unwrap();
        let (resources, auxiliary, authority) =
            publish_single_for_image_replacement(expected, &drops, &owner);
        published.push((expected, drops, owner, resources, auxiliary, authority));
    }
    for pid in [0, 0x10e3, 0x10e4, 0x10e5, 0x10ee] {
        let old = dense_selector_admission_oracle(pid);
        assert_eq!(
            published_execution_generation_admission_for_pid_exact(pid),
            old
        );
        assert_eq!(
            current_execution_generation_record_observation_for_pid_exact(pid)
                .and_then(|record| record.identity_for_pid_exact(pid)),
            old.map(|a| a.identity())
        );
    }
    for (expected, drops, owner, resources, auxiliary, authority) in published {
        let cell = usize::from(owner.identity().cell());
        let word = GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[cell].swap(0, Ordering::AcqRel);
        assert!(selector_candidate_present(cell));
        assert_eq!(
            published_execution_generation_admission_for_pid_exact(expected.full_pid()),
            dense_selector_admission_oracle(expected.full_pid())
        );
        assert!(
            current_execution_generation_record_observation_for_pid_exact(expected.full_pid())
                .is_none()
        );
        GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[cell].store(word, Ordering::Release);
        drop(resources);
        drop(auxiliary);
        retire_all([expected], authority);
        drop(owner);
        assert!(!selector_candidate_present(cell));
        assert_eq!(drops.get(), [1; 5]);
    }
}

#[test]
fn selector_candidate_same_word_owner_race_preserves_other_bits() {
    let _serial = lock_generic_selector_test_state();
    let ready = Arc::new(Barrier::new(9));
    let release = Arc::new(Barrier::new(9));
    let base = 3008usize;
    let before = GENERIC_COHORT_SELECTOR_OCCUPIED_WORDS_V1[base / 64].load(Ordering::Acquire);
    let handles: alloc::vec::Vec<_> = (0..8)
        .map(|offset| {
            let ready = Arc::clone(&ready);
            let release = Arc::clone(&release);
            thread::spawn(move || {
                let owner =
                    reserve_execution_generation_selector_owner_exact((base + offset) as u16)
                        .unwrap();
                ready.wait();
                release.wait();
                drop(owner);
            })
        })
        .collect();
    ready.wait();
    for offset in 0..8 {
        assert!(selector_candidate_present(base + offset));
    }
    release.wait();
    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(
        GENERIC_COHORT_SELECTOR_OCCUPIED_WORDS_V1[base / 64].load(Ordering::Acquire),
        before
    );
}

#[test]
fn selector_candidate_owner_aba_does_not_revive_old_record_or_root() {
    let _serial = lock_generic_selector_test_state();
    let old = identity(0x10e6, ROOT_A);
    let new = identity(old.full_pid(), ROOT_B);
    let first = reserve_execution_generation_selector_owner_exact(3071).unwrap();
    let first_identity = first.identity();
    let old_drops = Rc::new(Cell::new([0; 5]));
    let (resources, auxiliary, authority) =
        publish_single_for_image_replacement(old, &old_drops, &first);
    let observation =
        current_execution_generation_record_observation_for_pid_exact(old.full_pid()).unwrap();
    let cached_candidate = occupied_selector_candidates()
        .find(|cell| *cell == 3071)
        .unwrap();
    let old_word =
        GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[cached_candidate].load(Ordering::Acquire);
    drop(resources);
    drop(auxiliary);
    retire_all([old], authority);
    drop(first);
    assert!(!selector_candidate_present(3071));
    let second = reserve_execution_generation_selector_owner_exact(3071).unwrap();
    assert_ne!(first_identity, second.identity());
    let new_drops = Rc::new(Cell::new([0; 5]));
    let (resources, auxiliary, authority) =
        publish_single_for_image_replacement(new, &new_drops, &second);
    // A candidate copied before Drop is an index, not a retained owner. The
    // reader must resolve the actual word and generation after same-cell reuse.
    let new_word =
        GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[cached_candidate].load(Ordering::Acquire);
    assert_ne!(old_word, new_word);
    assert_eq!(
        record_for_word(new_word).unwrap().selector_identity,
        second.identity()
    );
    assert!(!observation.selector_is_current_atomic());
    assert!(
        published_execution_generation_admission_for_pid_root(old.full_pid(), old.root()).is_none()
    );
    assert_eq!(
        published_execution_generation_admission_for_pid_exact(new.full_pid())
            .unwrap()
            .identity(),
        new
    );
    assert_eq!(
        current_execution_generation_record_observation_for_pid_exact(new.full_pid())
            .unwrap()
            .identity_for_pid_exact(new.full_pid()),
        Some(new)
    );
    drop(resources);
    drop(auxiliary);
    retire_all([new], authority);
    drop(second);
    assert!(!selector_candidate_present(3071));
    assert_eq!(old_drops.get(), [1; 5]);
    assert_eq!(new_drops.get(), [1; 5]);
}

#[path = "initial_spawn_endpoint_adapter_tests.rs"]
mod initial_spawn_endpoint_adapter_tests;

#[path = "unpublished_generation_integrity_tests.rs"]
mod integrity_tests;

const ROOT_A: u64 = 0x20_0000;
const ROOT_B: u64 = 0x40_0000;
const ROOT_C: u64 = 0x60_0000;

static GENERIC_SELECTOR_TEST_LOCK: Mutex<()> = Mutex::new(());

fn lock_generic_selector_test_state() -> MutexGuard<'static, ()> {
    GENERIC_SELECTOR_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn initial_spawn_endpoint_real_selector_rotation_preserves_exact_member() {
    use crate::cap::res_table::{ResTable, ResTableError};
    use crate::cap::resid::ResId;
    use crate::proc::initial_spawn_endpoint::InitialSpawnEndpointMemberV1;

    let _serial = lock_generic_selector_test_state();
    for copy_succeeded in [true, false] {
        // Role order intentionally differs from sorted PID order.
        let identities = [identity(0x10a2, ROOT_A), identity(0x10a1, ROOT_B)];
        let expected = identities[1];
        let res = ResId::make(abi::proc::SPAWN_ENDPOINT_RESOURCE_TYPE, expected.full_pid());
        let table = ResTable::<16>::new();
        let mut members = [
            InitialSpawnEndpointMemberV1::unassigned(),
            InitialSpawnEndpointMemberV1::prepare_exact(&table, expected).unwrap(),
        ];
        let original = table.authority_snapshot_of(res).unwrap();
        assert!(InitialSpawnEndpointMemberV1::prepare_exact(&table, expected).is_err());
        assert_eq!(table.authority_snapshot_of(res), Some(original));
        assert!(
            members[1].take_bind_exact(expected, 1).is_none(),
            "hidden is not bind authority"
        );
        let drops = [Rc::new(Cell::new([0; 5])), Rc::new(Cell::new([0; 5]))];
        let selector = reserve_execution_generation_selector_owner_exact(110).unwrap();
        let prepared = prepare(
            [
                staged(identities[0], &drops[0]),
                staged(expected, &drops[1]),
            ],
            identities,
            &selector,
        );
        let commit = prepared.commit_identity();
        let published = prepared
            .commit_with_materializer(commit, materialize_all)
            .unwrap_or_else(|_| panic!("commit"));
        let receipt = published.commit_receipt_exact().unwrap();
        for (member, admission) in members.iter_mut().zip(receipt.admissions()) {
            member.enter_visible_infallible(admission);
        }
        assert!(members[0].take_bind_exact(identities[0], 2).is_none());
        for wrong in [
            identities[0],
            UnpublishedGenerationIdentityV1::try_new(
                expected.full_pid(),
                ROOT_C,
                expected.root_generation(),
                expected.cap_table_owner_generation(),
            )
            .unwrap(),
            UnpublishedGenerationIdentityV1::try_new(
                expected.full_pid(),
                expected.root(),
                expected.root_generation() + 1,
                expected.cap_table_owner_generation(),
            )
            .unwrap(),
        ] {
            assert!(members[1].take_bind_exact(wrong, 3).is_none());
        }
        assert!(
            UnpublishedGenerationIdentityV1::try_new(
                expected.full_pid(),
                expected.root(),
                expected.root_generation(),
                expected.cap_table_owner_generation() + 1
            )
            .is_none()
        );
        assert!(members[1].take_bind_exact(expected, 0).is_none());
        // Normal 623 read custody is Busy for rotation, not owner loss.
        let read = table.pin_authority(res, original).unwrap();
        assert!(members[1].custody_is_exact(expected));
        let mut busy = members[1].take_bind_exact(expected, 4).unwrap();
        assert_eq!(
            busy.rotate_exact(|_, _| panic!("no effect before lock")),
            Err(ResTableError::Locked)
        );
        members[1].restore_bind_infallible(busy, false);
        drop(read);
        let dependency = table.pin_dependency_authority(res, original).unwrap();
        let mut busy = members[1].take_bind_exact(expected, 5).unwrap();
        assert_eq!(
            busy.rotate_exact(|_, _| panic!("no effect with competing pin")),
            Err(ResTableError::DependencyPinned)
        );
        members[1].restore_bind_infallible(busy, false);
        drop(dependency);
        let abandoned = members[1].take_bind_exact(expected, 6).unwrap();
        members[1].restore_bind_infallible(abandoned, false);
        assert_eq!(table.authority_snapshot_of(res), Some(original));
        for nonce in [7, 8] {
            let mut bind = members[1].take_bind_exact(expected, nonce).unwrap();
            assert!(members[1].binding_in_flight());
            assert!(members[1].take_bind_exact(expected, nonce + 10).is_none());
            let before = table.authority_snapshot_of(res).unwrap();
            let rotated = bind
                .rotate_exact(|pid, generation| {
                    assert_eq!(
                        (pid, generation),
                        (expected.full_pid(), u64::from(before.meta.generation))
                    );
                    assert!(
                        table.authority_snapshot_of(res).is_none(),
                        "quarantine under RES lock"
                    );
                    assert!(
                        table
                            .begin_group_exit_reservation(&[expected.full_pid()])
                            .is_err()
                    );
                })
                .unwrap();
            assert_eq!(rotated.meta.generation, before.meta.generation + 1);
            assert_eq!(rotated.incarnation, original.incarnation);
            assert!(
                table.authority_snapshot_of(res).is_none(),
                "member return must precede publication"
            );
            assert!(table.pin_authority(res, rotated).is_err());
            assert!(
                table
                    .begin_group_exit_reservation(&[expected.full_pid()])
                    .is_err()
            );
            let auth = table.authentication_snapshot_of(res).unwrap();
            assert_eq!(auth.meta.generation, rotated.meta.generation);
            assert!(members[0].custody_is_exact(identities[0]));
            members[1].restore_bind_infallible(bind, nonce == 7 || copy_succeeded);
            assert_eq!(table.authority_snapshot_of(res), Some(rotated));
            assert!(members[1].custody_is_exact(expected));
        }
        if !copy_succeeded {
            assert!(
                members[1].take_bind_exact(expected, 9).is_none(),
                "OutcomeUnknown is sticky"
            );
        }
        let (resources, auxiliary, authorities) = published
            .handoff_all_to_runtime_exact(commit)
            .unwrap_or_else(|_| panic!("handoff"));
        let pins = identities.map(|identity| TestRetirementIdentityPin {
            identity,
            valid: true,
        });
        let permits =
            take_execution_generation_retirement_permit_set_exact(pins.each_ref(), authorities)
                .unwrap_or_else(|_| panic!("selector close"));
        assert!(members[1].custody_is_exact(expected));
        drop(resources);
        drop(auxiliary);
        permits.retire_all_after_runtime_teardown_infallible();
        drop(selector);
        assert_eq!(drops[0].get(), [1; 5]);
        assert_eq!(drops[1].get(), [1; 5]);
        // A visible member keeps its endpoint for good; dropping it stops the
        // kernel.
        core::mem::forget(members);
    }
}

struct TestOwner {
    index: usize,
    drops: Rc<Cell<[u8; 5]>>,
    visible_calls: Rc<Cell<u8>>,
    materialized: bool,
    visible_retained: bool,
}

impl Drop for TestOwner {
    fn drop(&mut self) {
        let mut drops = self.drops.get();
        drops[self.index] = drops[self.index]
            .checked_add(1)
            .expect("test owner drop overflow");
        self.drops.set(drops);
    }
}

impl<const N: usize> ExecutionGenerationVisibleRetainedOwnerV1<N> for TestOwner {
    fn enter_visible_retained_ownership_infallible(
        &mut self,
        _identity: UnpublishedGenerationIdentityV1,
        _commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    ) {
        self.visible_calls.set(
            self.visible_calls
                .get()
                .checked_add(1)
                .expect("test visible-call overflow"),
        );
        self.visible_retained = true;
    }
}

struct TestBootInfoOwner {
    owner: TestOwner,
    identity: UnpublishedGenerationIdentityV1,
}

fn test_bootinfo_seal_digest(identity: UnpublishedGenerationIdentityV1) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.test.bootinfo-seal-owner.v1");
    hasher.update(identity.full_pid().to_le_bytes());
    hasher.update(identity.root().to_le_bytes());
    hasher.update(identity.root_generation().to_le_bytes());
    hasher.finalize().into()
}

impl<const N: usize> ExecutionGenerationVisibleRetainedOwnerV1<N> for TestBootInfoOwner {
    fn enter_visible_retained_ownership_infallible(
        &mut self,
        identity: UnpublishedGenerationIdentityV1,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    ) {
        if identity != self.identity {
            panic!("wrong BootInfo visibility identity");
        }
        self.owner
            .enter_visible_retained_ownership_infallible(identity, commit_identity);
    }
}

impl ExecutionGenerationBootInfoSealCustodyV1 for TestBootInfoOwner {
    fn bootinfo_seal_digest_exact(
        &self,
        identity: UnpublishedGenerationIdentityV1,
    ) -> Option<[u8; 32]> {
        if identity != self.identity {
            return None;
        }
        Some(test_bootinfo_seal_digest(identity))
    }
}

struct TestExactSealAuxiliaryV1<const N: usize> {
    participants: [UnpublishedGenerationIdentityV1; N],
    endpoint_set_digest: [u8; 32],
    bootinfo_seal_digests: [[u8; 32]; N],
}

impl<const N: usize> ExecutionGenerationCohortAuxiliaryCustodyV1<N>
    for TestExactSealAuxiliaryV1<N>
{
    fn participant_identities_exact(&self) -> Option<[UnpublishedGenerationIdentityV1; N]> {
        Some(self.participants)
    }

    fn endpoint_set_digest_exact(&self) -> Option<[u8; 32]> {
        Some(self.endpoint_set_digest)
    }

    fn participant_bootinfo_seal_digests_match_exact(&self, actual: [[u8; 32]; N]) -> bool {
        actual == self.bootinfo_seal_digests
    }

    fn enter_visible_retained_ownership_infallible(
        &mut self,
        _commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
    ) {
    }
}

struct TestSelectorPublishedCapPairAuxiliaryV1 {
    participants: [UnpublishedGenerationIdentityV1; 2],
    endpoint_set_digest: [u8; 32],
    pair: Option<crate::cap::table::CapTableCohortGenerationPairCustodyV1>,
    pre_cas_checked: bool,
    post_cas_checked: bool,
}

impl TestSelectorPublishedCapPairAuxiliaryV1 {
    fn into_pair(mut self) -> crate::cap::table::CapTableCohortGenerationPairCustodyV1 {
        assert!(self.pre_cas_checked);
        assert!(self.post_cas_checked);
        self.pair.take().expect("matching CapTable pair custody")
    }
}

impl ExecutionGenerationCohortAuxiliaryCustodyV1<2> for TestSelectorPublishedCapPairAuxiliaryV1 {
    fn participant_identities_exact(&self) -> Option<[UnpublishedGenerationIdentityV1; 2]> {
        Some(self.participants)
    }

    fn endpoint_set_digest_exact(&self) -> Option<[u8; 32]> {
        Some(self.endpoint_set_digest)
    }

    fn participant_bootinfo_seal_digests_match_exact(&self, actual: [[u8; 32]; 2]) -> bool {
        actual == self.participants.map(test_bootinfo_seal_digest)
    }

    fn materialize_hidden_before_selector_cas_infallible(
        &mut self,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<2>,
    ) {
        assert_eq!(commit_identity.participant_count(), 2);
        assert_eq!(commit_identity.auxiliary_digest(), self.endpoint_set_digest);
        let pair = self.pair.as_ref().expect("matching hidden CapTable pair");
        assert_eq!(pair.identity_pair(), self.participants);
        assert!(pair.hidden_resident_exact());
        assert!(!pair.selector_published_hidden_resident_exact());
        assert!(!self.pre_cas_checked);
        assert!(!self.post_cas_checked);
        self.pre_cas_checked = true;
    }

    fn enter_visible_retained_ownership_infallible(
        &mut self,
        commit_identity: ExecutionGenerationCohortCommitIdentityV1<2>,
    ) {
        assert!(self.pre_cas_checked);
        assert!(!self.post_cas_checked);
        assert_eq!(commit_identity.participant_count(), 2);
        assert_eq!(commit_identity.auxiliary_digest(), self.endpoint_set_digest);
        let pair = self
            .pair
            .as_ref()
            .expect("matching published CapTable pair");
        assert!(!pair.hidden_resident_exact());
        assert!(pair.selector_published_hidden_resident_exact());
        let pair = self
            .pair
            .take()
            .expect("matching CapTable pair visibility owner")
            .enter_visible_retained_ownership_infallible();
        assert!(pair.visible_retained_exact());
        assert!(!pair.selector_published_hidden_resident_exact());
        self.pair = Some(pair);
        self.post_cas_checked = true;
    }
}

type TestResources = UnpublishedGenerationResourceOwnersV1<
    TestOwner,
    TestOwner,
    TestOwner,
    TestOwner,
    TestBootInfoOwner,
>;
type TestGeneration = UnpublishedProcessGenerationV1<TestResources>;

fn identity(full_pid: u32, root: u64) -> UnpublishedGenerationIdentityV1 {
    UnpublishedGenerationIdentityV1::try_new(full_pid, root, 7, u64::from(full_pid))
        .expect("valid test identity")
}

fn resources(
    identity: UnpublishedGenerationIdentityV1,
    drops: &Rc<Cell<[u8; 5]>>,
) -> TestResources {
    resources_with_visibility_calls(identity, drops, &Rc::new(Cell::new(0)))
}

fn resources_with_visibility_calls(
    identity: UnpublishedGenerationIdentityV1,
    drops: &Rc<Cell<[u8; 5]>>,
    visible_calls: &Rc<Cell<u8>>,
) -> TestResources {
    let owner = |index| TestOwner {
        index,
        drops: Rc::clone(drops),
        visible_calls: Rc::clone(visible_calls),
        materialized: false,
        visible_retained: false,
    };
    UnpublishedGenerationResourceOwnersV1::new(
        identity,
        owner(0),
        owner(1),
        owner(2),
        owner(3),
        TestBootInfoOwner {
            owner: owner(4),
            identity,
        },
    )
}

fn staged(identity: UnpublishedGenerationIdentityV1, drops: &Rc<Cell<[u8; 5]>>) -> TestGeneration {
    UnpublishedProcessGenerationV1::reserve(identity)
        .stage_resources(identity, resources(identity, drops))
        .unwrap_or_else(|_| panic!("stage exact resources"))
}

fn staged_with_visibility_calls(
    identity: UnpublishedGenerationIdentityV1,
    drops: &Rc<Cell<[u8; 5]>>,
    visible_calls: &Rc<Cell<u8>>,
) -> TestGeneration {
    UnpublishedProcessGenerationV1::reserve(identity)
        .stage_resources(
            identity,
            resources_with_visibility_calls(identity, drops, visible_calls),
        )
        .unwrap_or_else(|_| panic!("stage exact resources with visibility tracking"))
}

fn prepare<const N: usize>(
    participants: [TestGeneration; N],
    identities: [UnpublishedGenerationIdentityV1; N],
    selector_owner: &ExecutionGenerationSelectorOwnerV1,
) -> PreparedExecutionGenerationCohortV1<TestResources, NoEndpointSetCohortCustodyV1<N>, N> {
    let auxiliary =
        NoEndpointSetCohortCustodyV1::prepare_exact(identities).expect("no endpoint custody");
    let selector =
        prepare_execution_generation_selector_exact(selector_owner).expect("selector token");
    prepare_generation_cohort_commit_exact(participants, identities, auxiliary, selector)
        .unwrap_or_else(|_| panic!("prepare exact cohort"))
}

fn materialize_all<const N: usize>(
    resources: &mut [TestResources; N],
    _auxiliary: &mut NoEndpointSetCohortCustodyV1<N>,
    commit_identity: ExecutionGenerationCohortCommitIdentityV1<N>,
) {
    assert_eq!(
        commit_identity.participant_count(),
        u8::try_from(N).expect("bounded participant count")
    );
    for resource in resources {
        resource.with_parts_mut(|address, _, _, _, bootinfo| {
            address.materialized = true;
            bootinfo.owner.materialized = true;
        });
    }
}

fn rollback_all<const N: usize>(
    resources: [TestResources; N],
    auxiliary: NoEndpointSetCohortCustodyV1<N>,
    identities: [UnpublishedGenerationIdentityV1; N],
) -> [GenerationRollbackReceiptV1; N] {
    drop(resources);
    drop(auxiliary);
    identities.map(|identity| GenerationRollbackReceiptV1::new(identity, 5, true))
}

struct TestRetirementIdentityPin {
    identity: UnpublishedGenerationIdentityV1,
    valid: bool,
}

impl ExecutionGenerationRetirementIdentityPinV1 for TestRetirementIdentityPin {
    fn revalidate_execution_generation_identity(&self) -> bool {
        self.valid
    }

    fn execution_generation_full_pid(&self) -> u32 {
        self.identity.full_pid()
    }

    fn execution_generation_root(&self) -> u64 {
        self.identity.root()
    }

    fn execution_generation_root_generation(&self) -> u64 {
        self.identity.root_generation()
    }
}

fn retire_all<const N: usize>(
    identities: [UnpublishedGenerationIdentityV1; N],
    authority_set: ExecutionGenerationRuntimeRetirementAuthoritySetV1<N>,
) {
    assert_eq!(authority_set.identities(), identities);
    let pins = identities.map(|identity| TestRetirementIdentityPin {
        identity,
        valid: true,
    });
    let permit_set =
        take_execution_generation_retirement_permit_set_exact(pins.each_ref(), authority_set)
            .unwrap_or_else(|_| panic!("exact retirement authority set"));
    for (identity, permit) in identities.into_iter().zip(permit_set.permits_exact()) {
        assert_eq!(permit.identity(), identity);
        let expected_pin = TestRetirementIdentityPin {
            identity,
            valid: true,
        };
        assert!(expected_pin.revalidate_execution_generation_identity());
    }
    permit_set.retire_all_after_runtime_teardown_infallible();
}

#[test]
fn n2_selector_cas_loss_after_hidden_materialization_returns_complete_cohort_for_rollback() {
    let _serial = lock_generic_selector_test_state();
    let identities = [identity(0x11b1, ROOT_A), identity(0x11b2, ROOT_B)];
    let drops = [Rc::new(Cell::new([0; 5])), Rc::new(Cell::new([0; 5]))];
    let visible_calls = [Rc::new(Cell::new(0)), Rc::new(Cell::new(0))];
    let selector_owner =
        reserve_execution_generation_selector_owner_exact(119).expect("N=2 selector owner");
    let cohort = prepare(
        [
            staged_with_visibility_calls(identities[0], &drops[0], &visible_calls[0]),
            staged_with_visibility_calls(identities[1], &drops[1], &visible_calls[1]),
        ],
        identities,
        &selector_owner,
    );
    let commit_identity = cohort.commit_identity();
    let materializer_calls = Cell::new(0u8);
    let cas_loss_arm = arm_generic_cohort_n2_selector_cas_loss_once_for_test();
    let (error, cohort) = match cohort.commit_with_materializer(
        commit_identity,
        |resources, auxiliary, materializer_commit| {
            materializer_calls.set(
                materializer_calls
                    .get()
                    .checked_add(1)
                    .expect("materializer call overflow"),
            );
            materialize_all(resources, auxiliary, materializer_commit);
            assert!(resources.iter().all(|resource| {
                resource.address_space().materialized && resource.bootinfo().owner.materialized
            }));
        },
    ) {
        Ok(_) => panic!("injected selector CAS loss published the N=2 cohort"),
        Err(rejected) => rejected,
    };
    assert_eq!(
        error,
        GenerationCohortValidationErrorV1::SelectorStateChanged
    );
    assert!(cas_loss_arm.consumed());
    assert_eq!(materializer_calls.get(), 1);
    assert_eq!(visible_calls[0].get(), 0);
    assert_eq!(visible_calls[1].get(), 0);
    assert!(
        identities.iter().all(|identity| {
            !execution_generation_commit_is_published_exact(identity.full_pid(), identity.root())
        }),
        "CAS loss must not expose either participant"
    );

    let rollback_calls = Cell::new(0u8);
    let rolled_back = cohort
        .rollback_all_before_cas(
            commit_identity,
            |resources, auxiliary, rollback_identities| {
                rollback_calls.set(
                    rollback_calls
                        .get()
                        .checked_add(1)
                        .expect("whole rollback call overflow"),
                );
                for (resource, expected) in resources.iter().zip(rollback_identities) {
                    assert_eq!(resource.identity(), expected);
                    assert!(resource.address_space().materialized);
                    assert!(resource.bootinfo().owner.materialized);
                    assert!(!resource.address_space().visible_retained);
                    assert!(!resource.proc_mem().visible_retained);
                    assert!(!resource.allocator_res().visible_retained);
                    assert!(!resource.cap_table().visible_retained);
                    assert!(!resource.bootinfo().owner.visible_retained);
                }
                drop(resources);
                drop(auxiliary);
                rollback_identities
                    .map(|identity| GenerationRollbackReceiptV1::new(identity, 5, true))
            },
        )
        .unwrap_or_else(|_| panic!("whole rollback after injected selector CAS loss"));
    let receipts = rolled_back.receipts();
    assert_eq!(rollback_calls.get(), 1);
    assert_eq!(receipts.map(|receipt| receipt.identity), identities);
    assert!(
        receipts
            .iter()
            .all(|receipt| { receipt.returned_owner_slots == 5 && receipt.reservation_released }),
        "both exact rollback receipts must return all five owner slots"
    );
    assert_eq!(visible_calls[0].get(), 0);
    assert_eq!(visible_calls[1].get(), 0);
    assert_eq!(drops[0].get(), [1; 5]);
    assert_eq!(drops[1].get(), [1; 5]);
    drop(cas_loss_arm);
    drop(selector_owner);
}

#[test]
fn producer_isolated_spsc_t1b_pre_cas_rejects_substituted_participant_seal_digest() {
    let _serial = lock_generic_selector_test_state();
    let identities = [identity(0x11a1, ROOT_A), identity(0x11a2, ROOT_B)];
    let drops = [Rc::new(Cell::new([0; 5])), Rc::new(Cell::new([0; 5]))];
    let selector_owner =
        reserve_execution_generation_selector_owner_exact(118).expect("selector owner");
    let selector =
        prepare_execution_generation_selector_exact(&selector_owner).expect("selector token");
    let mut seal_digests = identities.map(test_bootinfo_seal_digest);
    seal_digests[1][0] ^= 0x80;
    let auxiliary = TestExactSealAuxiliaryV1 {
        participants: identities,
        endpoint_set_digest: [0xA5; 32],
        bootinfo_seal_digests: seal_digests,
    };
    let rejected = prepare_generation_cohort_commit_exact(
        [
            staged(identities[0], &drops[0]),
            staged(identities[1], &drops[1]),
        ],
        identities,
        auxiliary,
        selector,
    );
    let (error, participants, auxiliary, selector) = match rejected {
        Ok(_) => panic!("substituted participant seal digest entered cohort"),
        Err(rejected) => rejected,
    };
    assert_eq!(
        error,
        GenerationCohortValidationErrorV1::AdmissionEvidenceInvalid
    );
    drop(auxiliary);
    drop(selector);
    for (participant, expected) in participants.into_iter().zip(identities) {
        participant
            .prepare_rollback_before_cas(expected)
            .unwrap_or_else(|_| panic!("rejected participant rollback"))
            .finish_fully_rolled_back(|resources, identity| {
                drop(resources);
                GenerationRollbackReceiptV1::new(identity, 5, true)
            });
    }
    drop(selector_owner);
    assert_eq!(drops[0].get(), [1; 5]);
    assert_eq!(drops[1].get(), [1; 5]);
}

#[test]
fn selector_published_hidden_cap_pair_confirmation_is_exact_and_phase_bounded() {
    let _serial = lock_generic_selector_test_state();
    let identities = [identity(0x12a1, ROOT_A), identity(0x12a2, ROOT_B)];
    let drops = [Rc::new(Cell::new([0; 5])), Rc::new(Cell::new([0; 5]))];
    let bind_hidden_pair = |pair_identities| {
        let owner =
            crate::cap::table::claim_unpublished_generation_owner_pair_exact(pair_identities)
                .expect("claim exact CapTable pair");
        crate::cap::table::bind_cohort_generation_claim_owner_pair_exact(owner, pair_identities)
            .unwrap_or_else(|_| panic!("bind exact CapTable pair"))
            .finish_hidden_staging_infallible()
    };
    let pair = bind_hidden_pair(identities);
    assert!(pair.hidden_resident_exact());
    assert!(!pair.selector_published_hidden_resident_exact());

    let selector_owner =
        reserve_execution_generation_selector_owner_exact(122).expect("selector owner");
    let selector =
        prepare_execution_generation_selector_exact(&selector_owner).expect("selector token");
    let endpoint_set_digest = [0xB6; 32];
    let auxiliary = TestSelectorPublishedCapPairAuxiliaryV1 {
        participants: identities,
        endpoint_set_digest,
        pair: Some(pair),
        pre_cas_checked: false,
        post_cas_checked: false,
    };
    let cohort = prepare_generation_cohort_commit_exact(
        [
            staged(identities[0], &drops[0]),
            staged(identities[1], &drops[1]),
        ],
        identities,
        auxiliary,
        selector,
    )
    .unwrap_or_else(|_| panic!("prepare selector-published CapTable pair cohort"));
    let commit_identity = cohort.commit_identity();
    let published = cohort
        .commit_with_materializer(
            commit_identity,
            |resources, _auxiliary, materializer_commit| {
                assert_eq!(materializer_commit, commit_identity);
                for resource in resources {
                    resource.with_parts_mut(|address, _, _, _, bootinfo| {
                        address.materialized = true;
                        bootinfo.owner.materialized = true;
                    });
                }
            },
        )
        .unwrap_or_else(|_| panic!("publish selector-published CapTable pair cohort"));
    let (resources, auxiliary, retirement_authorities) = published
        .handoff_all_to_runtime_exact(commit_identity)
        .unwrap_or_else(|_| panic!("selector-published CapTable pair runtime handoff"));
    let pair = auxiliary.into_pair();
    assert!(pair.visible_retained_exact());
    assert!(!pair.selector_published_hidden_resident_exact());

    let wrong_identities = [identity(0x12a3, 0x80_0000), identity(0x12a4, 0xa0_0000)];
    let wrong_pair = bind_hidden_pair(wrong_identities);
    assert!(wrong_pair.hidden_resident_exact());
    assert!(!wrong_pair.selector_published_hidden_resident_exact());
    drop(wrong_pair);

    let pids = identities.map(UnpublishedGenerationIdentityV1::full_pid);
    let members = crate::sched::execution_retirement_core::ExactPidSetV1::<2>::from_sorted(&pids)
        .expect("exact CapTable pair terminal members");
    crate::cap::table::prepare_generation_terminal(members)
        .expect("seal visible CapTable pair")
        .arm_terminal_commit()
        .commit_for_reversible_release();
    // The kernel never retires a published pair; the test only frees its tables.
    core::mem::forget(pair);
    drop(resources);
    retire_all(identities, retirement_authorities);
    drop(selector_owner);
    assert_eq!(drops[0].get(), [1; 5]);
    assert_eq!(drops[1].get(), [1; 5]);
}

#[test]
fn selector_cas_is_the_final_visibility_frontier() {
    let _serial = lock_generic_selector_test_state();
    let expected = identity(0x1051, ROOT_A);
    let drops = Rc::new(Cell::new([0; 5]));
    let selector_owner =
        reserve_execution_generation_selector_owner_exact(105).expect("selector owner");
    let cohort = prepare([staged(expected, &drops)], [expected], &selector_owner);
    let commit_identity = cohort.commit_identity();
    assert!(!execution_generation_commit_is_published_exact(
        expected.full_pid(),
        expected.root()
    ));
    assert!(
        recover_generic_cohort_commit_receipt_exact(selector_owner.identity(), commit_identity,)
            .is_none(),
        "prepared record must not materialize a terminal receipt before CAS"
    );
    let published = cohort
        .commit_with_materializer(commit_identity, |resources, auxiliary, identity| {
            assert!(!execution_generation_commit_is_published_exact(
                expected.full_pid(),
                expected.root()
            ));
            assert!(
                !thread::spawn(move || execution_generation_commit_is_published_exact(
                    expected.full_pid(),
                    expected.root()
                ))
                .join()
                .expect("concurrent reader")
            );
            materialize_all(resources, auxiliary, identity);
        })
        .unwrap_or_else(|_| panic!("final frontier commit"));
    assert!(execution_generation_commit_is_published_exact(
        expected.full_pid(),
        expected.root()
    ));
    let receipt = published
        .commit_receipt_exact()
        .expect("post-CAS typed receipt");
    assert_eq!(receipt.schema(), "kagiroi.generic_cohort_commit.receipt.v1");
    assert_eq!(receipt.commit_identity(), commit_identity);
    assert_eq!(receipt.admissions()[0].identity(), expected);
    assert_eq!(
        receipt.predecessor_record_word(),
        GENERIC_COHORT_COMMIT_RECORD_FREE_V1
    );
    assert_eq!(receipt.predecessor_commit_epoch(), 0);
    assert!(receipt.integrity_is_exact());
    let recovered =
        recover_generic_cohort_commit_receipt_exact(receipt.selector_identity(), commit_identity)
            .expect("lost receipt reconstructs from exact commit record");
    assert_eq!(recovered, receipt);
    assert_ne!(recovered.receipt_digest(), [0; 32]);
    assert_ne!(recovered.record_digest(), [0; 32]);
    let mut corrupted = recovered;
    corrupted.receipt_digest[0] ^= 0x80;
    assert!(!corrupted.integrity_is_exact());
    let mut predecessor_corrupted = recovered;
    predecessor_corrupted.predecessor_commit_epoch = 1;
    assert!(
        !predecessor_corrupted.integrity_is_exact(),
        "receipt digest and structural integrity bind the predecessor epoch"
    );
    let slot = decode_generic_cohort_record_slot(recovered.record_word()).unwrap() as u64;
    let other = (slot + 1) % abi::proc::PID_SLOT_COUNT_V1 as u64;
    let generation = recovered.selector_generation;
    for (exact, predecessor_generation, predecessor_slot) in [
        (true, generation - 1, other),
        (false, generation - 1, slot),
        (false, generation, slot),
        (false, generation + 1, other),
    ] {
        let mut receipt = recovered;
        receipt.predecessor_record_word = (predecessor_generation
            << GENERIC_COHORT_COMMIT_RECORD_SLOT_BITS_V1)
            | (predecessor_slot + 1);
        receipt.predecessor_commit_epoch = 1;
        receipt.receipt_digest = receipt.computed_digest();
        assert_eq!(
            receipt.integrity_is_exact(),
            exact,
            "predecessor generation {predecessor_generation} slot {predecessor_slot}"
        );
    }
    let mut wrong_slot = recovered;
    wrong_slot.record_word &= !GENERIC_COHORT_COMMIT_RECORD_SLOT_MASK_V1;
    assert!(!wrong_slot.integrity_is_exact());
    let mut wrong_record_digest = recovered;
    wrong_record_digest.record_digest[0] ^= 0x01;
    assert!(!wrong_record_digest.integrity_is_exact());
    let wrong_selector = ExecutionGenerationSelectorCellIdentityV1 {
        cell: recovered.selector_identity().cell(),
        owner_generation: recovered
            .selector_identity()
            .owner_generation()
            .checked_add(1)
            .expect("test selector generation"),
    };
    assert!(
        recover_generic_cohort_commit_receipt_exact(wrong_selector, commit_identity,).is_none()
    );
    let ([resources], auxiliary, retirement_authorities) = published
        .handoff_all_to_runtime_exact(commit_identity)
        .unwrap_or_else(|_| panic!("runtime handoff"));
    assert!(resources.address_space().materialized);
    assert!(resources.address_space().visible_retained);
    assert!(resources.bootinfo().owner.materialized);
    assert!(resources.bootinfo().owner.visible_retained);
    drop(resources);
    drop(auxiliary);
    retire_all([expected], retirement_authorities);
    assert!(
        recover_generic_cohort_commit_receipt_exact(receipt.selector_identity(), commit_identity,)
            .is_none(),
        "retired record cannot reconstruct a stale receipt"
    );
    drop(selector_owner);
    assert_eq!(drops.get(), [1; 5]);
}

#[test]
fn a_reader_never_sees_only_one_member_of_a_pair() {
    let _serial = lock_generic_selector_test_state();
    let identities = [identity(0x11c1, ROOT_A), identity(0x11c2, ROOT_B)];
    let drops = [Rc::new(Cell::new([0; 5])), Rc::new(Cell::new([0; 5]))];
    let selector_owner =
        reserve_execution_generation_selector_owner_exact(123).expect("selector owner");
    let cohort = prepare(
        [
            staged(identities[0], &drops[0]),
            staged(identities[1], &drops[1]),
        ],
        identities,
        &selector_owner,
    );
    let commit_identity = cohort.commit_identity();
    let visible = |member: UnpublishedGenerationIdentityV1| {
        execution_generation_commit_is_published_exact(member.full_pid(), member.root())
    };
    let published = thread::scope(|scope| {
        // Rendezvous before committing. Disconnecting the channel on every
        // exit also stops the reader if the materializer panics.
        let (start, running) = std::sync::mpsc::sync_channel(0);
        let reader = scope.spawn(move || {
            assert_eq!(identities.map(visible), [false; 2]);
            running.recv().expect("start reading");
            while let Err(std::sync::mpsc::TryRecvError::Empty) = running.try_recv() {
                // Publication may fall between reads. Once either member
                // is visible the next read must see its peer as well.
                for [first, second] in [identities, [identities[1], identities[0]]] {
                    if visible(first) {
                        assert!(visible(second), "only one member is visible");
                    }
                }
                thread::yield_now();
            }
            assert_eq!(identities.map(visible), [true; 2]);
        });
        start.send(()).expect("reader ready");
        let published =
            cohort.commit_with_materializer(commit_identity, |resources, auxiliary, commit| {
                assert_eq!(identities.map(visible), [false; 2]);
                materialize_all(resources, auxiliary, commit);
                assert_eq!(identities.map(visible), [false; 2]);
            });
        drop(start);
        reader.join().expect("reader observed the pair");
        published.unwrap_or_else(|_| panic!("commit the pair"))
    });
    let (resources, auxiliary, authorities) = published
        .handoff_all_to_runtime_exact(commit_identity)
        .unwrap_or_else(|_| panic!("runtime handoff"));
    drop(resources);
    drop(auxiliary);
    retire_all(identities, authorities);
    drop(selector_owner);
}

#[test]
fn old_and_replacement_generations_share_pid_index_without_permit_alias() {
    let _serial = lock_generic_selector_test_state();
    let old = identity(0x1061, ROOT_A);
    let replacement = identity(0x2061, ROOT_B);
    assert_eq!(
        old.full_pid() & abi::proc::PID_SLOT_MASK_V1,
        replacement.full_pid() & abi::proc::PID_SLOT_MASK_V1
    );
    let old_drops = Rc::new(Cell::new([0; 5]));
    let replacement_drops = Rc::new(Cell::new([0; 5]));
    let selector_owner =
        reserve_execution_generation_selector_owner_exact(106).expect("selector owner");

    let old_cohort = prepare([staged(old, &old_drops)], [old], &selector_owner);
    let old_commit = old_cohort.commit_identity();
    let old_published = old_cohort
        .commit_with_materializer(old_commit, materialize_all)
        .unwrap_or_else(|_| panic!("old commit"));
    let old_receipt = old_published
        .commit_receipt_exact()
        .expect("old exact commit receipt");
    let ([old_resources], old_auxiliary, old_retirement_authorities) = old_published
        .handoff_all_to_runtime_exact(old_commit)
        .unwrap_or_else(|_| panic!("old handoff"));

    let replacement_cohort = prepare(
        [staged(replacement, &replacement_drops)],
        [replacement],
        &selector_owner,
    );
    let replacement_commit = replacement_cohort.commit_identity();
    assert!(replacement_commit.commit_epoch() > old_commit.commit_epoch());
    let replacement_published = replacement_cohort
        .commit_with_materializer(replacement_commit, materialize_all)
        .unwrap_or_else(|_| panic!("replacement commit"));
    let ([replacement_resources], replacement_auxiliary, replacement_retirement_authorities) =
        replacement_published
            .handoff_all_to_runtime_exact(replacement_commit)
            .unwrap_or_else(|_| panic!("replacement handoff"));

    assert!(!execution_generation_commit_is_published_exact(
        old.full_pid(),
        old.root()
    ));
    assert!(execution_generation_commit_is_published_exact(
        replacement.full_pid(),
        replacement.root()
    ));
    assert_eq!(
        recover_generic_cohort_commit_receipt_exact(old_receipt.selector_identity(), old_commit,),
        Some(old_receipt),
        "retained predecessor remains reconstructible from its exact record"
    );

    drop(old_resources);
    drop(old_auxiliary);
    retire_all([old], old_retirement_authorities);
    assert!(
        recover_generic_cohort_commit_receipt_exact(old_receipt.selector_identity(), old_commit,)
            .is_none()
    );
    assert!(execution_generation_commit_is_published_exact(
        replacement.full_pid(),
        replacement.root()
    ));

    drop(replacement_resources);
    drop(replacement_auxiliary);
    retire_all([replacement], replacement_retirement_authorities);
    assert!(!execution_generation_commit_is_published_exact(
        replacement.full_pid(),
        replacement.root()
    ));
    drop(selector_owner);
    assert_eq!(old_drops.get(), [1; 5]);
    assert_eq!(replacement_drops.get(), [1; 5]);
}

#[test]
fn duplicate_pid_index_inside_one_cohort_is_rejected_before_owner_move() {
    let _serial = lock_generic_selector_test_state();
    let first = identity(0x1071, ROOT_A);
    let alias_index = identity(0x2071, ROOT_B);
    let drops = [Rc::new(Cell::new([0; 5])), Rc::new(Cell::new([0; 5]))];
    let selector_owner =
        reserve_execution_generation_selector_owner_exact(107).expect("selector owner");
    let selector = prepare_execution_generation_selector_exact(&selector_owner).expect("selector");
    let auxiliary =
        NoEndpointSetCohortCustodyV1::prepare_exact([first, alias_index]).expect("auxiliary");
    let rejected = prepare_generation_cohort_commit_exact(
        [staged(first, &drops[0]), staged(alias_index, &drops[1])],
        [first, alias_index],
        auxiliary,
        selector,
    );
    let (error, participants, auxiliary, selector) = match rejected {
        Ok(_) => panic!("same PID index cohort must be rejected"),
        Err(rejected) => rejected,
    };
    assert_eq!(
        error,
        GenerationCohortValidationErrorV1::DuplicateParticipant
    );
    drop(auxiliary);
    drop(selector);
    for (participant, expected) in participants.into_iter().zip([first, alias_index]) {
        let prepared = participant
            .prepare_rollback_before_cas(expected)
            .unwrap_or_else(|_| panic!("participant rollback"));
        let rolled_back = prepared.finish_fully_rolled_back(|resources, identity| {
            drop(resources);
            GenerationRollbackReceiptV1::new(identity, 5, true)
        });
        assert_eq!(rolled_back.identity(), expected);
    }
    drop(selector_owner);
    assert_eq!(drops[0].get(), [1; 5]);
    assert_eq!(drops[1].get(), [1; 5]);
}

#[test]
fn wrong_commit_identity_never_runs_hidden_materializer() {
    let _serial = lock_generic_selector_test_state();
    let expected = identity(0x1081, ROOT_A);
    let drops = Rc::new(Cell::new([0; 5]));
    let selector_owner =
        reserve_execution_generation_selector_owner_exact(108).expect("selector owner");
    let cohort = prepare([staged(expected, &drops)], [expected], &selector_owner);
    let commit_identity = cohort.commit_identity();
    let wrong_commit = ExecutionGenerationCohortCommitIdentityV1 {
        commit_epoch: commit_identity
            .commit_epoch()
            .checked_add(1)
            .expect("test epoch"),
        participant_count: commit_identity.participant_count(),
        participant_digest: commit_identity.participant_digest(),
        auxiliary_digest: commit_identity.auxiliary_digest(),
    };
    let (error, cohort) = match cohort.commit_with_materializer(wrong_commit, |_, _, _| {
        panic!("wrong commit must not materialize")
    }) {
        Ok(_) => panic!("wrong commit accepted"),
        Err(rejected) => rejected,
    };
    assert_eq!(
        error,
        GenerationCohortValidationErrorV1::WrongCommitIdentity
    );
    let rolled_back = cohort
        .rollback_all_before_cas(commit_identity, rollback_all)
        .unwrap_or_else(|_| panic!("rollback after wrong commit"));
    assert_eq!(rolled_back.receipts()[0].identity, expected);
    drop(selector_owner);
    assert_eq!(drops.get(), [1; 5]);
}

#[test]
fn stale_selector_returns_the_complete_hidden_cohort_for_rollback() {
    let _serial = lock_generic_selector_test_state();
    let first = identity(0x1091, ROOT_A);
    let stale = identity(0x1092, ROOT_B);
    let first_drops = Rc::new(Cell::new([0; 5]));
    let stale_drops = Rc::new(Cell::new([0; 5]));
    let selector_owner =
        reserve_execution_generation_selector_owner_exact(109).expect("selector owner");
    let first_cohort = prepare([staged(first, &first_drops)], [first], &selector_owner);
    let stale_cohort = prepare([staged(stale, &stale_drops)], [stale], &selector_owner);
    let first_commit = first_cohort.commit_identity();
    let first_published = first_cohort
        .commit_with_materializer(first_commit, materialize_all)
        .unwrap_or_else(|_| panic!("first selector commit"));
    let stale_commit = stale_cohort.commit_identity();
    let (error, stale_cohort) = match stale_cohort
        .commit_with_materializer(stale_commit, |_, _, _| {
            panic!("stale selector must not materialize")
        }) {
        Ok(_) => panic!("stale selector committed"),
        Err(rejected) => rejected,
    };
    assert_eq!(
        error,
        GenerationCohortValidationErrorV1::SelectorStateChanged
    );
    stale_cohort
        .rollback_all_before_cas(stale_commit, rollback_all)
        .unwrap_or_else(|_| panic!("stale cohort rollback"));
    assert_eq!(stale_drops.get(), [1; 5]);

    let ([first_resources], first_auxiliary, first_authority_set) = first_published
        .handoff_all_to_runtime_exact(first_commit)
        .unwrap_or_else(|_| panic!("first runtime handoff"));
    drop(first_resources);
    drop(first_auxiliary);
    retire_all([first], first_authority_set);
    drop(selector_owner);
    assert_eq!(first_drops.get(), [1; 5]);
}

#[test]
fn retained_selector_observation_rejects_close_replacement_owner_reuse_and_record_reclaim() {
    let _serial = lock_generic_selector_test_state();
    let expected = identity(0x10d3, ROOT_A);
    let drops = Rc::new(Cell::new([0; 5]));
    let selector_owner = reserve_execution_generation_selector_owner_exact(122).unwrap();
    let cohort = prepare([staged(expected, &drops)], [expected], &selector_owner);
    let commit_identity = cohort.commit_identity();
    let published = cohort
        .commit_with_materializer(commit_identity, materialize_all)
        .unwrap_or_else(|_| panic!("record commit"));
    let ([resources], auxiliary, authority_set) = published
        .handoff_all_to_runtime_exact(commit_identity)
        .unwrap_or_else(|_| panic!("record handoff"));
    let observation =
        current_execution_generation_record_observation_for_pid_exact(expected.full_pid())
            .expect("exact current record");
    assert_eq!(
        observation.identity_for_pid_exact(expected.full_pid()),
        Some(expected)
    );
    let cell = usize::from(observation.selector_identity().cell());
    let slot = decode_generic_cohort_record_slot(observation.record_word()).unwrap();
    let current = &GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[cell];
    let owner = &GENERIC_COHORT_SELECTOR_OWNER_GENERATIONS_V1[cell];
    let reservation = &GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[slot].reservation_word;
    // Holding the record write guard demonstrates that the late observation
    // never reacquires either a shared or exclusive record lock.
    let write_guard = GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[slot].record.write();
    assert!(observation.selector_is_current_atomic());
    for wrong_word in [0, observation.record_word() ^ (1u64 << 40)] {
        current.store(wrong_word, Ordering::Release);
        assert!(!observation.selector_is_current_atomic());
        current.store(observation.record_word(), Ordering::Release);
    }
    owner.store(
        observation.selector_identity().owner_generation() + 1,
        Ordering::Release,
    );
    assert!(!observation.selector_is_current_atomic());
    owner.store(
        observation.selector_identity().owner_generation(),
        Ordering::Release,
    );
    reservation.store(0, Ordering::Release);
    assert!(!observation.selector_is_current_atomic());
    reservation.store(observation.record_word(), Ordering::Release);
    assert!(observation.selector_is_current_atomic());
    drop(write_guard);
    // A newly acquired observer must also reject current-state changes after
    // its immutable predicate has been cached. Do not hold the record writer.
    for wrong_word in [0, observation.record_word() ^ (1u64 << 40)] {
        current.store(wrong_word, Ordering::Release);
        assert!(
            current_execution_generation_record_observation_for_pid_exact(expected.full_pid())
                .is_none()
        );
        current.store(observation.record_word(), Ordering::Release);
        assert!(
            current_execution_generation_record_observation_for_pid_exact(expected.full_pid())
                .is_some()
        );
    }
    owner.store(
        observation.selector_identity().owner_generation() + 1,
        Ordering::Release,
    );
    assert_indexed_readers_match_dense(expected.full_pid());
    assert!(
        current_execution_generation_record_observation_for_pid_exact(expected.full_pid())
            .is_none()
    );
    owner.store(
        observation.selector_identity().owner_generation(),
        Ordering::Release,
    );
    assert!(
        current_execution_generation_record_observation_for_pid_exact(expected.full_pid())
            .is_some()
    );
    reservation.store(0, Ordering::Release);
    assert!(
        current_execution_generation_record_observation_for_pid_exact(expected.full_pid())
            .is_none()
    );
    reservation.store(observation.record_word(), Ordering::Release);
    assert!(
        current_execution_generation_record_observation_for_pid_exact(expected.full_pid())
            .is_some()
    );

    drop(resources);
    drop(auxiliary);
    retire_all([expected], authority_set);
    assert!(
        current_execution_generation_record_observation_for_pid_exact(expected.full_pid())
            .is_none()
    );
    assert!(!observation.selector_is_current_atomic());
    drop(selector_owner);
    let replacement = reserve_execution_generation_selector_owner_exact(122).unwrap();
    assert_ne!(replacement.identity(), observation.selector_identity());
    assert!(!observation.selector_is_current_atomic());
    drop(replacement);
    assert_eq!(drops.get(), [1; 5]);
}

#[test]
fn current_record_admission_read_nests_under_shared_slot_read() {
    let _serial = lock_generic_selector_test_state();
    let expected = identity(0x10d2, ROOT_A);
    let drops = Rc::new(Cell::new([0; 5]));
    let selector_owner =
        reserve_execution_generation_selector_owner_exact(121).expect("selector owner");
    let cohort = prepare([staged(expected, &drops)], [expected], &selector_owner);
    let commit_identity = cohort.commit_identity();
    let published = cohort
        .commit_with_materializer(commit_identity, materialize_all)
        .unwrap_or_else(|_| panic!("record commit"));
    let ([resources], auxiliary, authority_set) = published
        .handoff_all_to_runtime_exact(commit_identity)
        .unwrap_or_else(|_| panic!("record handoff"));
    let record_slot =
        decode_generic_cohort_record_slot(authority_set.record_word).expect("record slot");
    let slot = &GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[record_slot];
    let interrupted_reader = slot.record.read();
    assert!(interrupted_reader.is_some());
    assert!(slot.record.try_write().is_none());
    assert!(
        !generic_cohort_commit_record_slot_is_noncurrent_exact_v1(
            record_slot,
            authority_set.record_word,
        ),
        "a selector-current slot must reject every record write",
    );
    let admission = published_execution_generation_admission_for_pid_exact(expected.full_pid())
        .expect("nested IRQ-equivalent current-record read");
    assert_eq!(admission.identity(), expected);
    let observation =
        current_execution_generation_record_observation_for_pid_exact(expected.full_pid())
            .expect("record observation nests under shared slot read");
    assert_eq!(
        observation.identity_for_pid_exact(expected.full_pid()),
        Some(expected)
    );
    drop(interrupted_reader);
    assert!(slot.record.try_write().is_some());

    drop(resources);
    drop(auxiliary);
    retire_all([expected], authority_set);
    drop(selector_owner);
    assert_eq!(drops.get(), [1; 5]);
}

#[test]
fn warm_record_observer_rejects_duplicate_current_membership() {
    let _serial = lock_generic_selector_test_state();
    let expected = identity(0x10d5, ROOT_A);
    let drops = Rc::new(Cell::new([0; 5]));
    let first_owner = reserve_execution_generation_selector_owner_exact(124).unwrap();
    let cohort = prepare([staged(expected, &drops)], [expected], &first_owner);
    let commit = cohort.commit_identity();
    let published = cohort
        .commit_with_materializer(commit, materialize_all)
        .unwrap_or_else(|_| panic!("duplicate observer fixture commit"));
    let ([resources], auxiliary, authority) = published
        .handoff_all_to_runtime_exact(commit)
        .unwrap_or_else(|_| panic!("observer fixture handoff"));
    let original = record_for_word(authority.record_word).unwrap();
    assert!(
        current_execution_generation_record_observation_for_pid_exact(expected.full_pid())
            .is_some()
    );

    let second_owner = reserve_execution_generation_selector_owner_exact(125).unwrap();
    let second = prepare_execution_generation_selector_exact(&second_owner).unwrap();
    // Fault injection: two individually valid records claim the same PID.
    // Normal publication rejects this conflict before moving resource owners.
    let duplicate =
        GenericCohortCommitRecordV1::from_exact(&second, commit, [original.admissions[0].unwrap()])
            .unwrap();
    assert!(duplicate.immutable_integrity_is_exact());
    let slot = &GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[second.record_slot];
    // The member row is written with every payload, as the bind does.
    publish_cohort_record_member_pids(second.record_slot, &duplicate);
    *slot.record.write() = Some(StoredCohortRecordV1 {
        value: duplicate,
        verified: None,
    });
    let selector =
        &GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[usize::from(second_owner.identity().cell())];
    selector.store(second.record_word, Ordering::Release);
    assert_indexed_readers_match_dense(expected.full_pid());
    assert!(published_execution_generation_admission_for_pid_exact(expected.full_pid()).is_none());
    assert!(
        current_execution_generation_record_observation_for_pid_exact(expected.full_pid())
            .is_none()
    );
    selector.store(0, Ordering::Release);
    assert!(
        current_execution_generation_record_observation_for_pid_exact(expected.full_pid())
            .is_some()
    );
    *slot.record.write() = None;
    drop(second);
    drop(second_owner);
    drop(resources);
    drop(auxiliary);
    retire_all([expected], authority);
    drop(first_owner);
    assert_eq!(drops.get(), [1; 5]);
}

#[test]
fn unrelated_selector_retirement_and_reuse_do_not_hide_a_live_member() {
    let _serial = lock_generic_selector_test_state();
    let a = identity(0x10e5, ROOT_A);
    let b = identity(0x10e6, ROOT_B);
    let c = identity(0x10e7, ROOT_C);
    let drops = [0u8; 5];
    let owner_a = reserve_execution_generation_selector_owner_exact(126).unwrap();
    let (ra, aa, current_a) =
        publish_single_for_image_replacement(a, &Rc::new(Cell::new(drops)), &owner_a);
    let owner_b = reserve_execution_generation_selector_owner_exact(127).unwrap();
    let (rb, ab, current_b) =
        publish_single_for_image_replacement(b, &Rc::new(Cell::new(drops)), &owner_b);
    // Pause the scan immediately after reading B's selector. Exercise both
    // the cleared cell and its reuse with a different owner and record.
    let observed = [(126, current_a.record_word), (127, current_b.record_word)];
    let scan = || {
        project_cohort_candidates(a.full_pid(), observed.into_iter(), |_, member| {
            member.identity()
        })
    };
    assert_eq!(scan(), Some(a));
    drop((rb, ab));
    retire_all([b], current_b);
    drop(owner_b);
    let after_close = scan();
    let owner_c = reserve_execution_generation_selector_owner_exact(127).unwrap();
    let (rc, ac, current_c) =
        publish_single_for_image_replacement(c, &Rc::new(Cell::new(drops)), &owner_c);
    let after_reuse = scan();
    drop((rc, ac));
    retire_all([c], current_c);
    drop(owner_c);
    drop((ra, aa));
    retire_all([a], current_a);
    drop(owner_a);
    assert_eq!(after_close, Some(a));
    assert_eq!(after_reuse, Some(a));
}

#[test]
fn selected_member_is_rechecked_after_other_selectors() {
    let _serial = lock_generic_selector_test_state();
    let a = identity(0x10e5, ROOT_A);
    let owner = reserve_execution_generation_selector_owner_exact(126).unwrap();
    let (resources, auxiliary, current) =
        publish_single_for_image_replacement(a, &Rc::new(Cell::new([0; 5])), &owner);
    let first = (126, current.record_word);
    let last = core::iter::once_with(move || {
        drop((resources, auxiliary));
        retire_all([a], current);
        drop(owner);
        (127, 0)
    });
    let found = project_cohort_candidates(
        a.full_pid(),
        core::iter::once(first).chain(last),
        |_, member| member.identity(),
    );
    assert_eq!(found, None);
}

#[test]
fn reader_skips_only_a_stably_current_record_that_does_not_name_the_pid() {
    let _serial = lock_generic_selector_test_state();
    let members = [identity(0x10e5, ROOT_A), identity(0x10e6, ROOT_B)];
    let outsider = identity(0x10e7, ROOT_C);
    let drops = [Rc::new(Cell::new([0; 5])), Rc::new(Cell::new([0; 5]))];
    let outsider_drops = Rc::new(Cell::new([0; 5]));
    let owner = reserve_execution_generation_selector_owner_exact(126).unwrap();
    let outsider_owner = reserve_execution_generation_selector_owner_exact(127).unwrap();
    let cohort = prepare(
        [staged(members[0], &drops[0]), staged(members[1], &drops[1])],
        members,
        &owner,
    );
    let commit = cohort.commit_identity();
    let published = cohort
        .commit_with_materializer(commit, materialize_all)
        .unwrap_or_else(|_| panic!("fixture commit"));
    let (resources, auxiliary, authority) = published
        .handoff_all_to_runtime_exact(commit)
        .unwrap_or_else(|_| panic!("fixture handoff"));
    let other = prepare(
        [staged(outsider, &outsider_drops)],
        [outsider],
        &outsider_owner,
    );
    let other_commit = other.commit_identity();
    let other_published = other
        .commit_with_materializer(other_commit, materialize_all)
        .unwrap_or_else(|_| panic!("fixture commit"));
    let ([other_resources], other_auxiliary, other_authority) = other_published
        .handoff_all_to_runtime_exact(other_commit)
        .unwrap_or_else(|_| panic!("fixture handoff"));

    let selector = &GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[usize::from(owner.identity().cell())];
    let word = selector.load(Ordering::Acquire);
    assert_eq!(word, authority.record_word);
    let record_slot = decode_generic_cohort_record_slot(word).unwrap();
    let row = &GENERIC_COHORT_RECORD_MEMBER_PIDS_V1[record_slot];
    assert_eq!(
        [0, 1, 2].map(|at| row[at].load(Ordering::Acquire)),
        [members[0].full_pid(), members[1].full_pid(), 0]
    );
    for member in members {
        assert!(!current_cohort_record_excludes_pid(
            selector,
            word,
            member.full_pid()
        ));
        assert_indexed_readers_match_dense(member.full_pid());
        assert_eq!(
            published_execution_generation_admission_for_pid_exact(member.full_pid())
                .map(|admission| admission.identity()),
            Some(member)
        );
    }
    assert!(current_cohort_record_excludes_pid(
        selector,
        word,
        outsider.full_pid()
    ));
    assert_indexed_readers_match_dense(outsider.full_pid());
    // Neither the empty PID nor a word that is no longer current is skipped:
    // both keep the complete verified read.
    assert!(!current_cohort_record_excludes_pid(selector, word, 0));
    assert!(!current_cohort_record_excludes_pid(
        selector,
        other_authority.record_word,
        members[0].full_pid()
    ));
    assert!(!current_cohort_record_excludes_pid(
        selector,
        0,
        outsider.full_pid()
    ));

    drop(other_resources);
    drop(other_auxiliary);
    retire_all([outsider], other_authority);
    drop(outsider_owner);
    drop(resources);
    drop(auxiliary);
    retire_all(members, authority);
    drop(owner);
    for pid in [members[0], members[1], outsider].map(|identity| identity.full_pid()) {
        assert!(published_execution_generation_admission_for_pid_exact(pid).is_none());
    }
}

#[test]
fn remembered_lookup_result_ends_with_any_write_to_the_lookup_state() {
    let _serial = lock_generic_selector_test_state();
    let expected = identity(0x10e8, ROOT_A);
    let drops = Rc::new(Cell::new([0; 5]));
    let owner = reserve_execution_generation_selector_owner_exact(128).unwrap();
    let cohort = prepare([staged(expected, &drops)], [expected], &owner);
    let commit = cohort.commit_identity();
    let published = cohort
        .commit_with_materializer(commit, materialize_all)
        .unwrap_or_else(|_| panic!("fixture commit"));
    let ([resources], auxiliary, authority) = published
        .handoff_all_to_runtime_exact(commit)
        .unwrap_or_else(|_| panic!("fixture handoff"));
    let pid = expected.full_pid();
    let lookup = || published_execution_generation_admission_for_pid_exact(pid);

    let found = lookup();
    assert_eq!(found.map(|admission| admission.identity()), Some(expected));
    assert_eq!(lookup(), found);

    // A result is returned only for its own PID under its own write count.
    let memo = CohortLookupMemoV1::new();
    assert_eq!(memo.remembered(pid, 7), None);
    memo.remember(pid, 7, found);
    assert_eq!(memo.remembered(pid, 7), Some(found));
    assert_eq!(memo.remembered(pid, 8), None);
    let same_entry = pid + COHORT_LOOKUP_MEMO_ENTRIES_V1 as u32;
    assert_eq!(memo.remembered(same_entry, 7), None);
    memo.remember(pid, 9, None);
    assert_eq!(memo.remembered(pid, 9), Some(None));
    // A second user inside the first gets nothing and changes nothing.
    assert_eq!(
        memo.with_entry(pid, |_| {
            memo.remember(pid, 10, found);
            memo.remembered(pid, 9)
        }),
        Some(None)
    );
    assert_eq!(memo.remembered(pid, 9), Some(None));
    assert_eq!(memo.remembered(pid, 10), None);

    // A write in progress hides the count, so nothing is read from or added
    // to the remembered results until it completes under a later count.
    let before = quiescent_cohort_lookup_writes();
    let write = CohortLookupWriteV1::begin();
    assert_eq!(quiescent_cohort_lookup_writes(), None);
    assert_eq!(lookup(), found);
    drop(write);
    assert!(before.is_none() || quiescent_cohort_lookup_writes() != before);

    // Every word of the state counts its own writes: the result remembered
    // before the selector changed is not returned after it.
    let selector = &GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[usize::from(owner.identity().cell())];
    assert_eq!(lookup(), found);
    let word = selector.swap(0, Ordering::AcqRel);
    assert_eq!(lookup(), None);
    selector.store(word, Ordering::Release);
    assert_eq!(lookup(), found);
    assert_indexed_readers_match_dense(pid);

    drop(resources);
    drop(auxiliary);
    retire_all([expected], authority);
    drop(owner);
    assert_eq!(lookup(), None);
}

#[test]
fn reader_rejects_a_current_record_with_invalid_immutable_integrity() {
    let _serial = lock_generic_selector_test_state();
    let expected = identity(0x10d1, ROOT_A);
    let drops = Rc::new(Cell::new([0; 5]));
    let selector_owner =
        reserve_execution_generation_selector_owner_exact(114).expect("selector owner");
    let cohort = prepare([staged(expected, &drops)], [expected], &selector_owner);
    let commit_identity = cohort.commit_identity();
    let published = cohort
        .commit_with_materializer(commit_identity, materialize_all)
        .unwrap_or_else(|_| panic!("record commit"));
    let ([resources], auxiliary, authority_set) = published
        .handoff_all_to_runtime_exact(commit_identity)
        .unwrap_or_else(|_| panic!("record handoff"));
    let record_slot =
        decode_generic_cohort_record_slot(authority_set.record_word).expect("record slot");
    assert!(published_execution_generation_admission_for_pid_exact(expected.full_pid()).is_some());
    assert!(
        current_execution_generation_record_observation_for_pid_exact(expected.full_pid())
            .is_some()
    );
    let mut record_guard = GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[record_slot]
        .record
        .write();
    let original = record_guard.as_ref().expect("current record").value;
    let mut corrupted = original;
    corrupted.admission_set_digest = [0; 32];
    record_guard.as_mut().unwrap().value = corrupted;
    drop(record_guard);
    assert_indexed_readers_match_dense(expected.full_pid());
    assert!(published_execution_generation_admission_for_pid_exact(expected.full_pid()).is_none());
    assert!(
        current_execution_generation_record_observation_for_pid_exact(expected.full_pid())
            .is_none()
    );
    GENERIC_COHORT_COMMIT_RECORD_SLOTS_V1[record_slot]
        .record
        .write()
        .as_mut()
        .unwrap()
        .value = original;
    assert!(published_execution_generation_admission_for_pid_exact(expected.full_pid()).is_some());
    assert!(
        current_execution_generation_record_observation_for_pid_exact(expected.full_pid())
            .is_some()
    );
    drop(resources);
    drop(auxiliary);
    retire_all([expected], authority_set);
    drop(selector_owner);
    assert_eq!(drops.get(), [1; 5]);
}

#[test]
fn aarch_mixed_pair_published_selector_rejects_hidden_rollback_without_mutation() {
    use crate::proc::aarch_registration_core as slots_core;
    let _serial = lock_generic_selector_test_state();
    let mut slots = [slots_core::ProcSlot::vacant(); 8];
    let mut hint = 0;
    slots_core::reserve_registration_slot(&mut slots, 1, slots_core::ProcEntry::new(), |_| true)
        .unwrap();
    let dynamic =
        slots_core::reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
    let identities = [identity(dynamic, ROOT_A), identity(1, ROOT_B)];
    let entries = identities.map(|id| slots_core::ProcEntry {
        cr3_phys: id.root(),
        creation_root: id.root(),
        creation_phase: abi::proc::ENV_CREATION_PHASE_CREATING,
        ..slots_core::ProcEntry::new()
    });
    let display = slots[2];
    let drops = [Rc::new(Cell::new([0; 5])), Rc::new(Cell::new([0; 5]))];
    let selector_owner = reserve_execution_generation_selector_owner_exact(124).unwrap();
    let cohort = prepare(
        [
            staged(identities[0], &drops[0]),
            staged(identities[1], &drops[1]),
        ],
        identities,
        &selector_owner,
    );
    let commit = cohort.commit_identity();
    let published = cohort
        .commit_with_materializer(commit, |resources, auxiliary, commit| {
            assert!(slots_core::stage_hidden_pair_exact(
                &mut slots, identities, entries
            ));
            materialize_all(resources, auxiliary, commit);
        })
        .unwrap_or_else(|_| panic!("publish real slot pair"));
    assert!(!slots_core::hidden_pair_exact(&slots, identities));
    let before = slots;
    assert!(!slots_core::rollback_hidden_pair_exact(
        &mut slots, identities
    ));
    assert_eq!(slots, before);
    assert_eq!(slots[2], display);
    for id in identities {
        let index = abi::proc::pid_slot_v1(id.full_pid());
        assert_eq!(
            slots_core::proc_slot_visible_pid_exact(index, &slots[index]),
            Some(id.full_pid())
        );
        assert!(!slots_core::abort_reserved_registration(
            &mut slots,
            &mut hint,
            id.full_pid()
        ));
    }
    let (resources, auxiliary, authorities) = published
        .handoff_all_to_runtime_exact(commit)
        .unwrap_or_else(|_| panic!("runtime handoff"));
    drop(resources);
    drop(auxiliary);
    let pins = identities.map(|identity| TestRetirementIdentityPin {
        identity,
        valid: true,
    });
    let permits =
        take_execution_generation_retirement_permit_set_exact(pins.each_ref(), authorities)
            .unwrap_or_else(|_| panic!("close exact mixed selector"));
    for (ordinal, identity) in identities.into_iter().enumerate() {
        assert!(
            published_execution_generation_admission_for_pid_root(
                identity.full_pid(),
                identity.root()
            )
            .is_none()
        );
        assert_eq!(permits.permits_exact()[ordinal].identity(), identity);
    }
    assert_eq!(slots[2], display);
    permits.retire_all_after_runtime_teardown_infallible();
    drop(selector_owner);
}

#[test]
fn aarch_hidden_pair_second_member_rejection_is_atomic_and_rollback_is_exact() {
    use crate::proc::aarch_registration_core::*;
    let _serial = lock_generic_selector_test_state();
    const RESERVED_PID_BOUND: usize = abi::proc::PID_RESERVED_SERVICE_BOUND_V1;
    fn entry(root: u64) -> ProcEntry {
        ProcEntry {
            cr3_phys: root,
            creation_root: root,
            creation_phase: abi::proc::ENV_CREATION_PHASE_CREATING,
            ..ProcEntry::new()
        }
    }
    let mut slots = [ProcSlot::vacant(); 8];
    let mut hint = 0;
    let first = reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
    let second = reserve_alloc_registration_slot(&mut slots, &mut hint, |_| true).unwrap();
    let identities = [identity(first, 0x20_0000), identity(second, 0x40_0000)];
    let entries = [entry(0x20_0000), entry(0x40_0000)];
    let reserved = slots;
    let mut wrong_entries = entries;
    wrong_entries[1].cr3_phys = 0x60_0000;
    assert!(!stage_hidden_pair_exact(
        &mut slots,
        identities,
        wrong_entries
    ));
    assert_eq!(slots, reserved);
    let stale = [
        identities[0],
        identity(second + (1 << abi::proc::PID_INDEX_BITS_V1), 0x40_0000),
    ];
    assert!(!stage_hidden_pair_exact(&mut slots, stale, entries));
    assert_eq!(slots, reserved);
    let alias = [
        identities[0],
        identity(first + (1 << abi::proc::PID_INDEX_BITS_V1), 0x40_0000),
    ];
    assert!(!stage_hidden_pair_exact(&mut slots, alias, entries));
    assert_eq!(slots, reserved);
    assert!(stage_hidden_pair_exact(&mut slots, identities, entries));
    let hidden = slots;
    for id in identities {
        assert_eq!(
            proc_slot_visible_pid_exact(
                abi::proc::pid_slot_v1(id.full_pid()),
                &slots[abi::proc::pid_slot_v1(id.full_pid())]
            ),
            None
        );
    }
    assert!(!rollback_hidden_pair_exact(&mut slots, stale));
    assert_eq!(slots, hidden);
    assert!(rollback_hidden_pair_exact(&mut slots, identities));
    assert_eq!(slots, reserved);
    assert!(!rollback_hidden_pair_exact(&mut slots, identities));
    assert_eq!(slots, reserved);
    for pid in [second, first] {
        assert!(abort_reserved_registration(&mut slots, &mut hint, pid));
    }
    assert_eq!(hint, RESERVED_PID_BOUND);
    assert_eq!(slots[2], ProcSlot::vacant());
    assert_eq!(slots[RESERVED_PID_BOUND].generation, 1);
    assert_eq!(slots[RESERVED_PID_BOUND + 1].generation, 1);
}

fn publish_single_for_image_replacement(
    expected: UnpublishedGenerationIdentityV1,
    drops: &Rc<Cell<[u8; 5]>>,
    selector: &ExecutionGenerationSelectorOwnerV1,
) -> (
    TestResources,
    NoEndpointSetCohortCustodyV1<1>,
    ExecutionGenerationRuntimeRetirementAuthoritySetV1<1>,
) {
    let prepared = prepare([staged(expected, drops)], [expected], selector);
    let commit = prepared.commit_identity();
    let published = prepared
        .commit_with_materializer(commit, materialize_all)
        .unwrap_or_else(|_| panic!("old image publication"));
    let ([resources], auxiliary, authority) = published
        .handoff_all_to_runtime_exact(commit)
        .unwrap_or_else(|_| panic!("old image runtime handoff"));
    (resources, auxiliary, authority)
}

#[test]
fn actual_image_selector_replacement_preserves_pid_and_retires_only_its_old_record() {
    let _serial = lock_generic_selector_test_state();
    let old = identity(0x10b2, ROOT_A);
    let next = identity(old.full_pid(), ROOT_B);
    let old_drops = Rc::new(Cell::new([0; 5]));
    let next_drops = Rc::new(Cell::new([0; 5]));
    let selector = reserve_execution_generation_selector_owner_exact(126).unwrap();
    let (old_resources, old_auxiliary, old_authority) =
        publish_single_for_image_replacement(old, &old_drops, &selector);
    let old_receipt = old_authority.commit_identity();
    let prepared_selector = prepare_execution_generation_selector_exact(&selector).unwrap();
    let mut prepared = prepare_image_replacement_selector_exact(
        staged(next, &next_drops),
        next,
        NoEndpointSetCohortCustodyV1::prepare_exact([next]).unwrap(),
        prepared_selector,
        old_authority,
    )
    .unwrap_or_else(|_| panic!("actual predecessor authority must admit same PID"));
    prepared
        .prepare_architecture_with(|_, _, binding| {
            assert_eq!(binding.identities_exact(), Some((old, next)));
            let cell = usize::from(binding.predecessor.selector_identity.cell());
            let current = GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[cell].swap(0, Ordering::AcqRel);
            assert!(
                binding.identities_exact().is_none(),
                "a stale actual predecessor cannot lend the binding"
            );
            GENERIC_COHORT_SELECTOR_CURRENT_WORDS_V1[cell].store(current, Ordering::Release);
            assert_eq!(binding.identities_exact(), Some((old, next)));
        })
        .unwrap();
    assert_eq!(
        published_execution_generation_admission_for_pid_exact(old.full_pid())
            .unwrap()
            .identity(),
        old
    );
    let commit = prepared.commit_identity();
    let committed = prepared
        .replace_selector_with_materializer(commit, |resources, auxiliary, commit| {
            assert_eq!(
                published_execution_generation_admission_for_pid_exact(old.full_pid())
                    .unwrap()
                    .identity(),
                old
            );
            materialize_all(resources, auxiliary, commit);
        })
        .unwrap_or_else(|_| panic!("actual same PID selector CAS"));
    let retired = committed.retired;
    assert_eq!(retired.old_identity(), old);
    assert_eq!(retired.successor().identity(), next);
    assert!(retired.validates_old_tuple(old));
    assert!(!retired.validates_old_tuple(next));
    assert!(!retired.validates_old_tuple(identity(0x20b2, ROOT_A)));
    let published = committed.cohort;
    let next_receipt = published.commit_receipt_exact().unwrap();
    assert_eq!(
        next_receipt.predecessor_commit_epoch(),
        old_receipt.commit_epoch()
    );
    let ([next_resources], next_auxiliary, next_authority) = published
        .handoff_all_to_runtime_exact(commit)
        .unwrap_or_else(|_| panic!("next runtime handoff"));
    assert!(!execution_generation_commit_is_published_exact(
        old.full_pid(),
        old.root()
    ));
    assert!(execution_generation_commit_is_published_exact(
        next.full_pid(),
        next.root()
    ));
    drop(old_resources);
    drop(old_auxiliary);
    retired.finish_after_old_image_teardown_infallible();
    assert_eq!(old_drops.get(), [1; 5]);
    assert_eq!(
        recover_generic_cohort_commit_receipt_exact(next_receipt.selector_identity(), commit),
        Some(next_receipt),
        "old teardown must preserve the same PID's successor"
    );
    drop(next_resources);
    drop(next_auxiliary);
    retire_all([next], next_authority);
    drop(selector);
    assert_eq!(next_drops.get(), [1; 5]);
}

#[test]
fn image_replacement_abort_returns_the_real_old_authority_and_ordinary_bind_stays_strict() {
    let _serial = lock_generic_selector_test_state();
    let old = identity(0x10b3, ROOT_A);
    let next = identity(old.full_pid(), ROOT_B);
    let old_drops = Rc::new(Cell::new([0; 5]));
    let next_drops = Rc::new(Cell::new([0; 5]));
    let ordinary_drops = Rc::new(Cell::new([0; 5]));
    let selector = reserve_execution_generation_selector_owner_exact(127).unwrap();
    let (old_resources, old_auxiliary, authority) =
        publish_single_for_image_replacement(old, &old_drops, &selector);
    let rejected = prepare_generation_cohort_commit_exact(
        [staged(next, &ordinary_drops)],
        [next],
        NoEndpointSetCohortCustodyV1::prepare_exact([next]).unwrap(),
        prepare_execution_generation_selector_exact(&selector).unwrap(),
    );
    let (error, [participant], auxiliary, prepared_selector) = match rejected {
        Err(rejected) => rejected,
        Ok(_) => panic!("ordinary duplicate PID accepted"),
    };
    assert_eq!(
        error,
        GenerationCohortValidationErrorV1::SelectorStateChanged
    );
    drop(auxiliary);
    drop(prepared_selector);
    participant
        .prepare_rollback_before_cas(next)
        .unwrap_or_else(|_| panic!("ordinary rejected rollback"))
        .finish_fully_rolled_back(|resources, identity| {
            drop(resources);
            GenerationRollbackReceiptV1::new(identity, 5, true)
        });
    let prepared = prepare_image_replacement_selector_exact(
        staged(next, &next_drops),
        next,
        NoEndpointSetCohortCustodyV1::prepare_exact([next]).unwrap(),
        prepare_execution_generation_selector_exact(&selector).unwrap(),
        authority,
    )
    .unwrap_or_else(|_| panic!("replacement prepare"));
    let commit = prepared.commit_identity();
    let (_, authority) = prepared
        .rollback_replacement_before_cas(commit, rollback_all)
        .unwrap_or_else(|_| panic!("replacement rollback"));
    assert_eq!(authority.identities(), [old]);
    assert_eq!(
        published_execution_generation_admission_for_pid_exact(old.full_pid())
            .unwrap()
            .identity(),
        old
    );
    assert_eq!(next_drops.get(), [1; 5]);
    assert_eq!(ordinary_drops.get(), [1; 5]);
    drop(old_resources);
    drop(old_auxiliary);
    retire_all([old], authority);
    drop(selector);
}

#[test]
fn image_replacement_rejects_foreign_pid_same_root_and_foreign_selector_before_effects() {
    let _serial = lock_generic_selector_test_state();
    let old = identity(0x10b4, ROOT_A);
    let old_drops = Rc::new(Cell::new([0; 5]));
    let selector = reserve_execution_generation_selector_owner_exact(128).unwrap();
    let foreign_selector = reserve_execution_generation_selector_owner_exact(129).unwrap();
    let (old_resources, old_auxiliary, mut authority) =
        publish_single_for_image_replacement(old, &old_drops, &selector);
    for (next, owner) in [
        (identity(0x20b4, ROOT_B), &selector),
        (identity(0x10b5, ROOT_B), &selector),
        (old, &selector),
        (
            UnpublishedGenerationIdentityV1::try_new(
                old.full_pid(),
                old.root(),
                old.root_generation() + 1,
                old.cap_table_owner_generation(),
            )
            .unwrap(),
            &selector,
        ),
        (identity(old.full_pid(), ROOT_B), &foreign_selector),
    ] {
        let drops = Rc::new(Cell::new([0; 5]));
        let rejected = prepare_image_replacement_selector_exact(
            staged(next, &drops),
            next,
            NoEndpointSetCohortCustodyV1::prepare_exact([next]).unwrap(),
            prepare_execution_generation_selector_exact(owner).unwrap(),
            authority,
        );
        let (error, participant, auxiliary, prepared_selector, returned) = match rejected {
            Err(rejected) => rejected,
            Ok(_) => panic!("foreign replacement accepted"),
        };
        authority = returned;
        assert_eq!(
            error,
            GenerationCohortValidationErrorV1::SelectorStateChanged
        );
        assert_eq!(
            published_execution_generation_admission_for_pid_exact(old.full_pid())
                .unwrap()
                .identity(),
            old
        );
        drop(auxiliary);
        drop(prepared_selector);
        participant
            .prepare_rollback_before_cas(next)
            .unwrap_or_else(|_| panic!("rollback"))
            .finish_fully_rolled_back(|resources, identity| {
                drop(resources);
                GenerationRollbackReceiptV1::new(identity, 5, true)
            });
        assert_eq!(drops.get(), [1; 5]);
    }
    drop(old_resources);
    drop(old_auxiliary);
    retire_all([old], authority);
    drop(foreign_selector);
    drop(selector);
}

#[test]
fn pre_cas_resource_inspection_is_immutable_and_preserves_owner_custody() {
    let expected = identity(0x10a1, ROOT_A);
    let drops = Rc::new(Cell::new([0; 5]));
    let participant = staged(expected, &drops);

    assert_eq!(
        participant.inspect_resources_before_cas(identity(0x10a2, ROOT_A), |_| Ok::<_, u8>(())),
        Err(PreCasResourceInspectionErrorV1::Generation(
            UnpublishedGenerationErrorV1::WrongIdentity,
        ))
    );
    assert_eq!(
        participant.inspect_resources_before_cas(expected, |resources| {
            assert!(!resources.address_space().materialized);
            Err(17u8)
        }),
        Err(PreCasResourceInspectionErrorV1::Inspector(17))
    );
    assert_eq!(drops.get(), [0; 5]);
    participant
        .inspect_resources_before_cas(expected, |resources| {
            assert_eq!(resources.identity(), expected);
            assert!(!resources.address_space().materialized);
            Ok::<_, u8>(())
        })
        .expect("immutable inspection");
    participant
        .prepare_rollback_before_cas(expected)
        .unwrap_or_else(|_| panic!("inspected participant rollback"))
        .finish_fully_rolled_back(|resources, identity| {
            drop(resources);
            GenerationRollbackReceiptV1::new(identity, 5, true)
        });
    assert_eq!(drops.get(), [1; 5]);
}
