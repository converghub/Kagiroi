//! Owner presence checks with a software ML-DSA authenticator (#445).
use super::*;
use kagiroi_pqc::pkcs8::EncodePublicKey;
use kagiroi_pqc::{KeyInit, Keypair, Signer};
use kagiroi_pqc::{Signature, SigningKey};

const PORT: u16 = 12081;

/// A software ML-DSA authenticator that builds authenticatorData and
/// clientDataJSON the way a browser and a platform authenticator do.
struct Authenticator {
    key: SigningKey,
    id: Vec<u8>,
    count: u32,
    flags: u8,
    origin: String,
    rp: [u8; 32],
}

impl Authenticator {
    fn new(seed: u8) -> Self {
        Self {
            key: SigningKey::new_from_slice(&[seed; 32]).unwrap(),
            id: (0..20)
                .map(|index| seed.wrapping_mul(31).wrapping_add(index))
                .collect(),
            count: 0,
            flags: FLAG_USER_PRESENT | FLAG_USER_VERIFIED,
            origin: format!("http://localhost:{PORT}"),
            rp: sha256(b"localhost"),
        }
    }

    fn spki(&self) -> Vec<u8> {
        self.key
            .verifying_key()
            .to_public_key_der()
            .unwrap()
            .as_bytes()
            .to_vec()
    }

    /// The COSE AKP key a platform authenticator puts after the ID.
    fn cose(&self) -> Vec<u8> {
        let raw_key = self.key.verifying_key().encode();
        let mut cose = vec![0xa3, 1, 7, 3, 0x38, 49, 0x20, 0x59, 0x0a, 0x20];
        cose.extend_from_slice(raw_key.as_slice());

        cose
    }

    fn client_data(&self, kind: &str, challenge: &str) -> Vec<u8> {
        format!(
            r#"{{"type":"{kind}","challenge":"{challenge}","origin":"{}","crossOrigin":false,"other_keys_can_be_added_here":"do not compare clientDataJSON against a template"}}"#,
            self.origin
        )
        .into_bytes()
    }

    fn registration(&self, options: &Value) -> Value {
        let challenge = options["challenge"].as_str().unwrap();
        let mut data = self.rp.to_vec();
        data.push(self.flags | FLAG_ATTESTED_CREDENTIAL);
        data.extend_from_slice(&self.count.to_be_bytes());
        data.extend_from_slice(&[0; 16]);
        data.extend_from_slice(&(self.id.len() as u16).to_be_bytes());
        data.extend_from_slice(&self.id);
        data.extend_from_slice(&self.cose());
        json!({"challenge": challenge, "label": "このMac", "credential": {
            "id": base64url_encode(&self.id),
            "client_data_json": base64url_encode(&self.client_data("webauthn.create", challenge)),
            "authenticator_data": base64url_encode(&data),
            "public_key_spki": base64url_encode(&self.spki()),
            "public_key_algorithm": ML_DSA_87, "authenticator_attachment": "platform"}})
    }

    fn assertion(&self, challenge: &str) -> Value {
        let mut data = self.rp.to_vec();
        data.push(self.flags);
        data.extend_from_slice(&self.count.to_be_bytes());
        let client = self.client_data("webauthn.get", challenge);
        let signature: Signature = self.key.sign(&[data.as_slice(), &sha256(&client)].concat());
        json!({"challenge": challenge, "credential_id": base64url_encode(&self.id),
               "client_data_json": base64url_encode(&client),
               "authenticator_data": base64url_encode(&data),
               "signature": base64url_encode(signature.encode().as_slice()),
               "user_handle": null, "authenticator_attachment": "platform"})
    }
}

fn presence() -> (tempfile::TempDir, OwnerPresence) {
    let temp = tempfile::tempdir().unwrap();
    let presence = OwnerPresence::new(temp.path(), PORT);
    (temp, presence)
}

/// The first passkey, registered with this server start's one-time code.
fn register(presence: &OwnerPresence, key: &Authenticator) -> Result<Value, PresenceError> {
    let code = presence
        .issue_bootstrap_code()
        .unwrap()
        .expect("a code while none is registered");
    let options = presence
        .registration_options(&json!({"bootstrap_code": code}))
        .unwrap();
    let mut request = key.registration(&options);
    request["bootstrap_code"] = json!(code);
    presence.register(request)
}

/// A registration once a passkey exists, without the assertion it needs.
fn register_without_assertion(
    presence: &OwnerPresence,
    key: &Authenticator,
) -> Result<Value, PresenceError> {
    let options = presence.registration_options(&json!({})).unwrap();
    presence.register(key.registration(&options))
}

