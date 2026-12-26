use super::*;
use kagiroi_pqc::{Keypair, Signer, SigningKey};

fn hash(n: u8) -> String {
    hex::encode([n; 32])
}
fn key(n: u8) -> SigningKey {
    SigningKey::from_seed((&[n; 32]).into())
}
fn image(n: u8, epoch: u64) -> Image {
    Image {
        elf: hash(n),
        raw: hash(n + 8),
        epoch,
        data_schema: 1,
    }
}
fn data_fixture() -> ProtectedData {
    serde_json::from_value(
        serde_json::json!({"source_run":"storage-persist-1-1","disk_sha256":hash(11),
        "name_digest":hash(12),"payload_digest":hash(13),"save_receipt":hash(14)}),
    )
    .unwrap()
}
fn baseline() -> State {
    State::new(
        hash(55),
        image(10, 1),
        image(30, 5),
        Policy {
            trial_key: hex::encode(key(1).verifying_key().encode()),
            promotion_key: hex::encode(key(2).verifying_key().encode()),
            security_key: hex::encode(key(3).verifying_key().encode()),
            floor: 1,
            revoked: Default::default(),
        },
    )
    .unwrap()
}
fn initial() -> State {
    let mut s = baseline();
    s.enroll(data_fixture()).unwrap();
    s
}
fn request(state: &State, nonce: u8) -> Binding {
    Binding {
        scope: state.scope.clone(),
        deployment: state.deployment,
        parent_raw: state.active.raw.clone(),
        security_revision: state.security_revision,
        candidate: image(20, 2),
        task: format!("task-{}", hash(7)),
        capture: hash(8),
        nonce: hash(nonce),
        trial_case: TrialCase::Readback,
        data_sha256: state.data.as_ref().map(|d| d.disk_sha256.clone()),
    }
}
fn permit(binding: &Binding, effect: Effect, health: Option<String>, signer: u8) -> Permit {
    let mut p = Permit {
        binding: binding.clone(),
        effect,
        health,
        signature: String::new(),
    };
    p.signature = hex::encode(key(signer).sign(&p.message().unwrap()).encode());
    p
}
#[test]
fn approval_is_exact_one_time_and_distinct_from_health() {
    let mut state = initial();
    let binding = request(&state, 4);
    state.stage(binding.clone()).unwrap();
    let trial = permit(&binding, Effect::Trial, None, 1);
    let wrong = permit(&binding, Effect::Trial, None, 2);
    assert!(state.arm(&wrong).is_err());
    state.arm(&trial).unwrap();
    assert!(state.arm(&trial).is_err());
    assert!(state.normal_boot().is_none());
    state.finish(true, Some(hash(22))).unwrap();
    assert!(state.promote(&trial).is_err());
    assert!(
        state
            .promote(&permit(&binding, Effect::Promote, Some(hash(21)), 2))
            .is_err()
    );
    state
        .promote(&permit(&binding, Effect::Promote, Some(hash(22)), 2))
        .unwrap();
    assert_eq!(
        (state.deployment, state.slot, state.active.raw.clone()),
        (2, Slot::B, binding.candidate.raw.clone())
    );
    assert!(state.stage(binding).is_err());
}
#[test]
fn revoked_last_good_rescues_only_after_fencing() {
    let mut state = initial();
    let b = request(&state, 4);
    state.stage(b.clone()).unwrap();
    state.arm(&permit(&b, Effect::Trial, None, 1)).unwrap();
    let mut update = SecurityChange {
        scope: state.scope.clone(),
        previous: hash(34),
        floor: 3,
        revoked: Default::default(),
        signature: String::new(),
    };
    update.signature = hex::encode(key(3).sign(&update.message().unwrap()).encode());
    assert!(state.update_security(&update, &hash(35)).is_err());
    state.update_security(&update, &hash(34)).unwrap();
    assert!(state.normal_boot().is_none());
    state.finish(false, None).unwrap();
    assert!(state.normal_boot().is_none());
    state.finish(true, None).unwrap();
    assert_eq!(state.normal_boot(), Some(&image(30, 5)));
    update.floor = 1;
    update.signature = hex::encode(key(3).sign(&update.message().unwrap()).encode());
    assert!(state.update_security(&update, &hash(34)).is_err());
}
#[test]
fn finite_disordered_transitions_preserve_slot_and_unknown_writer() {
    let base = initial();
    let b = request(&base, 4);
    let trial = permit(&b, Effect::Trial, None, 1);
    let promotion = permit(&b, Effect::Promote, Some(hash(9)), 2);
    let mut frontier = vec![base];
    for _ in 0..6 {
        let mut next = Vec::new();
        for state in frontier {
            for op in 0..6 {
                let mut candidate = state.clone();
                let result = match op {
                    0 => candidate.stage(b.clone()),
                    1 => candidate.arm(&trial).map(drop),
                    2 => candidate.finish(false, None),
                    3 => candidate.finish(true, None),
                    4 => candidate.finish(true, Some(hash(9))),
                    _ => candidate.promote(&promotion),
                };
                if result.is_err() {
                    assert_eq!(candidate, state);
                    continue;
                }
                if candidate.slot != state.slot {
                    assert_eq!(op, 5);
                    assert!(matches!(state.phase, Phase::Verified { .. }));
                }
                if matches!(
                    candidate.phase,
                    Phase::Running { .. } | Phase::Quarantined { .. }
                ) {
                    assert!(candidate.normal_boot().is_none());
                }
                if !next.contains(&candidate) {
                    next.push(candidate);
                }
            }
        }
        frontier = next;
    }
}
#[cfg(target_os = "macos")]
#[test]
fn durable_restart_preserves_spent_approval_and_refuses_damaged_history() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("selector");
    let mut log = Journal::open(&root, true).unwrap();
    log.initialize(baseline()).unwrap();
    log.change(Transition::Enroll(data_fixture())).unwrap();
    let binding = request(log.state().unwrap(), 4);
    log.change(Transition::Stage(binding.clone())).unwrap();
    let token = permit(&binding, Effect::Trial, None, 1);
    log.change(Transition::Trial(token.clone())).unwrap();
    assert!(Journal::open(&root, false).is_err());
    drop(log);
    fs::create_dir(root.join(".pending-crashed-before-publication")).unwrap();
    let mut log = Journal::open(&root, false).unwrap();
    assert!(log.state().unwrap().normal_boot().is_none());
    assert!(log.change(Transition::Trial(token.clone())).is_err());
    log.change(Transition::Finish {
        fenced: true,
        health: None,
    })
    .unwrap();
    drop(log);
    fs::create_dir(root.join("step-0000000000000006")).unwrap();
    assert!(Journal::open(&root, false).is_err());
}

