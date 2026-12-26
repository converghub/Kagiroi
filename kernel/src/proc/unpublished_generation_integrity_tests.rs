#![cfg(test)]

use super::*;

// Exercise the production record constructor and retirement path. The returned
// copy is a pure integrity input; it is no longer current admission authority.
fn retired_integrity_record_fixture() -> GenericCohortCommitRecordV1 {
    let identities = [identity(0x10e1, ROOT_A), identity(0x10e2, ROOT_B)];
    let drops = [Rc::new(Cell::new([0; 5])), Rc::new(Cell::new([0; 5]))];
    let owner = reserve_execution_generation_selector_owner_exact(120).unwrap();
    let prepared = prepare(
        [
            staged(identities[0], &drops[0]),
            staged(identities[1], &drops[1]),
        ],
        identities,
        &owner,
    );
    let commit = prepared.commit_identity();
    let published = prepared
        .commit_with_materializer(commit, materialize_all)
        .unwrap_or_else(|_| panic!("integrity fixture commit"));
    let receipt = published.commit_receipt_exact().unwrap();
    let record = record_for_word(receipt.record_word).unwrap();
    let (resources, auxiliary, authority) = published
        .handoff_all_to_runtime_exact(commit)
        .unwrap_or_else(|_| panic!("integrity fixture handoff"));
    drop(resources);
    drop(auxiliary);
    retire_all(identities, authority);
    drop(owner);
    assert!(record.immutable_integrity_is_exact());
    for (identity, drops) in identities.into_iter().zip(drops) {
        assert!(
            published_execution_generation_admission_for_pid_exact(identity.full_pid()).is_none()
        );
        assert_eq!(drops.get(), [1; 5]);
    }
    record
}

#[test]
fn integrity_cache_matches_full_predicate_for_every_record_field() {
    let _serial = lock_generic_selector_test_state();
    let original = retired_integrity_record_fixture();
    let cache = GenericCohortIntegrityCacheV1::new();
    let mutations: &[fn(&mut GenericCohortCommitRecordV1)] = &[
        |r| r.selector_identity.cell ^= 1,
        |r| r.selector_identity.owner_generation ^= 1,
        |r| r.selector_generation ^= 1,
        |r| r.record_word ^= 1,
        |r| r.expected_current_word ^= 1,
        |r| r.expected_current_epoch ^= 1,
        |r| r.commit_epoch ^= 1,
        |r| r.participant_count ^= 1,
        |r| r.admission_set_digest[0] ^= 1,
        |r| r.auxiliary_digest[0] ^= 1,
        |r| r.admissions[0] = None,
        |r| r.admissions[0].as_mut().unwrap().identity.full_pid ^= 1,
        |r| r.admissions[0].as_mut().unwrap().identity.root ^= 1,
        |r| r.admissions[0].as_mut().unwrap().identity.root_generation ^= 1,
        |r| {
            r.admissions[0]
                .as_mut()
                .unwrap()
                .identity
                .cap_table_owner_generation ^= 1
        },
        |r| r.admissions[0].as_mut().unwrap().bootinfo_seal_digest[0] ^= 1,
        |r| r.admissions[0].as_mut().unwrap().endpoint_set_digest[0] ^= 1,
        |r| r.admissions[0].as_mut().unwrap().runnable_epoch ^= 1,
        |r| r.admissions[0].as_mut().unwrap().admission_digest[0] ^= 1,
        |r| r.admissions[2] = r.admissions[0],
        |r| r.before_retained_len ^= 1,
        |r| r.before_retained_bytes[0] ^= 1,
        |r| r.before_retained_bytes[GENERIC_COHORT_COMMIT_RETAINED_BYTES_V1 - 1] ^= 1,
        |r| r.before_digest[0] ^= 1,
        |r| r.after_retained_len ^= 1,
        |r| r.after_retained_bytes[0] ^= 1,
        |r| r.after_retained_bytes[GENERIC_COHORT_COMMIT_RETAINED_BYTES_V1 - 1] ^= 1,
        |r| r.after_digest[0] ^= 1,
        |r| r.terminal_capacity ^= 1,
        |r| r.record_digest[0] ^= 1,
    ];
    for mutate in mutations {
        let mut changed = original;
        mutate(&mut changed);
        assert_ne!(changed, original, "every semantic field participates in Eq");
        // Include an attacker retaining the old digest and one recomputing it.
        let mut rehashed = changed;
        rehashed.record_digest = rehashed.computed_record_digest();
        for input in [changed, rehashed] {
            assert!(cache.verifies(&original));
            let expected = input.immutable_integrity_is_exact();
            assert_eq!(cache.verifies(&input), expected);
            assert_eq!(cache.verifies(&input), expected, "repeated input");
            if !expected {
                assert!(
                    cache
                        .accepted
                        .try_read()
                        .unwrap()
                        .records
                        .contains(&Some(original))
                );
            }
        }
    }
}

#[test]
fn integrity_cache_never_waits_for_an_interrupted_reader_or_writer() {
    let _serial = lock_generic_selector_test_state();
    let first = retired_integrity_record_fixture();
    let second = retired_integrity_record_fixture();
    assert_ne!(first, second);
    let cache = GenericCohortIntegrityCacheV1::new();
    assert!(core::mem::size_of_val(&cache) <= 16 * 1024);

    let writer = cache.accepted.try_write().unwrap();
    assert!(
        cache.verifies(&first),
        "busy cache still checks the full predicate"
    );
    let mut invalid = first;
    invalid.record_digest[0] ^= 1;
    assert!(!cache.verifies(&invalid));
    assert!(writer.records.iter().all(Option::is_none));
    drop(writer);

    assert!(cache.verifies(&first));
    let reader = cache.accepted.try_read().unwrap();
    assert!(cache.verifies(&first), "shared-reader hit");
    assert!(
        cache.verifies(&second),
        "a miss cannot wait to update the cache"
    );
    assert!(reader.records.contains(&Some(first)));
    assert!(!reader.records.contains(&Some(second)));
    drop(reader);

    for input in [second, first, second, first] {
        assert!(cache.verifies(&input), "pure A-B-A reuse");
        let pid = input.admissions[0].unwrap().identity().full_pid();
        assert!(
            published_execution_generation_admission_for_pid_exact(pid).is_none(),
            "cached integrity never revives a retired selector"
        );
    }
}