/// The binding of adding `key`: its ID and its public key.
fn adding(key: &Authenticator) -> PresenceBinding {
    PresenceBinding::RegisterPresenceCredential(RegisterCredentialBinding {
        credential_id_sha256: hex(&sha256(&key.id)),
        public_key_spki_sha256: hex(&sha256(&key.spki())),
    })
}

/// Ages every pending challenge on the wall clock only, as a sleeping Mac
/// does (the monotonic clock does not advance during sleep).
fn sleep_past_lifetime(presence: &OwnerPresence) {
    for entry in presence.lock_challenges().iter_mut() {
        entry.issued_wall = SystemTime::now() - CHALLENGE_LIFETIME - Duration::from_secs(1);
    }
}

fn approval(sequence: u64) -> PresenceBinding {
    PresenceBinding::ApproveReflection(ApproveReflectionBinding {
        task_id: format!("task-{}", "a".repeat(64)),
        approved_sequence: sequence,
        review_diff_sha256: "b".repeat(64),
        source_commit: "c".repeat(40),
        target_branch: "kagiroi/presence".into(),
    })
}

fn challenge(presence: &OwnerPresence, binding: &PresenceBinding) -> String {
    presence.challenge(binding.request()).unwrap()["challenge"]
        .as_str()
        .unwrap()
        .to_string()
}

fn refused(result: Result<OwnerPresenceRecordV1, PresenceError>) -> &'static str {
    let error = result.expect_err("the assertion must be refused");
    assert_eq!(
        (error.status, error.code),
        (409, "presence_invalid"),
        "{error:?}"
    );
    error.reason
}

#[test]
fn bindings_are_typed_per_purpose() {
    let grant = |role: &str, ops: &[&str]| json!({"role": role, "operations": ops});
    let subject = format!("subj-{}", "1".repeat(32));
    let task = format!("task-{}", "2".repeat(64));
    let connection = format!("conn-{}", "3".repeat(32));
    for (purpose, binding) in [
        (
            "admit_resident",
            json!({"task_id": task, "grant_epoch": 0, "admission_request_id": "adm-1", "connection_id": connection,
                                  "role": "reader", "operations": ["describe", "observe", "read"], "expires_at_unix_ms": 1}),
        ),
        (
            "assign_writer",
            json!({"task_id": task, "subject_id": subject, "writer_epoch": 3,
                                 "before": grant("reader", &["read"]), "after": grant("writer", &["read", "write"])}),
        ),
        (
            "expand_grant",
            json!({"task_id": task, "subject_id": subject, "grant_epoch": 2,
                                "before": grant("reader", &["read"]), "after": grant("reader", &["read", "execute"])}),
        ),
        (
            "run_boot_check",
            json!({"task_id": task, "fix_id": format!("fix-{}", "4".repeat(32)),
                   "verification_id": format!("ver-{}", "5".repeat(32)),
                   "diff_sha256": "d".repeat(64), "source_commit": "c".repeat(40), "run": 1}),
        ),
        (
            "remember_connection",
            json!({"connection_id": connection, "client_id": "client.1", "display_name": "アシスタント"}),
        ),
        (
            "register_presence_credential",
            json!({"credential_id_sha256": "f".repeat(64), "public_key_spki_sha256": "e".repeat(64)}),
        ),
    ] {
        let parsed = PresenceBinding::parse(purpose, binding.clone()).unwrap();
        assert_eq!(parsed.purpose().as_str(), purpose);
        let mut extra = binding.clone();
        extra["note"] = json!("x");
        assert_eq!(
            PresenceBinding::parse(purpose, extra).unwrap_err().reason,
            "binding_fields_invalid",
            "{purpose}"
        );
    }
    assert_eq!(
        PresenceBinding::parse("approve", json!({}))
            .unwrap_err()
            .reason,
        "purpose_unknown"
    );
    // A grant change is bound to the Task's epoch before it (#445 review):
    // the same change at another epoch is another binding, and none is
    // accepted without its epoch.
    for (purpose, epoch) in [
        ("assign_writer", "writer_epoch"),
        ("expand_grant", "grant_epoch"),
    ] {
        let at = |value: u64| {
            let mut binding = json!({"task_id": task, "subject_id": subject,
                "before": grant("reader", &["read"]), "after": grant("writer", &["read"])});
            binding[epoch] = json!(value);
            binding
        };
        let digest = |value: u64| PresenceBinding::parse(purpose, at(value)).unwrap().digest();
        assert_ne!(digest(4), digest(5), "{purpose}");
        let mut without = at(4);
        without.as_object_mut().unwrap().remove(epoch);
        assert_eq!(
            PresenceBinding::parse(purpose, without).unwrap_err().reason,
            "binding_fields_invalid",
            "{purpose}"
        );
    }
    // An admission is bound to the Task's grant epoch before it too
    // (#445 second review).
    let admitting = |epoch: Option<u64>| {
        let mut binding = json!({"task_id": task, "admission_request_id": "adm-1",
            "connection_id": connection, "role": "reader", "operations": ["read"],
            "expires_at_unix_ms": 1});
        if let Some(epoch) = epoch {
            binding["grant_epoch"] = json!(epoch);
        }
        PresenceBinding::parse("admit_resident", binding)
    };
    assert_ne!(
        admitting(Some(1)).unwrap().digest(),
        admitting(Some(2)).unwrap().digest()
    );
    assert_eq!(
        admitting(None).unwrap_err().reason,
        "binding_fields_invalid"
    );
    // A boot check is bound to the diff that was read and to its run.
    let booting = |diff: &str, run: u32| {
        PresenceBinding::parse(
            "run_boot_check",
            json!({"task_id": task, "fix_id": format!("fix-{}", "4".repeat(32)),
                   "verification_id": format!("ver-{}", "5".repeat(32)),
                   "diff_sha256": diff.repeat(64), "source_commit": "c".repeat(40), "run": run}),
        )
    };
    let digest = |diff, run| booting(diff, run).unwrap().digest();
    assert_ne!(digest("d", 1), digest("e", 1));
    assert_ne!(digest("d", 1), digest("d", 2));
    assert_eq!(
        booting("d", 0).unwrap_err().reason,
        "binding_values_invalid"
    );
    let unknown_operation = json!({"task_id": task, "subject_id": subject, "writer_epoch": 0,
        "before": grant("reader", &["read"]), "after": grant("writer", &["read", "merge"])});
    assert_eq!(
        PresenceBinding::parse("assign_writer", unknown_operation)
            .unwrap_err()
            .reason,
        "binding_values_invalid"
    );
    let mut bad_branch = approval(1).request();
    bad_branch["binding"]["target_branch"] = json!("../main");
    assert_eq!(
        PresenceBinding::parse("approve_reflection", bad_branch["binding"].clone())
            .unwrap_err()
            .reason,
        "binding_values_invalid"
    );
}