#[test]
fn export_signs_nothing_and_matches_external_effect_bytes() {
    let mut state = initial();
    let binding = request(&state, 4);
    assert!(state.unsigned_request(Effect::Trial).is_err());
    state.stage(binding.clone()).unwrap();
    let template = state.unsigned_request(Effect::Trial).unwrap();
    assert!(template.signature.is_empty());
    assert!(state.arm(&template).is_err());
    let approved = permit(&binding, Effect::Trial, None, 1);
    assert_eq!(template.message().unwrap(), approved.message().unwrap());
    state.arm(&approved).unwrap();
    assert!(state.unsigned_request(Effect::Promote).is_err());
    state.finish(true, Some(hash(9))).unwrap();
    let template = state.unsigned_request(Effect::Promote).unwrap();
    assert!(state.promote(&template).is_err());
    assert_eq!(
        template.message().unwrap(),
        permit(&binding, Effect::Promote, Some(hash(9)), 2)
            .message()
            .unwrap()
    );
}

fn signed_rollback(state: &State, head: &str, signer: u8) -> RollbackPermit {
    let mut p = state.rollback_request(head).unwrap();
    p.signature = hex::encode(key(signer).sign(&p.message().unwrap()).encode());
    p
}

fn verified() -> (State, Binding) {
    let mut state = initial();
    let binding = request(&state, 6);
    state.stage(binding.clone()).unwrap();
    state
        .arm(&permit(&binding, Effect::Trial, None, 1))
        .unwrap();
    state.finish(true, Some(hash(9))).unwrap();
    (state, binding)
}