#[test]
fn a_registered_credential_verifies_an_assertion_into_a_record() {
    let (temp, presence) = presence();
    let key = Authenticator::new(3);
    // Open while no passkey is registered; a pending code is not said.
    assert_eq!(presence.status()["initial_registration_open"], true);
    assert!(presence.status().get("bootstrap").is_none());
    assert_eq!(
        presence.challenge(approval(1).request()).unwrap_err().code,
        "presence_not_registered"
    );
    let registered = register(&presence, &key).unwrap();
    assert_eq!(registered["credentials"], 1);
    assert!(registered["owner_presence"].is_null());
    let status = presence.status();
    assert_eq!(status["initial_registration_open"], false);
    assert_eq!(
        status["credentials"][0]["credential_id_sha256"],
        hex(&sha256(&key.id))
    );
    // The store is private and holds only the public key.
    let directory = temp.path().join(OWNER_PRESENCE_DIR);
    assert_eq!(fs::metadata(&directory).unwrap().mode() & 0o777, 0o700);
    let stored = fs::read(directory.join(CREDENTIALS_FILE)).unwrap();
    assert_eq!(
        fs::metadata(directory.join(CREDENTIALS_FILE))
            .unwrap()
            .mode()
            & 0o777,
        0o600
    );
    assert!(
        String::from_utf8(stored)
            .unwrap()
            .contains(&base64url_encode(&key.spki()))
    );

    let binding = approval(4);
    let issued = challenge(&presence, &binding);
    let answer = presence.challenge(binding.request()).unwrap();
    assert_eq!(answer["rp_id"], "localhost");
    assert_eq!(answer["user_verification"], "required");
    assert_eq!(
        answer["allow_credentials"][0]["id"],
        base64url_encode(&key.id)
    );
    let record = presence
        .verify(&key.assertion(&issued), Some(&binding))
        .unwrap();
    assert_eq!(
        record.to_value(),
        json!({"schema": "kagiroi.owner_presence.v1", "kind": "webauthn", "user_verified": true,
               "credential_id_sha256": hex(&sha256(&key.id)),
               "challenge_sha256": hex(&sha256(&base64url_decode(&issued).unwrap())),
               "purpose": "approve_reflection", "binding_sha256": hex(&binding.digest()),
               "authenticator_attachment": "platform"})
    );
}

#[test]
fn challenges_are_single_use_bound_and_expire() {
    let (_temp, presence) = presence();
    let key = Authenticator::new(4);
    register(&presence, &key).unwrap();
    let binding = approval(5);

    // A reused challenge, even after a successful verification.
    let issued = challenge(&presence, &binding);
    let assertion = key.assertion(&issued);
    presence.verify(&assertion, Some(&binding)).unwrap();
    assert_eq!(
        refused(presence.verify(&assertion, Some(&binding))),
        "challenge_unknown_or_used"
    );
    // A refused attempt consumes its challenge too.
    let issued = challenge(&presence, &binding);
    let assertion = key.assertion(&issued);
    assert_eq!(
        refused(presence.verify(&assertion, Some(&approval(6)))),
        "binding_mismatch"
    );
    assert_eq!(
        refused(presence.verify(&assertion, Some(&binding))),
        "challenge_unknown_or_used"
    );
    // An expired challenge.
    let expiring = OwnerPresence::new(presence.directory.parent().unwrap(), PORT)
        .with_challenge_lifetime(Duration::ZERO);
    let issued = challenge(&expiring, &binding);
    assert_eq!(
        refused(expiring.verify(&key.assertion(&issued), Some(&binding))),
        "challenge_expired"
    );
    // A challenge whose wall-clock age passed the lifetime while the Mac
    // slept (its monotonic age is still small).
    let issued = challenge(&presence, &binding);
    sleep_past_lifetime(&presence);
    assert_eq!(
        refused(presence.verify(&key.assertion(&issued), Some(&binding))),
        "challenge_expired"
    );
    // A challenge for another purpose.
    let other = PresenceBinding::RegisterPresenceCredential(RegisterCredentialBinding {
        credential_id_sha256: "e".repeat(64),
        public_key_spki_sha256: "f".repeat(64),
    });
    let issued = challenge(&presence, &other);
    assert_eq!(
        refused(presence.verify(&key.assertion(&issued), Some(&binding))),
        "purpose_mismatch"
    );
    // A challenge for other values of the same purpose.
    let issued = challenge(&presence, &approval(9));
    assert_eq!(
        refused(presence.verify(&key.assertion(&issued), Some(&binding))),
        "binding_mismatch"
    );
    // Values that cannot form a binding match nothing.
    let issued = challenge(&presence, &binding);
    assert_eq!(
        refused(presence.verify(&key.assertion(&issued), None)),
        "binding_mismatch"
    );
    // A registration challenge is not an assertion challenge.
    let options = presence.registration_options(&json!({})).unwrap();
    let issued = options["challenge"].as_str().unwrap();
    assert_eq!(
        refused(presence.verify(&key.assertion(issued), Some(&binding))),
        "challenge_purpose_mismatch"
    );
    // A challenge this server never issued.
    let foreign = base64url_encode(&[7; 32]);
    assert_eq!(
        refused(presence.verify(&key.assertion(&foreign), Some(&binding))),
        "challenge_unknown_or_used"
    );
}