#[test]
fn rollback_requires_current_head_promotion_role_and_a_permitted_previous_slot() {
    let (mut state, binding) = verified();
    let head = hash(51);
    assert!(state.rollback_request(&head).is_err());
    state
        .promote(&permit(&binding, Effect::Promote, Some(hash(9)), 2))
        .unwrap();
    let expected = state.clone();
    let valid = signed_rollback(&state, &head, 2);
    for signer in [1, 3] {
        let other = signed_rollback(&state, &head, signer);
        assert!(state.rollback(&other, &head).is_err());
    }
    let mut altered = valid.clone();
    altered.to = state.rescue.clone();
    altered.signature = hex::encode(key(2).sign(&altered.message().unwrap()).encode());
    assert!(state.rollback(&altered, &head).is_err());
    assert!(state.rollback(&valid, &hash(52)).is_err());
    assert_eq!(state, expected);
    let mut security = SecurityChange {
        scope: state.scope.clone(),
        previous: head.clone(),
        floor: 2,
        revoked: [state.last_good.raw.clone()].into_iter().collect(),
        signature: String::new(),
    };
    security.signature = hex::encode(key(3).sign(&security.message().unwrap()).encode());
    state.update_security(&security, &head).unwrap();
    assert!(state.rollback(&valid, &head).is_err());
    assert!(state.rollback_request(&hash(52)).is_err());
    assert_eq!(state.normal_boot(), Some(&binding.candidate));
}

#[test]
fn cancel_spends_approval_and_never_releases_an_unknown_writer() {
    let mut state = initial();
    let head = hash(51);
    let binding = request(&state, 7);
    state.stage(binding.clone()).unwrap();
    assert!(state.cancel(&hash(52), &head).is_err());
    state.cancel(&head, &head).unwrap();
    assert!(state.stage(binding).is_err());
    let mut probe = request(&state, 8);
    probe.trial_case = TrialCase::BeforeFlush;
    state.stage(probe.clone()).unwrap();
    state.arm(&permit(&probe, Effect::Trial, None, 1)).unwrap();
    assert!(state.finish(true, Some(hash(4))).is_err());
    assert!(state.cancel(&head, &head).is_err());
    state.finish(false, None).unwrap();
    assert!(state.cancel(&head, &head).is_err());
    assert!(state.normal_boot().is_none());
    let (mut healthy, _) = verified();
    healthy.cancel(&head, &head).unwrap();
    assert_eq!(healthy.normal_boot(), Some(&baseline().active));
    assert!(healthy.unsigned_request(Effect::Promote).is_err());
}

#[cfg(target_os = "macos")]
#[test]
fn rollback_replays_after_restart_and_missing_files_cannot_change_the_ledger() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ledger");
    let mut log = Journal::open(&root, true).unwrap();
    log.initialize(baseline()).unwrap();
    log.change(Transition::Enroll(data_fixture())).unwrap();
    let binding = request(log.state().unwrap(), 7);
    log.change(Transition::Stage(binding.clone())).unwrap();
    log.change(Transition::Trial(permit(&binding, Effect::Trial, None, 1)))
        .unwrap();
    log.change(Transition::Finish {
        fenced: true,
        health: Some(hash(9)),
    })
    .unwrap();
    let apply = Transition::Promote(permit(&binding, Effect::Promote, Some(hash(9)), 2));
    let head = log.head.clone();
    assert!(cli::switch(temp.path(), &mut log, apply.clone()).is_err());
    assert_eq!(log.head, head);
    // Replay uses previously committed events, not the current pin directory.
    log.change(apply).unwrap();
    drop(log);
    let mut log = Journal::open(&root, false).unwrap();
    let back = Transition::Rollback(signed_rollback(log.state().unwrap(), &log.head, 2));
    assert!(cli::switch(temp.path(), &mut log, back.clone()).is_err());
    assert_eq!(log.state().unwrap().slot, Slot::B);
    log.change(back.clone()).unwrap();
    drop(log);
    let mut log = Journal::open(&root, false).unwrap();
    assert!(log.change(back).is_err());
    let state = log.state().unwrap();
    assert_eq!((state.deployment, state.slot), (3, Slot::A));
    assert_eq!(state.normal_boot(), Some(&baseline().active));
    assert_eq!(state.data, Some(data_fixture()));
    assert!(state.used.contains(&binding.nonce));
    assert!(state.rollback_request(&log.head).is_err());
}

#[test]
fn legacy_security_key_and_incoming_key_both_authorize_rotation() {
    use ed25519_dalek::SigningKey as LegacyKey;
    let old_key = LegacyKey::from_bytes(&[11; 32]);
    let mut state = initial();
    let mut rotation = KeyRotation {
        scope: state.scope.clone(),
        previous: hash(33),
        trial_key: state.policy.trial_key.clone(),
        promotion_key: state.policy.promotion_key.clone(),
        security_key: state.policy.security_key.clone(),
        current_signature: String::new(),
        new_signature: String::new(),
    };
    state.policy.trial_key =
        hex::encode(LegacyKey::from_bytes(&[9; 32]).verifying_key().to_bytes());
    state.policy.promotion_key =
        hex::encode(LegacyKey::from_bytes(&[10; 32]).verifying_key().to_bytes());
    state.policy.security_key = hex::encode(old_key.verifying_key().to_bytes());
    assert!(state.policy.valid());
    let before = state.clone();
    let mut mixed = rotation.clone();
    mixed.trial_key = state.policy.trial_key.clone();
    assert!(mixed.validated_policy(&state, &hash(33)).is_err());
    let msg = rotation.message().unwrap();
    rotation.current_signature =
        hex::encode(ed25519_dalek::Signer::sign(&old_key, &msg).to_bytes());
    assert!(rotation.apply(&mut state, &hash(33)).is_err());
    rotation.new_signature = hex::encode(key(3).sign(&msg).encode());
    assert!(rotation.apply(&mut state, &hash(34)).is_err());
    assert_eq!(state, before);
    let mut unapproved = rotation.clone();
    unapproved.current_signature.clear();
    assert!(unapproved.apply(&mut state, &hash(33)).is_err());
    assert_eq!(state, before);
    rotation.apply(&mut state, &hash(33)).unwrap();
    assert!(state.policy.uses_ml_dsa());
    assert_eq!(state.security_revision, before.security_revision + 1);
    assert_eq!(state.policy.floor, before.policy.floor);
    assert_eq!(state.policy.revoked, before.policy.revoked);
    let migrated = state.clone();
    assert!(rotation.apply(&mut state, &hash(33)).is_err());

    // An old v1 bootstrap record may be opened and migrated. It may never be
    // used to initialize a new journal or authorize new trials.
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ledger");
    let mut log = Journal::open(&root, true).unwrap();
    let mut snapshot = baseline();
    snapshot.policy = before.policy.clone();
    assert!(log.initialize(snapshot.clone()).is_err());
    let previous = log.head.clone();
    drop(log);
    let bytes =
        serde_json::to_vec(&("kagiroi.boot-selector.v1", 1u64, &previous, &snapshot)).unwrap();
    let checksum = hex::encode(Sha256::digest(bytes));
    let row = serde_json::json!({
        "schema":1, "index":1, "previous":previous, "state":snapshot, "checksum":checksum,
    });
    let first = root.join("step-0000000000000001");
    fs::create_dir(&first).unwrap();
    fs::write(first.join("state.json"), serde_json::to_vec(&row).unwrap()).unwrap();
    let mut log = Journal::open(&root, false).unwrap();
    assert_eq!(log.state().unwrap(), &snapshot);
    let binding = request(&snapshot, 8);
    let mut rolling_back = initial();
    rolling_back.last_good = image(20, 2);
    for event in [
        Transition::Stage(binding.clone()),
        Transition::Trial(permit(&binding, Effect::Trial, None, 1)),
        Transition::Promote(permit(&binding, Effect::Promote, Some(hash(9)), 2)),
        Transition::Rollback(rolling_back.rollback_request(&log.head).unwrap()),
        Transition::Security(SecurityChange {
            scope: snapshot.scope.clone(),
            previous: log.head.clone(),
            floor: 1,
            revoked: BTreeSet::new(),
            signature: String::new(),
        }),
    ] {
        assert_eq!(
            log.change(event).unwrap_err().to_string(),
            "BOOT_KEY_ROTATION_REQUIRED"
        );
        assert_eq!(log.head, checksum);
    }
    let mut transition = rotation.clone();
    transition.previous = log.head.clone();
    let message = transition.message().unwrap();
    transition.current_signature =
        hex::encode(ed25519_dalek::Signer::sign(&old_key, &message).to_bytes());
    assert!(
        log.change(Transition::RotateKeys(transition.clone()))
            .is_err()
    );
    assert_eq!(log.head, checksum);
    transition.new_signature = hex::encode(key(3).sign(&message).encode());
    log.change(Transition::RotateKeys(transition.clone()))
        .unwrap();
    let next = log.state().unwrap().clone();
    assert!(next.policy.uses_ml_dsa());
    assert_eq!(next.normal_boot(), Some(&snapshot.active));
    drop(log);
    let mut reopened = Journal::open(&root, false).unwrap();
    assert_eq!(reopened.state().unwrap(), &next);
    assert!(reopened.change(Transition::RotateKeys(transition)).is_err());

    let downgrade = KeyRotation {
        trial_key: before.policy.trial_key,
        promotion_key: before.policy.promotion_key,
        security_key: before.policy.security_key,
        ..rotation
    };
    assert!(downgrade.validated_policy(&state, &hash(33)).is_err());
    assert_eq!(state, migrated);
}