#[test]
fn origin_rp_flags_signature_credential_and_counter_are_checked() {
    let (_temp, presence) = presence();
    let key = Authenticator::new(5);
    register(&presence, &key).unwrap();
    let binding = approval(2);
    let attempt = |change: &dyn Fn(&mut Authenticator)| {
        let mut asserting = Authenticator::new(5);
        change(&mut asserting);
        let issued = challenge(&presence, &binding);
        presence.verify(&asserting.assertion(&issued), Some(&binding))
    };
    assert_eq!(
        refused(attempt(&|a| a.origin = format!("http://127.0.0.1:{PORT}"))),
        "client_data_origin_mismatch"
    );
    assert_eq!(
        refused(attempt(&|a| a.origin = "http://localhost:12082".into())),
        "client_data_origin_mismatch"
    );
    assert_eq!(
        refused(attempt(&|a| a.rp = sha256(b"127.0.0.1"))),
        "rp_id_hash_mismatch"
    );
    assert_eq!(
        refused(attempt(&|a| a.flags = FLAG_USER_VERIFIED)),
        "user_presence_missing"
    );
    assert_eq!(
        refused(attempt(&|a| a.flags = FLAG_USER_PRESENT)),
        "user_verification_missing"
    );
    assert_eq!(
        refused(attempt(
            &|a| a.key = SigningKey::new_from_slice(&[6; 32]).unwrap()
        )),
        "signature_invalid"
    );
    assert_eq!(
        refused(attempt(&|a| a.id = vec![9; 20])),
        "credential_unknown"
    );
    // A tampered signed byte (the counter) is a bad signature.
    let issued = challenge(&presence, &binding);
    let mut assertion = key.assertion(&issued);
    let mut data = base64url_decode(assertion["authenticator_data"].as_str().unwrap()).unwrap();
    data[36] ^= 1;
    assertion["authenticator_data"] = json!(base64url_encode(&data));
    assert_eq!(
        refused(presence.verify(&assertion, Some(&binding))),
        "signature_invalid"
    );
    // A cross-origin ceremony.
    let issued = challenge(&presence, &binding);
    let mut assertion = key.assertion(&issued);
    let client = String::from_utf8(
        base64url_decode(assertion["client_data_json"].as_str().unwrap()).unwrap(),
    )
    .unwrap()
    .replace(r#""crossOrigin":false"#, r#""crossOrigin":true"#);
    assertion["client_data_json"] = json!(base64url_encode(client.as_bytes()));
    assert_eq!(
        refused(presence.verify(&assertion, Some(&binding))),
        "client_data_cross_origin"
    );

    // Counters: 0 stays allowed while both sides are 0; once non-zero they
    // must strictly increase.
    assert!(attempt(&|_| {}).is_ok());
    assert!(attempt(&|a| a.count = 5).is_ok());
    assert_eq!(
        refused(attempt(&|a| a.count = 5)),
        "sign_count_not_increasing"
    );
    assert_eq!(
        refused(attempt(&|a| a.count = 4)),
        "sign_count_not_increasing"
    );
    assert_eq!(
        refused(attempt(&|a| a.count = 0)),
        "sign_count_not_increasing"
    );
    assert!(attempt(&|a| a.count = 6).is_ok());
    assert_eq!(presence.status()["credentials"][0]["sign_count"], 6);
}

#[test]
fn only_the_first_credential_registers_without_an_assertion() {
    let (_temp, presence) = presence();
    let mut first = Authenticator::new(7);
    let second = Authenticator::new(8);
    register(&presence, &first).unwrap();
    // The code served once: a second one is not issued while a passkey exists.
    assert_eq!(presence.issue_bootstrap_code().unwrap(), None);
    assert_eq!(presence.status()["initial_registration_open"], false);
    // A second registration without an assertion is refused and changes nothing.
    let refusal = register_without_assertion(&presence, &second).unwrap_err();
    assert_eq!(
        (refusal.code, refusal.reason),
        (
            "presence_required",
            "registered_credential_presence_required"
        )
    );
    assert_eq!(
        presence.status()["credentials"].as_array().unwrap().len(),
        1
    );
    // With an assertion of the first credential for the second one's ID.
    let options = presence.registration_options(&json!({})).unwrap();
    assert_eq!(options["requires_owner_presence"], true);
    assert_eq!(
        options["exclude_credentials"][0]["id"],
        base64url_encode(&first.id)
    );
    let mut request = second.registration(&options);
    request["owner_presence"] = first.assertion(&challenge(&presence, &adding(&first)));
    assert_eq!(
        presence.register(request).unwrap_err().reason,
        "binding_mismatch"
    );
    // An assertion for the second credential's ID but another key does not
    // authorize this key.
    let options = presence.registration_options(&json!({})).unwrap();
    let mut request = second.registration(&options);
    let other_key = PresenceBinding::RegisterPresenceCredential(RegisterCredentialBinding {
        credential_id_sha256: hex(&sha256(&second.id)),
        public_key_spki_sha256: hex(&sha256(&first.spki())),
    });
    request["owner_presence"] = first.assertion(&challenge(&presence, &other_key));
    assert_eq!(
        presence.register(request).unwrap_err().reason,
        "binding_mismatch"
    );
    let options = presence.registration_options(&json!({})).unwrap();
    let mut request = second.registration(&options);
    let binding = adding(&second);
    request["owner_presence"] = first.assertion(&challenge(&presence, &binding));
    let added = presence.register(request).unwrap();
    assert_eq!(added["credentials"], 2);
    assert_eq!(
        added["owner_presence"]["purpose"],
        "register_presence_credential"
    );
    // The new credential verifies on its own.
    let approval = approval(3);
    let issued = challenge(&presence, &approval);
    assert!(
        presence
            .verify(&second.assertion(&issued), Some(&approval))
            .is_ok()
    );
    // The same credential is not added twice, and a registration
    // challenge is consumed by its first use. The refused registration still
    // keeps the counter its verified assertion moved.
    first.count = 3;
    let options = presence.registration_options(&json!({})).unwrap();
    let mut again = second.registration(&options);
    again["owner_presence"] = first.assertion(&challenge(&presence, &binding));
    assert_eq!(
        presence.register(again.clone()).unwrap_err().code,
        "presence_credential_exists"
    );
    assert_eq!(presence.status()["credentials"][0]["sign_count"], 3);
    // (`approval` is the binding for sequence 3 above.)
    let issued = challenge(&presence, &approval);
    assert_eq!(
        refused(presence.verify(&first.assertion(&issued), Some(&approval))),
        "sign_count_not_increasing"
    );
    assert_eq!(
        presence.register(again).unwrap_err().reason,
        "challenge_unknown_or_used"
    );
}

/// Sets the times of the wrong first-registration codes: `count` of them,
/// all `age` ago. None when the monotonic clock cannot go back that far.
fn set_bootstrap_failures(presence: &OwnerPresence, count: usize, age: Duration) -> Option<()> {
    let at = Instant::now().checked_sub(age)?;
    let mut state = presence.lock_bootstrap();
    let Bootstrap::Active { failures, .. } = &mut *state else {
        panic!("no code is active");
    };
    *failures = std::iter::repeat(at).take(count).collect();
    Some(())
}

#[test]
fn the_first_registration_needs_this_server_start_s_one_time_code() {
    let (_temp, presence) = presence();
    let key = Authenticator::new(6);
    let refusal = |body: Value| presence.registration_options(&body).unwrap_err();
    // No code issued in this server start: nothing can register.
    assert_eq!(
        refusal(json!({"bootstrap_code": "ABCDEFGH"})).code,
        "presence_bootstrap_unavailable"
    );
    let code = presence.issue_bootstrap_code().unwrap().unwrap();
    assert_eq!(code.len(), 8);
    assert!(code.bytes().all(|byte| BOOTSTRAP_ALPHABET.contains(&byte)));
    // Issued once per server start; never in an answer, and no answer says
    // whether one is pending (#445 second review).
    assert_eq!(presence.issue_bootstrap_code().unwrap(), None);
    let status = presence.status();
    assert_eq!(status["initial_registration_open"], true);
    assert!(status.get("bootstrap").is_none());
    assert!(presence.summary().get("bootstrap").is_none());
    assert!(!status.to_string().contains(&code));
    assert_eq!(refusal(json!({})).code, "presence_bootstrap_required");
    // A wrong code at registration counts like one at the options.
    let options = presence
        .registration_options(&json!({"bootstrap_code": code}))
        .unwrap();
    assert!(!options.to_string().contains(&code));
    let mut request = key.registration(&options);
    request["bootstrap_code"] = json!("22222222");
    assert_eq!(
        presence.register(request).unwrap_err().code,
        "presence_bootstrap_invalid"
    );
    // Rate limited, never locked out: within a second of a wrong code no
    // code is compared, the right one included.
    let limited = refusal(json!({"bootstrap_code": code}));
    assert_eq!(
        (limited.status, limited.code, limited.reason),
        (
            429,
            "presence_bootstrap_rate_limited",
            "bootstrap_attempt_within_one_second"
        )
    );
    set_bootstrap_failures(&presence, 1, Duration::from_secs(2)).unwrap();
    assert_eq!(
        refusal(json!({"bootstrap_code": "33333333"})).code,
        "presence_bootstrap_invalid"
    );
    // At most 600 wrong codes an hour.
    set_bootstrap_failures(
        &presence,
        BOOTSTRAP_FAILURES_PER_WINDOW,
        Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(
        refusal(json!({"bootstrap_code": code})).reason,
        "bootstrap_attempts_per_hour_reached"
    );
    assert_eq!(
        presence.status()["credentials"].as_array().unwrap().len(),
        0
    );
    // An hour later the same code still works: it registers exactly once.
    let past_the_hour = BOOTSTRAP_FAILURE_WINDOW + Duration::from_secs(1);
    if set_bootstrap_failures(&presence, BOOTSTRAP_FAILURES_PER_WINDOW, past_the_hour).is_none() {
        set_bootstrap_failures(&presence, 0, Duration::ZERO).unwrap();
    }
    let options = presence
        .registration_options(&json!({"bootstrap_code": code}))
        .unwrap();
    let mut request = key.registration(&options);
    request["bootstrap_code"] = json!(code);
    presence.register(request).unwrap();
    assert_eq!(presence.status()["initial_registration_open"], false);
    assert_eq!(
        register_without_assertion(&presence, &Authenticator::new(7))
            .unwrap_err()
            .code,
        "presence_required"
    );
}

/// The code never shows in `Debug` output (#445 second review).
#[test]
fn the_first_registration_code_is_redacted_in_debug_output() {
    let (_temp, presence) = presence();
    let code = presence.issue_bootstrap_code().unwrap().unwrap();
    let shown = format!("{:?}", *presence.lock_bootstrap());
    assert!(
        !shown.contains(&code) && shown.contains("<redacted>"),
        "{shown}"
    );
}

#[test]
fn a_closed_registration_issues_no_code_and_registers_nothing() {
    let (_temp, presence) = presence();
    presence.close_registration("loopback_ipv6_port_held_by_another_process");
    assert_eq!(presence.issue_bootstrap_code().unwrap(), None);
    let refusal = presence
        .registration_options(&json!({"bootstrap_code": "ABCDEFGH"}))
        .unwrap_err();
    assert_eq!(
        (refusal.code, refusal.reason),
        (
            "presence_registration_closed",
            "loopback_ipv6_port_held_by_another_process"
        )
    );
    let status = presence.status();
    assert_eq!(status["initial_registration_open"], false);
    assert_eq!(
        status["registration_closed"],
        "loopback_ipv6_port_held_by_another_process"
    );
}

#[test]
fn a_record_matches_only_its_shape_purpose_and_binding() {
    let (_temp, presence) = presence();
    let key = Authenticator::new(4);
    register(&presence, &key).unwrap();
    let binding = approval(2);
    let issued = challenge(&presence, &binding);
    let record = presence
        .verify(&key.assertion(&issued), Some(&binding))
        .unwrap()
        .to_value();
    assert_eq!(record_matches(&record, &binding), Ok(()));
    assert_eq!(
        record_matches(&record, &approval(3)),
        Err("owner_presence_binding_mismatch")
    );
    assert_eq!(
        record_matches(&record, &adding(&key)),
        Err("owner_presence_binding_mismatch")
    );
    for (field, value) in [
        ("raw_assertion", json!("never kept")),
        ("user_verified", json!(false)),
        ("binding_sha256", json!("B".repeat(64))),
        ("authenticator_attachment", json!("usb")),
    ] {
        let mut changed = record.clone();
        changed[field] = value;
        assert_eq!(
            record_matches(&changed, &binding),
            Err("owner_presence_record_invalid"),
            "{field}"
        );
    }
}

#[test]
fn registration_checks_the_ceremony_and_the_key() {
    let (_temp, presence) = presence();
    let key = Authenticator::new(9);
    let code = presence.issue_bootstrap_code().unwrap().unwrap();
    let options = || {
        presence
            .registration_options(&json!({"bootstrap_code": code}))
            .unwrap()
    };
    let refusal = |change: &dyn Fn(&mut Value)| {
        let mut request = key.registration(&options());
        request["bootstrap_code"] = json!(code);
        change(&mut request);
        presence.register(request).unwrap_err().reason
    };
    let credential = |request: &mut Value, field: &str, value: Value| {
        request["credential"][field] = value;
    };
    assert_eq!(
        refusal(&|r| credential(r, "public_key_algorithm", json!(-257))),
        "public_key_algorithm_unsupported"
    );
    assert_eq!(
        refusal(&|r| credential(r, "public_key_spki", json!(base64url_encode(&[0x30, 0x00])))),
        "public_key_invalid"
    );
    assert_eq!(
        refusal(&|r| credential(r, "id", json!(base64url_encode(&[1; 20])))),
        "attested_credential_id_mismatch"
    );
    let mut wrong_origin = Authenticator::new(9);
    wrong_origin.origin = format!("http://127.0.0.1:{PORT}");
    assert_eq!(
        presence
            .register(wrong_origin.registration(&options()))
            .unwrap_err()
            .reason,
        "client_data_origin_mismatch"
    );
    let mut no_uv = Authenticator::new(9);
    no_uv.flags = FLAG_USER_PRESENT;
    assert_eq!(
        presence
            .register(no_uv.registration(&options()))
            .unwrap_err()
            .reason,
        "user_verification_missing"
    );
    // A get ceremony's client data is not a create ceremony.
    assert_eq!(
        refusal(&|r| {
            let challenge = r["challenge"].as_str().unwrap().to_string();
            credential(
                r,
                "client_data_json",
                json!(base64url_encode(
                    &key.client_data("webauthn.get", &challenge)
                )),
            );
        }),
        "client_data_type_mismatch"
    );
    assert_eq!(refusal(&|r| r["label"] = json!("")), "label_invalid");
    assert_eq!(
        refusal(&|r| r["extra"] = json!(1)),
        "registration_request_invalid"
    );
    // Nothing was registered by any refused attempt.
    assert_eq!(presence.status()["initial_registration_open"], true);
}

#[test]
fn an_unreadable_store_is_never_an_empty_one() {
    let (temp, presence) = presence();
    let key = Authenticator::new(2);
    register(&presence, &key).unwrap();
    let file = temp.path().join(OWNER_PRESENCE_DIR).join(CREDENTIALS_FILE);
    fs::write(&file, b"{\"schema\":\"other\",\"credentials\":[]}").unwrap();
    let status = presence.status();
    assert_eq!(status["store"]["available"], false);
    assert_eq!(status["initial_registration_open"], false);
    assert_eq!(
        presence.registration_options(&json!({})).unwrap_err().code,
        "presence_store_unavailable"
    );
    assert_eq!(
        presence.challenge(approval(1).request()).unwrap_err().code,
        "presence_store_unavailable"
    );
    fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(temp.path().join("elsewhere"), &file).unwrap();
    assert_eq!(presence.status()["store"]["available"], false);
}

#[test]
fn migrated_store_retires_es256_only_after_an_authenticated_ml_dsa_assertion() {
    use p256::ecdsa::signature::Signer as LegacySigner;
    use p256::pkcs8::EncodePublicKey as LegacySpki;
    let (temp, server) = presence();
    let old = Authenticator::new(41);
    let next = Authenticator::new(42);
    register(&server, &old).unwrap();
    let old_key = p256::ecdsa::SigningKey::from_slice(&[41; 32]).unwrap();
    let mut file = server.read_store().unwrap().unwrap();
    file.credentials[0].algorithm = ES256;
    file.credentials[0].public_key_spki = base64url_encode(
        p256::PublicKey::from(old_key.verifying_key())
            .to_public_key_der()
            .unwrap()
            .as_bytes(),
    );
    server.write_store(&file).unwrap();
    let path = server.directory.join(CREDENTIALS_FILE);
    let mut json: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    json.as_object_mut().unwrap().remove("pq_required");
    std::fs::write(path, serde_json::to_vec_pretty(&json).unwrap()).unwrap();

    let legacy_assertion = |issued: &str| {
        let mut envelope = old.assertion(issued);
        let data =
            decode_bounded(envelope["authenticator_data"].as_str().unwrap(), 37, 4096).unwrap();
        let client = old.client_data("webauthn.get", issued);
        let signature: p256::ecdsa::Signature =
            old_key.sign(&[data.as_slice(), &sha256(&client)].concat());
        envelope["signature"] = json!(base64url_encode(signature.to_der().as_bytes()));
        envelope
    };
    let options = server.registration_options(&json!({})).unwrap();
    let mut request = next.registration(&options);
    request["owner_presence"] = legacy_assertion(&challenge(&server, &adding(&next)));
    server.register(request).unwrap();
    let action = approval(3);
    let bad = challenge(&server, &action);
    let mut envelope = next.assertion(&bad);
    envelope["signature"] = json!("AAAA");
    assert!(server.verify(&envelope, Some(&action)).is_err());
    assert!(!server.read_store().unwrap().unwrap().pq_required);
    server
        .verify(&next.assertion(&challenge(&server, &action)), Some(&action))
        .unwrap();
    let restarted = OwnerPresence::new(temp.path(), PORT);
    assert!(restarted.read_store().unwrap().unwrap().pq_required);
    let issued = challenge(&restarted, &action);
    assert_eq!(
        refused(restarted.verify(&legacy_assertion(&issued), Some(&action))),
        "legacy_credential_retired"
    );
}

#[test]
fn base64url_is_strict_and_round_trips() {
    for length in 0..40 {
        let bytes: Vec<u8> = (0..length).map(|index| (index * 37 + 11) as u8).collect();
        let text = base64url_encode(&bytes);
        assert!(!text.contains(['=', '+', '/']));
        assert_eq!(base64url_decode(&text).unwrap(), bytes);
    }
    assert_eq!(base64url_encode(&[0xfb, 0xff]), "-_8");
    for bad in ["A", "AB=", "AB==", "A+B/", "AB C", "AF", "AAB", "-_9"] {
        assert!(base64url_decode(bad).is_none(), "{bad}");
    }
}

#[test]
fn registrations_and_assertions_wait_in_separate_pools() {
    let (_temp, presence) = presence();
    let key = Authenticator::new(3);
    register(&presence, &key).unwrap();
    for _ in 0..MAX_PENDING_REGISTRATIONS {
        presence.registration_options(&json!({})).unwrap();
    }
    let busy = presence.registration_options(&json!({})).unwrap_err();
    assert_eq!(
        (busy.status, busy.code, busy.reason),
        (
            503,
            "presence_challenges_busy",
            "too_many_pending_registrations"
        )
    );
    // Full registrations do not crowd out assertions, and the reverse.
    for _ in 0..MAX_PENDING_ASSERTIONS {
        challenge(&presence, &approval(1));
    }
    assert_eq!(
        presence
            .challenge(approval(1).request())
            .unwrap_err()
            .reason,
        "too_many_pending_assertions"
    );
    // Expired entries leave before any refusal.
    sleep_past_lifetime(&presence);
    presence.registration_options(&json!({})).unwrap();
    challenge(&presence, &approval(1));
}
