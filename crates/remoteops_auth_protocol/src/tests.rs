use alloc::vec;
use alloc::vec::Vec;

use super::*;

fn bytes32(value: u8) -> [u8; 32] {
    [value; 32]
}

fn keys() -> RemoteOpsMacKeysV2 {
    RemoteOpsAuthorityKeyV2::from_canonical_ascii_hex(b"11111111111111111111111111111111")
        .expect("authority")
        .derive_mac_keys()
}

fn target_id() -> CanonicalIdentifierV2 {
    CanonicalIdentifierV2::new("target-aarch64-01").expect("target")
}

fn binding() -> RemoteOpsChannelBindingV2 {
    binding_variant(usize::MAX)
}

fn binding_variant(field: usize) -> RemoteOpsChannelBindingV2 {
    RemoteOpsChannelBindingV2::new(
        RunIdV2::new(bytes32(if field == 0 { 0x91 } else { 0x11 })).expect("run"),
        GuestBootIdV2::new(bytes32(if field == 1 { 0x92 } else { 0x12 })).expect("boot"),
        QemuProcessIdentityV2::new(bytes32(if field == 2 { 0x93 } else { 0x13 })).expect("qemu"),
        ChannelInstanceIdV2::new(bytes32(if field == 3 { 0x94 } else { 0x14 })).expect("channel"),
        HostEndpointIdentityV2::new(bytes32(if field == 4 { 0x95 } else { 0x15 }))
            .expect("endpoint"),
        GuestPortInstanceV2::new(bytes32(if field == 5 { 0x96 } else { 0x16 })).expect("port"),
        AuthorityGenerationV2::new(if field == 6 { 107 } else { 7 }).expect("authority gen"),
        DiagnosticsFullPidV2::new(if field == 7 { 2009 } else { 1009 }).expect("pid"),
        DiagnosticsRootGenerationV2::new(if field == 8 { 108 } else { 8 }).expect("root gen"),
        DiagnosticsServiceGenerationV2::new(if field == 9 { 109 } else { 9 }).expect("service gen"),
        DiagnosticsAuthorityProjectionReceiptDigestV2::new(bytes32(if field == 10 {
            0x9a
        } else {
            0x1a
        }))
        .expect("projection"),
    )
}

fn binding_invalidation_reasons() -> [RemoteOpsChannelInvalidationReasonV2; 11] {
    [
        RemoteOpsChannelInvalidationReasonV2::WrongRunId,
        RemoteOpsChannelInvalidationReasonV2::WrongGuestBootId,
        RemoteOpsChannelInvalidationReasonV2::WrongQemuProcessIdentity,
        RemoteOpsChannelInvalidationReasonV2::WrongChannelInstance,
        RemoteOpsChannelInvalidationReasonV2::WrongHostEndpointIdentity,
        RemoteOpsChannelInvalidationReasonV2::WrongGuestPortInstance,
        RemoteOpsChannelInvalidationReasonV2::WrongAuthorityGeneration,
        RemoteOpsChannelInvalidationReasonV2::WrongDiagnosticsFullPid,
        RemoteOpsChannelInvalidationReasonV2::WrongDiagnosticsRootGeneration,
        RemoteOpsChannelInvalidationReasonV2::WrongDiagnosticsServiceGeneration,
        RemoteOpsChannelInvalidationReasonV2::WrongAuthorityProjectionReceipt,
    ]
}

fn descriptor_unsigned(binding: RemoteOpsChannelBindingV2) -> RemoteOpsChannelDescriptorUnsignedV2 {
    RemoteOpsChannelDescriptorUnsignedV2 {
        selected_target_id: target_id(),
        selected_target_generation: TargetGenerationV2::new(4).expect("target generation"),
        execution_domain_identity: ExecutionDomainIdentityV2::new(bytes32(0x31)).expect("domain"),
        execution_domain_activation_receipt_digest: ExecutionDomainActivationReceiptDigestV2::new(
            bytes32(0x32),
        )
        .expect("activation receipt"),
        binding,
        created_mono_ns: 1_000,
        expires_mono_ns: 2_000,
    }
}

fn signed_descriptor(keys: &RemoteOpsMacKeysV2) -> SignedChannelDescriptorV2 {
    descriptor_unsigned(binding())
        .sign(keys.descriptor())
        .expect("descriptor")
}

fn verified_descriptor(keys: &RemoteOpsMacKeysV2) -> VerifiedChannelDescriptorV2 {
    let signed = signed_descriptor(keys);
    VerifiedChannelDescriptorV2::decode_and_verify(
        &signed.encode().expect("descriptor wire"),
        keys.descriptor(),
        descriptor_expectation(binding()),
    )
    .expect("verified descriptor")
}

fn descriptor_expectation(
    binding: RemoteOpsChannelBindingV2,
) -> ChannelDescriptorExpectationV2<'static> {
    static TARGET: &[u8] = b"target-aarch64-01";
    // The expectation only lives for the call in tests; leaking this tiny
    // identifier avoids a helper-local reference while keeping production API
    // unchanged.
    let target = alloc::boxed::Box::leak(alloc::boxed::Box::new(
        CanonicalIdentifierV2::from_bytes(TARGET).expect("target"),
    ));
    ChannelDescriptorExpectationV2 {
        selected_target_id: target,
        selected_target_generation: TargetGenerationV2::new(4).expect("target generation"),
        execution_domain_identity: ExecutionDomainIdentityV2::new(bytes32(0x31)).expect("domain"),
        execution_domain_activation_receipt_digest: ExecutionDomainActivationReceiptDigestV2::new(
            bytes32(0x32),
        )
        .expect("activation receipt"),
        binding,
        now_mono_ns: 1_500,
    }
}

fn bound_pair() -> (SessionBoundV2, SessionBoundV2) {
    let keys = keys();
    let descriptor = verified_descriptor(&keys);
    let (hello, host_wait) = begin_host_bind(
        &descriptor,
        NonceV2::new(bytes32(0x41)).expect("client nonce"),
    )
    .expect("host bind");
    let (challenge, guest_wait) = accept_client_bind_hello(
        &descriptor,
        &hello.encode().expect("hello wire"),
        77,
        NonceV2::new(bytes32(0x42)).expect("server nonce"),
        &keys,
    )
    .expect("guest challenge");
    let challenge_wire = challenge.encode().expect("challenge wire");
    let (proof, host_pending) = host_wait
        .verify_challenge(&challenge_wire, &keys)
        .expect("host verifies challenge");
    let (ack, guest_bound) = guest_wait
        .verify_client_proof(&proof.encode().expect("proof wire"), &keys)
        .expect("guest verifies proof");
    let host_bound = host_pending
        .verify_session_bind_ack(&ack.encode().expect("bind ack wire"), &keys)
        .expect("host verifies bind ack");
    (host_bound, guest_bound)
}

fn session_pair() -> (AuthenticatedSessionV2, AuthenticatedSessionV2) {
    let (host, guest) = bound_pair();
    (
        host.into_authenticated_session().expect("host session"),
        guest.into_authenticated_session().expect("guest session"),
    )
}

fn invalidated<T>(result: SessionAdmissionResultV2<T>) -> SessionInvalidationReceiptV2 {
    match result {
        Err(SessionAdmissionErrorV2::Invalidated(receipt)) => receipt,
        Err(SessionAdmissionErrorV2::UnauthenticatedDrop(_)) => {
            panic!("expected authenticated invalidation")
        }
        Ok(_) => panic!("negative corpus must fail"),
    }
}

fn unauthenticated<T>(result: SessionAdmissionResultV2<T>) -> UnauthenticatedDropV2 {
    match result {
        Err(SessionAdmissionErrorV2::UnauthenticatedDrop(drop)) => drop,
        Err(SessionAdmissionErrorV2::Invalidated(receipt)) => {
            panic!(
                "unexpected authenticated invalidation: {:?}",
                receipt.reason()
            )
        }
        Ok(_) => panic!("unauthenticated input must not be admitted"),
    }
}

fn protocol_reason<T>(result: ProtocolResultV2<T>) -> RemoteOpsChannelInvalidationReasonV2 {
    match result {
        Ok(_) => panic!("negative corpus must fail"),
        Err(error) => error.reason,
    }
}

fn wire_auth_reason<T>(
    result: Result<T, WireAuthenticationErrorV2>,
) -> RemoteOpsChannelInvalidationReasonV2 {
    match result {
        Ok(_) => panic!("negative corpus must fail"),
        Err(WireAuthenticationErrorV2::Unauthenticated(reason))
        | Err(WireAuthenticationErrorV2::Authenticated(reason)) => reason,
    }
}

fn fresh_transaction(admission: AuthenticatedRequestAdmissionV2) -> RequestTransactionHandleV2 {
    match admission {
        AuthenticatedRequestAdmissionV2::Fresh(transaction) => transaction,
        AuthenticatedRequestAdmissionV2::ExactDuplicate(_) => panic!("expected fresh request"),
    }
}

fn fresh_response(admission: AuthenticatedResponseAdmissionV2) -> FreshAuthenticatedResponseV2 {
    match admission {
        AuthenticatedResponseAdmissionV2::Fresh(response) => response,
        AuthenticatedResponseAdmissionV2::ExactDuplicate(_) => panic!("expected fresh response"),
    }
}

#[test]
fn frozen_security_floor_is_byte_exact_and_v2_is_non_acceptance() {
    assert_eq!(
        RemoteOpsSecurityFloorReportV1::canonical().canonical_json_bytes(),
        br#"{"schema":"kagiroi.remoteops.security_floor.v1","role":"security_floor","status":"blocked","blocking_reason":"remoteops_authenticated_transport_not_active","migration_disabled":true,"attempted":false,"network_write_attempted":false,"mutation_allowed":false,"source_identity_verified":false,"system_truth_eligible":false,"acceptance_eligible":false,"release_proof":false}"#
    );
    assert!(!ACCEPTANCE_ELIGIBLE);
    assert!(!RELEASE_PROOF);
}

#[test]
fn authority_encoding_is_single_canonical_secret_form() {
    assert_eq!(
        protocol_reason(RemoteOpsAuthorityKeyV2::from_canonical_ascii_hex(
            b"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
        )),
        RemoteOpsChannelInvalidationReasonV2::NonCanonicalAuthorityEncoding
    );
    assert_eq!(
        protocol_reason(RemoteOpsAuthorityKeyV2::from_canonical_ascii_hex(
            b"00000000000000000000000000000000"
        )),
        RemoteOpsChannelInvalidationReasonV2::ZeroAuthority
    );
    assert_eq!(
        protocol_reason(RemoteOpsAuthorityKeyV2::from_canonical_ascii_hex(b"short")),
        RemoteOpsChannelInvalidationReasonV2::InvalidAuthorityEncoding
    );
}

#[test]
fn descriptor_round_trip_binds_target_domain_expiry_and_mac() {
    let keys = keys();
    let signed = signed_descriptor(&keys);
    let wire = signed.encode().expect("descriptor wire");
    assert_eq!(&wire[..8], b"RCD2\0\x02\0\0");
    let verified = VerifiedChannelDescriptorV2::decode_and_verify(
        &wire,
        keys.descriptor(),
        descriptor_expectation(binding()),
    )
    .expect("descriptor verified");
    assert_eq!(verified.metadata(), signed.metadata());
    assert_eq!(
        verified.digest().expect("verified digest"),
        signed.digest().expect("signed digest")
    );

    let mut wrong_target = descriptor_expectation(binding());
    wrong_target.selected_target_id = alloc::boxed::Box::leak(alloc::boxed::Box::new(
        CanonicalIdentifierV2::new("target-other").expect("target"),
    ));
    assert_eq!(
        protocol_reason(VerifiedChannelDescriptorV2::decode_and_verify(
            &wire,
            keys.descriptor(),
            wrong_target,
        )),
        RemoteOpsChannelInvalidationReasonV2::WrongTarget
    );

    let mut wrong_generation = descriptor_expectation(binding());
    wrong_generation.selected_target_generation = TargetGenerationV2::new(5).expect("generation");
    assert_eq!(
        protocol_reason(VerifiedChannelDescriptorV2::decode_and_verify(
            &wire,
            keys.descriptor(),
            wrong_generation,
        )),
        RemoteOpsChannelInvalidationReasonV2::WrongTargetGeneration
    );

    let mut wrong_domain = descriptor_expectation(binding());
    wrong_domain.execution_domain_identity =
        ExecutionDomainIdentityV2::new(bytes32(0x71)).expect("domain");
    assert_eq!(
        protocol_reason(VerifiedChannelDescriptorV2::decode_and_verify(
            &wire,
            keys.descriptor(),
            wrong_domain,
        )),
        RemoteOpsChannelInvalidationReasonV2::WrongExecutionDomain
    );

    let mut wrong_receipt = descriptor_expectation(binding());
    wrong_receipt.execution_domain_activation_receipt_digest =
        ExecutionDomainActivationReceiptDigestV2::new(bytes32(0x72)).expect("receipt");
    assert_eq!(
        protocol_reason(VerifiedChannelDescriptorV2::decode_and_verify(
            &wire,
            keys.descriptor(),
            wrong_receipt,
        )),
        RemoteOpsChannelInvalidationReasonV2::WrongExecutionDomainActivationReceipt
    );

    let mut expired = descriptor_expectation(binding());
    expired.now_mono_ns = 2_000;
    assert_eq!(
        protocol_reason(VerifiedChannelDescriptorV2::decode_and_verify(
            &wire,
            keys.descriptor(),
            expired,
        )),
        RemoteOpsChannelInvalidationReasonV2::DescriptorExpired
    );

    let mut bad_mac = wire.clone();
    *bad_mac.last_mut().expect("mac") ^= 1;
    assert_eq!(
        protocol_reason(VerifiedChannelDescriptorV2::decode_and_verify(
            &bad_mac,
            keys.descriptor(),
            descriptor_expectation(binding()),
        )),
        RemoteOpsChannelInvalidationReasonV2::DescriptorMacMismatch
    );
}

#[test]
fn descriptor_rejects_each_of_the_exact_eleven_binding_mutations() {
    let expected_reasons = binding_invalidation_reasons();
    let keys = keys();
    let wire = signed_descriptor(&keys).encode().expect("descriptor wire");
    for (field, expected_reason) in expected_reasons.into_iter().enumerate() {
        let reason = protocol_reason(VerifiedChannelDescriptorV2::decode_and_verify(
            &wire,
            keys.descriptor(),
            descriptor_expectation(binding_variant(field)),
        ));
        assert_eq!(reason, expected_reason, "binding field {field}");
    }
}

#[test]
fn mutual_bind_is_required_and_binds_both_nonces() {
    let keys = keys();
    let descriptor = verified_descriptor(&keys);
    let (hello, host_wait) = begin_host_bind(
        &descriptor,
        NonceV2::new(bytes32(0x41)).expect("client nonce"),
    )
    .expect("host bind");
    let (challenge, guest_wait) = accept_client_bind_hello(
        &descriptor,
        &hello.encode().expect("hello"),
        77,
        NonceV2::new(bytes32(0x42)).expect("server nonce"),
        &keys,
    )
    .expect("challenge");
    let challenge_wire = challenge.encode().expect("challenge wire");
    let (proof, host_pending) = host_wait
        .verify_challenge(&challenge_wire, &keys)
        .expect("challenge verified");
    let (ack, guest_bound) = guest_wait
        .verify_client_proof(&proof.encode().expect("proof"), &keys)
        .expect("proof verified");
    let host_bound = host_pending
        .verify_session_bind_ack(&ack.encode().expect("bind ack"), &keys)
        .expect("bind ack verified");
    assert_eq!(host_bound.context, guest_bound.context);
    assert!(constant_time_equal(
        &host_bound.request_key.0,
        &guest_bound.request_key.0
    ));
    assert!(constant_time_equal(
        &host_bound.response_key.0,
        &guest_bound.response_key.0
    ));
    assert!(constant_time_equal(
        &host_bound.terminal_ack_key.0,
        &guest_bound.terminal_ack_key.0
    ));
}

#[test]
fn challenge_and_proof_negative_corpus_is_fail_closed() {
    let keys = keys();
    let descriptor = verified_descriptor(&keys);
    let (hello, host_wait) = begin_host_bind(
        &descriptor,
        NonceV2::new(bytes32(0x41)).expect("client nonce"),
    )
    .expect("host bind");
    let (challenge, guest_wait) = accept_client_bind_hello(
        &descriptor,
        &hello.encode().expect("hello"),
        77,
        NonceV2::new(bytes32(0x42)).expect("server nonce"),
        &keys,
    )
    .expect("challenge");
    let mut challenge_wire = challenge.encode().expect("challenge wire");
    *challenge_wire.last_mut().expect("mac") ^= 1;
    assert_eq!(
        protocol_reason(host_wait.verify_challenge(&challenge_wire, &keys)),
        RemoteOpsChannelInvalidationReasonV2::ChallengeMacMismatch
    );
    assert_eq!(
        guest_wait.reject_missing_proof().reason,
        RemoteOpsChannelInvalidationReasonV2::MissingClientProof
    );

    let (hello, host_wait) = begin_host_bind(
        &descriptor,
        NonceV2::new(bytes32(0x51)).expect("client nonce"),
    )
    .expect("host bind");
    let (challenge, guest_wait) = accept_client_bind_hello(
        &descriptor,
        &hello.encode().expect("hello"),
        88,
        NonceV2::new(bytes32(0x52)).expect("server nonce"),
        &keys,
    )
    .expect("challenge");
    let (proof, host_pending) = host_wait
        .verify_challenge(&challenge.encode().expect("challenge"), &keys)
        .expect("verify challenge");
    let mut proof_wire = proof.encode().expect("proof wire");
    *proof_wire.last_mut().expect("mac") ^= 1;
    assert_eq!(
        protocol_reason(guest_wait.verify_client_proof(&proof_wire, &keys)),
        RemoteOpsChannelInvalidationReasonV2::ProofMacMismatch
    );
    assert_eq!(
        host_pending.reject_missing_ack().reason,
        RemoteOpsChannelInvalidationReasonV2::MissingSessionBindAck
    );

    let (hello, host_wait) = begin_host_bind(
        &descriptor,
        NonceV2::new(bytes32(0x61)).expect("client nonce"),
    )
    .expect("host bind");
    let (challenge, guest_wait) = accept_client_bind_hello(
        &descriptor,
        &hello.encode().expect("hello"),
        99,
        NonceV2::new(bytes32(0x62)).expect("server nonce"),
        &keys,
    )
    .expect("challenge");
    let (proof, host_pending) = host_wait
        .verify_challenge(&challenge.encode().expect("challenge"), &keys)
        .expect("challenge verified");
    let (ack, guest_bound) = guest_wait
        .verify_client_proof(&proof.encode().expect("proof"), &keys)
        .expect("proof verified");
    let mut ack_wire = ack.encode().expect("bind ack wire");
    *ack_wire.last_mut().expect("ack mac") ^= 1;
    assert_eq!(
        protocol_reason(host_pending.verify_session_bind_ack(&ack_wire, &keys)),
        RemoteOpsChannelInvalidationReasonV2::BindAckMacMismatch
    );
    drop(guest_bound);
}

#[test]
fn mutually_authenticated_bind_rejects_valid_mac_nonce_substitution() {
    let keys = keys();
    let descriptor = verified_descriptor(&keys);
    let (_, host_wait) = begin_host_bind(
        &descriptor,
        NonceV2::new(bytes32(0x41)).expect("client nonce"),
    )
    .expect("host bind");
    let wrong_challenge = ServerBindChallengeV2::sign(
        ServerBindChallengeUnsignedV2 {
            context: SessionContextV2 {
                descriptor_digest: descriptor.digest().expect("descriptor digest"),
                binding: binding(),
                session_id: 77,
                client_nonce: NonceV2::new(bytes32(0x99)).expect("wrong client nonce"),
                server_nonce: NonceV2::new(bytes32(0x42)).expect("server nonce"),
            },
        },
        &keys.challenge,
    )
    .expect("signed challenge")
    .encode()
    .expect("challenge wire");
    assert_eq!(
        protocol_reason(host_wait.verify_challenge(&wrong_challenge, &keys)),
        RemoteOpsChannelInvalidationReasonV2::WrongClientNonce
    );

    let (hello, host_wait) = begin_host_bind(
        &descriptor,
        NonceV2::new(bytes32(0x51)).expect("client nonce"),
    )
    .expect("host bind");
    let (challenge, guest_wait) = accept_client_bind_hello(
        &descriptor,
        &hello.encode().expect("hello"),
        88,
        NonceV2::new(bytes32(0x52)).expect("server nonce"),
        &keys,
    )
    .expect("challenge");
    let challenge_wire = challenge.encode().expect("challenge wire");
    let mut wrong_context = guest_wait.context;
    wrong_context.server_nonce = NonceV2::new(bytes32(0x98)).expect("wrong server nonce");
    let wrong_proof = ClientBindProofV2::sign(
        ClientBindProofUnsignedV2 {
            context: wrong_context,
            challenge_wire_digest: sha256(&challenge_wire),
        },
        &keys.proof,
    )
    .expect("signed proof")
    .encode()
    .expect("proof wire");
    assert_eq!(
        protocol_reason(guest_wait.verify_client_proof(&wrong_proof, &keys)),
        RemoteOpsChannelInvalidationReasonV2::WrongServerNonce
    );
    drop(host_wait);
}

#[test]
fn control_frame_max_plus_one_partial_close_and_stable_invalidation() {
    let at_max = vec![0x5a; MAX_CONTROL_FRAME_BYTES];
    let frame = encode_control_frame(&at_max).expect("max frame");
    assert_eq!(frame.len(), MAX_CONTROL_FRAME_BYTES + 4);
    assert_eq!(
        protocol_reason(encode_control_frame(&vec![0; MAX_CONTROL_FRAME_BYTES + 1])),
        RemoteOpsChannelInvalidationReasonV2::LengthOverflow
    );

    let oversized_prefix = ((MAX_CONTROL_FRAME_BYTES + 1) as u32).to_be_bytes();
    let mut decoder = ControlFrameDecoderV2::new();
    let first = protocol_reason(decoder.ingest(&oversized_prefix));
    let second = protocol_reason(decoder.ingest(b"ignored"));
    assert_eq!(first, RemoteOpsChannelInvalidationReasonV2::LengthOverflow);
    assert_eq!(second, first);

    let small = encode_control_frame(b"abcdef").expect("small frame");
    for cut in 1..small.len() {
        let mut decoder = ControlFrameDecoderV2::new();
        decoder.ingest(&small[..cut]).expect("partial ingest");
        assert_eq!(
            protocol_reason(decoder.finish()),
            RemoteOpsChannelInvalidationReasonV2::HalfCloseBeforeFrame,
            "cut={cut}"
        );
    }

    let mut pending = ControlFrameDecoderV2::new();
    pending.ingest(&small).expect("ready");
    assert_eq!(
        protocol_reason(pending.ingest(b"next")),
        RemoteOpsChannelInvalidationReasonV2::FramePending
    );
}

#[test]
fn authenticated_terminal_round_trip_and_exact_duplicate_reuses_stored_bytes() {
    let (mut host, mut guest) = session_pair();
    let request = host
        .create_request(9, MethodClassV2::Query, br#"{"op":"status"}"#)
        .expect("request");
    let transaction = fresh_transaction(
        guest
            .admit_request_wire(request.wire())
            .expect("guest authenticates request"),
    );
    assert_eq!(transaction.request().request_id(), 9);
    let committed = guest
        .commit_terminal_response(
            transaction,
            ResponseDispositionV2::Complete,
            br#"{"ok":true}"#,
        )
        .expect("response committed");
    assert_eq!(
        guest.state(),
        AuthenticatedSessionStateV2::ResponseMacCommitted
    );
    let terminal_wire = {
        let view = guest
            .committed_response_wire(&committed)
            .expect("committed bytes");
        Vec::from(view.wire())
    };
    let enqueued = guest
        .mark_response_enqueued(committed)
        .expect("response enqueued");
    let response = fresh_response(
        host.admit_response_wire(&terminal_wire, &request)
            .expect("host authenticates response"),
    );
    assert_eq!(response.response().payload(), br#"{"ok":true}"#);
    let committed_ack = host
        .ack_received_terminal(response)
        .expect("host terminal ack");
    assert_eq!(host.state(), AuthenticatedSessionStateV2::ResponseEnqueued);
    let ack_wire = Vec::from(committed_ack.ack_wire());
    let received_ack = host
        .mark_terminal_ack_enqueued(committed_ack)
        .expect("host terminal ack enqueued");
    let acked = guest
        .admit_terminal_ack_wire(enqueued, &ack_wire)
        .expect("terminal ack authenticated");
    guest
        .close_sent_terminal(acked, TerminalCloseDispositionV2::RetainedUnderCustody)
        .expect("terminal retained");
    assert_eq!(
        guest.state(),
        AuthenticatedSessionStateV2::RetainedUnderCustody
    );
    host.close_received_terminal(
        received_ack,
        TerminalCloseDispositionV2::RetainedUnderCustody,
    )
    .expect("host retained");
    let retained = host
        .retained_terminal_response_wire()
        .expect("host retains exact terminal wire");
    assert_eq!(retained.wire(), terminal_wire);
    assert_eq!(retained.wire_digest(), sha256(&terminal_wire));

    let replay = match guest
        .admit_request_wire(request.wire())
        .expect("exact duplicate admitted")
    {
        AuthenticatedRequestAdmissionV2::ExactDuplicate(
            DuplicateRequestResolutionV2::Committed(handle),
        ) => handle,
        _ => panic!("duplicate must resolve to committed terminal"),
    };
    let replay_wire = guest
        .replayed_response_wire(&replay)
        .expect("replayed exact bytes");
    assert_eq!(replay_wire.wire(), terminal_wire);
    assert_eq!(replay_wire.wire_digest(), sha256(&terminal_wire));
}

#[test]
fn request_wrong_run_boot_digest_and_mac_have_correct_auth_boundary() {
    for (field, expected) in [
        (0, RemoteOpsChannelInvalidationReasonV2::WrongRunId),
        (1, RemoteOpsChannelInvalidationReasonV2::WrongGuestBootId),
    ] {
        let (_, guest_bound) = bound_pair();
        let mut context = guest_bound.context;
        context.binding = binding_variant(field);
        let request = RemoteOpsAuthenticatedRequestV2::new_signed(
            context,
            1,
            9,
            MethodClassV2::Query,
            b"payload",
            &guest_bound.request_key,
        )
        .expect("signed wrong binding");
        let wire = request.encode().expect("wire");
        let mut guest = guest_bound
            .into_authenticated_session()
            .expect("guest session");
        assert_eq!(
            invalidated(guest.admit_request_wire(&wire)).reason(),
            expected
        );
    }

    let (_, guest_bound) = bound_pair();
    let mut header = encode_request_header_fields(
        guest_bound.context,
        1,
        9,
        MethodClassV2::Query as u16,
        7,
        ComputedWireDigestV2(bytes32(0x99)),
    )
    .expect("header");
    let payload = b"payload";
    let mac = compute_mac_chunks(
        &guest_bound.request_key.0,
        REQUEST_MAC_DOMAIN,
        &[header.as_slice(), payload],
    );
    header.bytes(&mac).expect("mac");
    header.bytes(payload).expect("payload");
    let mut guest = guest_bound
        .into_authenticated_session()
        .expect("guest session");
    assert_eq!(
        invalidated(guest.admit_request_wire(&header.finish())).reason(),
        RemoteOpsChannelInvalidationReasonV2::PayloadDigestMismatch
    );

    let (mut host, mut guest) = session_pair();
    let request = host
        .create_request(9, MethodClassV2::Query, b"payload")
        .expect("request");
    let mut bad_mac = Vec::from(request.wire());
    let payload_len = b"payload".len();
    let mac_offset = bad_mac.len() - payload_len - 32;
    bad_mac[mac_offset] ^= 1;
    let outward = unauthenticated(guest.admit_request_wire(&bad_mac));
    let truncated = unauthenticated(guest.admit_request_wire(&request.wire()[..8]));
    assert_eq!(outward, truncated);
    assert_eq!(core::mem::size_of::<UnauthenticatedDropV2>(), 0);
    let evidence = guest.take_local_preauth_evidence().expect("local evidence");
    assert!(!evidence.acceptance_eligible());
    assert!(!evidence.release_proof());
    assert_eq!(guest.state(), AuthenticatedSessionStateV2::Active);
}

#[test]
fn replay_gap_duplicate_difference_and_inflight_duplicate_are_bounded() {
    let (host_bound, guest_bound) = bound_pair();
    let gap = RemoteOpsAuthenticatedRequestV2::new_signed(
        host_bound.context,
        2,
        9,
        MethodClassV2::Query,
        b"gap",
        &host_bound.request_key,
    )
    .expect("gap request")
    .encode()
    .expect("gap wire");
    let mut guest = guest_bound
        .into_authenticated_session()
        .expect("guest session");
    assert_eq!(
        invalidated(guest.admit_request_wire(&gap)).reason(),
        RemoteOpsChannelInvalidationReasonV2::SequenceGap
    );

    let (host_bound, guest_bound) = bound_pair();
    let first = RemoteOpsAuthenticatedRequestV2::new_signed(
        host_bound.context,
        1,
        9,
        MethodClassV2::Query,
        b"first",
        &host_bound.request_key,
    )
    .expect("first")
    .encode()
    .expect("first wire");
    let conflicting = RemoteOpsAuthenticatedRequestV2::new_signed(
        host_bound.context,
        1,
        9,
        MethodClassV2::Query,
        b"different",
        &host_bound.request_key,
    )
    .expect("conflicting")
    .encode()
    .expect("conflicting wire");
    let mut guest = guest_bound
        .into_authenticated_session()
        .expect("guest session");
    let transaction = fresh_transaction(guest.admit_request_wire(&first).expect("first admitted"));
    let duplicate_wait = match guest
        .admit_request_wire(&first)
        .expect("duplicate admitted")
    {
        AuthenticatedRequestAdmissionV2::ExactDuplicate(
            DuplicateRequestResolutionV2::InFlight(wait),
        ) => wait,
        _ => panic!("duplicate must wait for exact result"),
    };
    assert_eq!(
        invalidated(guest.admit_request_wire(&conflicting)).reason(),
        RemoteOpsChannelInvalidationReasonV2::DuplicateDigestMismatch
    );
    drop(transaction);
    drop(duplicate_wait);

    let mut ledger = DirectionalReplayLedgerV2::new(1).expect("ledger");
    ledger.commit_fresh(1, sha256(b"one"), false);
    assert_eq!(
        protocol_reason(ledger.classify(1, sha256(b"one"), true)),
        RemoteOpsChannelInvalidationReasonV2::ContradictoryTerminal
    );
}

#[test]
fn aggregate_and_request_limits_reject_before_replay_or_counter_mutation() {
    let (host_bound, guest_bound) = bound_pair();
    let request = RemoteOpsAuthenticatedRequestV2::new_signed(
        host_bound.context,
        1,
        9,
        MethodClassV2::Query,
        b"request larger than one byte",
        &host_bound.request_key,
    )
    .expect("request")
    .encode()
    .expect("wire");
    let mut guest = AuthenticatedSessionV2::from_bound_with_limits(guest_bound, 1, 1, 1)
        .expect("small session");
    assert_eq!(
        invalidated(guest.admit_request_wire(&request)).reason(),
        RemoteOpsChannelInvalidationReasonV2::InFlightByteLimit
    );
    assert_eq!(guest.request_replay.entries.len(), 0);
    assert_eq!(guest.request_results.len(), 0);
    assert_eq!(guest.aggregate_bytes, 0);
    assert_eq!(guest.in_flight_requests, 0);

    let (host_bound, guest_bound) = bound_pair();
    let first = RemoteOpsAuthenticatedRequestV2::new_signed(
        host_bound.context,
        1,
        9,
        MethodClassV2::Query,
        b"one",
        &host_bound.request_key,
    )
    .expect("first")
    .encode()
    .expect("first wire");
    let second = RemoteOpsAuthenticatedRequestV2::new_signed(
        host_bound.context,
        2,
        10,
        MethodClassV2::Query,
        b"two",
        &host_bound.request_key,
    )
    .expect("second")
    .encode()
    .expect("second wire");
    let mut guest = guest_bound
        .into_authenticated_session()
        .expect("guest session");
    let first_transaction =
        fresh_transaction(guest.admit_request_wire(&first).expect("first admitted"));
    let ledger_len = guest.request_replay.entries.len();
    let result_len = guest.request_results.len();
    let aggregate = guest.aggregate_bytes;
    assert_eq!(
        invalidated(guest.admit_request_wire(&second)).reason(),
        RemoteOpsChannelInvalidationReasonV2::InFlightRequestLimit
    );
    assert_eq!(guest.request_replay.entries.len(), ledger_len);
    assert_eq!(guest.request_results.len(), result_len);
    assert_eq!(guest.aggregate_bytes, aggregate);
    drop(first_transaction);

    let (host_bound, guest_bound) = bound_pair();
    let request = RemoteOpsAuthenticatedRequestV2::new_signed(
        host_bound.context,
        1,
        11,
        MethodClassV2::Query,
        b"overflow",
        &host_bound.request_key,
    )
    .expect("overflow request")
    .encode()
    .expect("overflow wire");
    let mut guest = guest_bound
        .into_authenticated_session()
        .expect("guest session");
    guest.in_flight_requests = usize::MAX;
    guest.max_in_flight_requests = usize::MAX;
    assert_eq!(
        invalidated(guest.admit_request_wire(&request)).reason(),
        RemoteOpsChannelInvalidationReasonV2::InFlightRequestLimit
    );
    assert_eq!(guest.request_replay.entries.len(), 0);
    assert_eq!(guest.request_results.len(), 0);
    assert_eq!(guest.aggregate_bytes, 0);
    assert_eq!(guest.in_flight_requests, usize::MAX);
}

#[test]
fn custody_drop_foreign_session_and_stable_invalidation_are_terminal() {
    let (mut host, mut guest) = session_pair();
    let request = host
        .create_request(9, MethodClassV2::Query, b"request")
        .expect("request");
    let transaction = fresh_transaction(guest.admit_request_wire(request.wire()).expect("fresh"));
    drop(transaction);
    let first = match guest.state() {
        AuthenticatedSessionStateV2::Invalidated(receipt) => receipt,
        state => panic!("dispatch drop must invalidate, got {state:?}"),
    };
    assert_eq!(
        first.reason(),
        RemoteOpsChannelInvalidationReasonV2::DispatchCustodyLost
    );
    let second = invalidated(guest.admit_request_wire(request.wire()));
    assert_eq!(second, first);

    let (mut host_a, mut guest_a) = session_pair();
    let (_, mut guest_b) = session_pair();
    let request_a = host_a
        .create_request(11, MethodClassV2::Query, b"foreign")
        .expect("request");
    let transaction_a =
        fresh_transaction(guest_a.admit_request_wire(request_a.wire()).expect("fresh"));
    assert_eq!(
        invalidated(guest_b.commit_terminal_response(
            transaction_a,
            ResponseDispositionV2::Complete,
            b"forbidden",
        ))
        .reason(),
        RemoteOpsChannelInvalidationReasonV2::ForeignSessionCustody
    );

    let (mut host, mut guest) = session_pair();
    let request = host
        .create_request(12, MethodClassV2::Query, b"result custody")
        .expect("request");
    let transaction = fresh_transaction(guest.admit_request_wire(request.wire()).expect("fresh"));
    let committed = guest
        .commit_terminal_response(transaction, ResponseDispositionV2::Complete, b"terminal")
        .expect("committed");
    drop(committed);
    let receipt = match guest.state() {
        AuthenticatedSessionStateV2::Invalidated(receipt) => receipt,
        state => panic!("result drop must invalidate, got {state:?}"),
    };
    assert_eq!(
        receipt.reason(),
        RemoteOpsChannelInvalidationReasonV2::ResultCustodyLost
    );

    let (mut host, mut guest) = session_pair();
    let request = host
        .create_request(13, MethodClassV2::Query, b"progress send custody")
        .expect("request");
    let transaction = fresh_transaction(guest.admit_request_wire(request.wire()).expect("fresh"));
    let progress = guest
        .commit_progress_response(&transaction, b"progress")
        .expect("progress committed");
    drop(progress);
    let receipt = match guest.state() {
        AuthenticatedSessionStateV2::Invalidated(receipt) => receipt,
        state => panic!("unsent progress drop must invalidate, got {state:?}"),
    };
    assert_eq!(
        receipt.reason(),
        RemoteOpsChannelInvalidationReasonV2::ResultCustodyLost
    );
    drop(transaction);

    let (mut host, _) = session_pair();
    let request = host
        .create_request(14, MethodClassV2::Query, b"progress receive custody")
        .expect("request");
    let progress = RemoteOpsAuthenticatedResponseV2::new_signed(
        host.context,
        1,
        request.expectation.request_id,
        request.expectation.request_wire_digest,
        ResponseDispositionV2::Progress,
        b"progress",
        &host.response_key,
    )
    .expect("progress")
    .encode()
    .expect("progress wire");
    let response = fresh_response(
        host.admit_response_wire(&progress, &request)
            .expect("progress admitted"),
    );
    drop(response);
    let receipt = match host.state() {
        AuthenticatedSessionStateV2::Invalidated(receipt) => receipt,
        state => panic!("progress drop must invalidate, got {state:?}"),
    };
    assert_eq!(
        receipt.reason(),
        RemoteOpsChannelInvalidationReasonV2::ResultCustodyLost
    );
}

#[test]
fn terminal_then_terminal_and_progress_after_terminal_invalidate() {
    for (next_disposition, expected) in [
        (
            ResponseDispositionV2::Complete,
            RemoteOpsChannelInvalidationReasonV2::TerminalAfterTerminal,
        ),
        (
            ResponseDispositionV2::Progress,
            RemoteOpsChannelInvalidationReasonV2::ProgressAfterTerminal,
        ),
    ] {
        let (mut host, _) = session_pair();
        let request = host
            .create_request(9, MethodClassV2::Query, b"request")
            .expect("request");
        let terminal = RemoteOpsAuthenticatedResponseV2::new_signed(
            host.context,
            1,
            request.expectation.request_id,
            request.expectation.request_wire_digest,
            ResponseDispositionV2::Complete,
            b"terminal",
            &host.response_key,
        )
        .expect("terminal")
        .encode()
        .expect("terminal wire");
        let held_terminal = fresh_response(
            host.admit_response_wire(&terminal, &request)
                .expect("terminal admitted"),
        );
        let next = RemoteOpsAuthenticatedResponseV2::new_signed(
            host.context,
            2,
            request.expectation.request_id,
            request.expectation.request_wire_digest,
            next_disposition,
            b"forbidden",
            &host.response_key,
        )
        .expect("next")
        .encode()
        .expect("next wire");
        assert_eq!(
            invalidated(host.admit_response_wire(&next, &request)).reason(),
            expected
        );
        drop(held_terminal);
    }
}

#[test]
fn response_wrong_request_digest_is_authenticated_invalidation() {
    let (mut host, _) = session_pair();
    let request = host
        .create_request(9, MethodClassV2::Query, b"request")
        .expect("request");
    let wrong = RemoteOpsAuthenticatedResponseV2::new_signed(
        host.context,
        1,
        request.expectation.request_id,
        sha256(b"wrong request"),
        ResponseDispositionV2::Complete,
        b"terminal",
        &host.response_key,
    )
    .expect("wrong response")
    .encode()
    .expect("wrong response wire");
    assert_eq!(
        invalidated(host.admit_response_wire(&wrong, &request)).reason(),
        RemoteOpsChannelInvalidationReasonV2::WrongRequestDigest
    );
}

#[test]
fn request_and_response_decoders_reject_all_truncations_trailing_and_unknown_header() {
    let (mut host, mut guest) = session_pair();
    let request = host
        .create_request(9, MethodClassV2::Query, b"short")
        .expect("request");
    for cut in 0..request.wire().len() {
        let (_, mut isolated_guest) = session_pair();
        assert!(
            isolated_guest
                .admit_request_wire(&request.wire()[..cut])
                .is_err()
        );
    }
    let mut trailing = Vec::from(request.wire());
    trailing.push(0);
    assert!(guest.admit_request_wire(&trailing).is_err());

    for offset in [5usize, 7usize] {
        let (_, mut isolated_guest) = session_pair();
        let mut unknown = Vec::from(request.wire());
        unknown[offset] ^= 1;
        assert!(isolated_guest.admit_request_wire(&unknown).is_err());
    }

    let transaction = fresh_transaction(
        guest
            .admit_request_wire(request.wire())
            .expect("request admitted"),
    );
    let committed = guest
        .commit_terminal_response(transaction, ResponseDispositionV2::Complete, b"terminal")
        .expect("terminal");
    let response_wire = {
        let view = guest
            .committed_response_wire(&committed)
            .expect("terminal bytes");
        Vec::from(view.wire())
    };
    for cut in 0..response_wire.len() {
        let (mut isolated_host, _) = session_pair();
        let isolated_request = isolated_host
            .create_request(9, MethodClassV2::Query, b"short")
            .expect("isolated request");
        assert!(
            isolated_host
                .admit_response_wire(&response_wire[..cut], &isolated_request)
                .is_err()
        );
    }
    for (offset, reason) in [
        (5, RemoteOpsChannelInvalidationReasonV2::UnsupportedVersion),
        (7, RemoteOpsChannelInvalidationReasonV2::UnknownFlags),
    ] {
        let mut unknown = response_wire.clone();
        unknown[offset] ^= 1;
        assert_eq!(
            wire_auth_reason(RemoteOpsAuthenticatedResponseV2::decode_and_authenticate(
                &unknown,
                &host.response_key,
                &request.expectation,
            )),
            reason
        );
    }
    let mut trailing_response = response_wire;
    trailing_response.push(0);
    assert_eq!(
        wire_auth_reason(RemoteOpsAuthenticatedResponseV2::decode_and_authenticate(
            &trailing_response,
            &host.response_key,
            &request.expectation,
        )),
        RemoteOpsChannelInvalidationReasonV2::TrailingBytes
    );
    drop(committed);
}

#[test]
fn terminal_ack_is_required_mac_bound_and_cannot_be_self_asserted() {
    let (mut host, mut guest) = session_pair();
    let request = host
        .create_request(9, MethodClassV2::Query, b"request")
        .expect("request");
    let transaction = fresh_transaction(guest.admit_request_wire(request.wire()).expect("fresh"));
    let committed = guest
        .commit_terminal_response(transaction, ResponseDispositionV2::Complete, b"terminal")
        .expect("committed");
    let terminal_wire = {
        let view = guest
            .committed_response_wire(&committed)
            .expect("terminal wire");
        Vec::from(view.wire())
    };
    let enqueued = guest.mark_response_enqueued(committed).expect("enqueued");
    let response = fresh_response(
        host.admit_response_wire(&terminal_wire, &request)
            .expect("host response"),
    );
    let committed_ack = host
        .ack_received_terminal(response)
        .expect("host commits ack");
    let mut bad_ack = Vec::from(committed_ack.ack_wire());
    let received = host
        .mark_terminal_ack_enqueued(committed_ack)
        .expect("host enqueues ack");
    *bad_ack.last_mut().expect("ack mac") ^= 1;
    assert_eq!(
        invalidated(guest.admit_terminal_ack_wire(enqueued, &bad_ack)).reason(),
        RemoteOpsChannelInvalidationReasonV2::TerminalAckMacMismatch
    );
    drop(received);

    let (mut host, mut guest) = session_pair();
    let request = host
        .create_request(10, MethodClassV2::Query, b"request")
        .expect("request");
    let transaction = fresh_transaction(guest.admit_request_wire(request.wire()).expect("fresh"));
    let committed = guest
        .commit_terminal_response(transaction, ResponseDispositionV2::Complete, b"terminal")
        .expect("committed");
    let enqueued = guest.mark_response_enqueued(committed).expect("enqueued");
    drop(enqueued);
    let receipt = match guest.state() {
        AuthenticatedSessionStateV2::Invalidated(receipt) => receipt,
        state => panic!("missing terminal ack must not advance, got {state:?}"),
    };
    assert_eq!(
        receipt.reason(),
        RemoteOpsChannelInvalidationReasonV2::ResultCustodyLost
    );

    let (mut host, mut guest) = session_pair();
    let request = host
        .create_request(11, MethodClassV2::Query, b"request")
        .expect("request");
    let transaction = fresh_transaction(guest.admit_request_wire(request.wire()).expect("fresh"));
    let committed = guest
        .commit_terminal_response(transaction, ResponseDispositionV2::Complete, b"terminal")
        .expect("committed");
    let response_wire_digest = {
        let view = guest
            .committed_response_wire(&committed)
            .expect("terminal wire");
        view.wire_digest()
    };
    let enqueued = guest.mark_response_enqueued(committed).expect("enqueued");
    let gap_ack = TerminalAckV2::sign(
        TerminalAckUnsignedV2 {
            context: host.context,
            ack_sequence: 2,
            response_sequence: 1,
            request_wire_digest: request.expectation.request_wire_digest,
            response_wire_digest,
        },
        &host.terminal_ack_key,
    )
    .expect("gap ack")
    .encode()
    .expect("gap ack wire");
    assert_eq!(
        invalidated(guest.admit_terminal_ack_wire(enqueued, &gap_ack)).reason(),
        RemoteOpsChannelInvalidationReasonV2::SequenceGap
    );
}

#[test]
fn task_input_reference_binds_channel_task_revision_transfer_and_exact_data() {
    let task = alloc::format!("task-{}", "af".repeat(32));
    let target = TaskBundleTargetV1::new(&task, 0, 13).unwrap();
    let data = b"manifest and separate file bytes";
    let reference = TaskInputBundleReferenceV1::for_bytes(target, data).unwrap();
    let (mut host, mut guest) = session_pair();
    let request = host.create_task_input_request(10, &reference).unwrap();
    let txn = fresh_transaction(guest.admit_request_wire(request.wire()).unwrap());
    assert_eq!(txn.request().payload().len(), 88);
    assert_eq!(txn.verify_task_input(&binding(), target, data), Ok(()));
    for different in [
        TaskBundleTargetV1::new(&alloc::format!("task-{}", "da".repeat(32)), 0, 13).unwrap(),
        TaskBundleTargetV1::new(&task, 1, 13).unwrap(),
        TaskBundleTargetV1::new(&task, 0, 12).unwrap(),
    ] {
        assert_eq!(
            txn.verify_task_input(&binding(), different, data),
            Err(TaskBundleErrorV1::ReferenceMismatch)
        );
    }
    for field in 0..11 {
        assert_eq!(
            txn.verify_task_input(&binding_variant(field), target, data),
            Err(TaskBundleErrorV1::WrongChannel)
        );
    }
    for altered in [&data[1..], &[0; 32][..]] {
        assert_eq!(
            txn.verify_task_input(&binding(), target, altered),
            Err(TaskBundleErrorV1::ReferenceMismatch)
        );
    }
    let (mut host, mut guest) = session_pair();
    let query = host
        .create_request(11, MethodClassV2::Query, &reference.0)
        .unwrap();
    let txn = fresh_transaction(guest.admit_request_wire(query.wire()).unwrap());
    assert_eq!(
        txn.verify_task_input(&binding(), target, data),
        Err(TaskBundleErrorV1::WrongMethod)
    );
    assert_eq!(
        TaskBundleTargetV1::new(&task, 0, 0),
        Err(TaskBundleErrorV1::InvalidTransferGeneration)
    );
    assert!(TaskBundleTargetV1::new(&task.to_uppercase(), 0, 1).is_err());
    for length in [0, MAX_TASK_BUNDLE_BYTES + 1] {
        assert_eq!(
            TaskInputBundleReferenceV1::for_bytes(target, &vec![0; length]),
            Err(TaskBundleErrorV1::BundleLength)
        );
    }
    assert!(TaskInputBundleReferenceV1::for_bytes(target, &vec![0; MAX_TASK_BUNDLE_BYTES]).is_ok());
}

#[test]
fn task_result_binds_original_input_result_direction_and_active_recipient() {
    let id = alloc::format!("task-{}", "af".repeat(32));
    let target = TaskBundleTargetV1::new(&id, 1, 9).unwrap();
    let changed = TaskBundleTargetV1::new(&id, 1, 10).unwrap();
    let input = b"one saved advice";
    let result = b"the observed build";
    for disposition in [
        ResponseDispositionV2::Complete,
        ResponseDispositionV2::Failed,
    ] {
        let (mut host, mut guest) = session_pair();
        let exchange = host
            .create_task_exchange(
                7,
                TaskInputBundleReferenceV1::for_bytes(target, input).unwrap(),
            )
            .unwrap();
        let request = exchange.request();
        let txn = fresh_transaction(guest.admit_request_wire(request.wire()).unwrap());
        assert!(
            txn.task_result_reference(&binding(), target, result, input)
                .is_err()
        );
        assert!(
            txn.task_result_reference(
                &binding(),
                target,
                input,
                &vec![0; MAX_TASK_BUNDLE_BYTES + 1]
            )
            .is_err()
        );
        let reference = txn
            .task_result_reference(&binding(), target, input, result)
            .unwrap();
        assert_eq!(&reference[..4], b"TBR1");
        let committed = guest
            .commit_terminal_response(txn, disposition, &reference)
            .unwrap();
        let wire = guest
            .committed_response_wire(&committed)
            .unwrap()
            .wire()
            .to_vec();
        let response = fresh_response(host.admit_response_wire(&wire, request).unwrap());
        let check = |binding, target, input: &[u8], result: &[u8]| {
            exchange.verify_result(&response, &binding, target, input, result)
        };
        if disposition == ResponseDispositionV2::Failed {
            assert_eq!(
                check(binding(), target, input, result),
                Err(TaskBundleErrorV1::NotCompleted)
            );
            continue;
        }
        assert_eq!(check(binding(), target, input, result), Ok(()));
        assert!(check(binding_variant(1), target, input, result).is_err());
        assert!(check(binding(), changed, input, result).is_err());
        assert!(check(binding(), target, result, result).is_err());
        assert!(check(binding(), target, input, input).is_err());
        assert!(check(binding(), target, input, b"").is_err());
        let (mut foreign, _) = session_pair();
        let other = foreign
            .create_task_exchange(
                7,
                TaskInputBundleReferenceV1::for_bytes(target, input).unwrap(),
            )
            .unwrap();
        assert_eq!(
            other.verify_result(&response, &binding(), target, input, result),
            Err(TaskBundleErrorV1::WrongChannel)
        );
    }
}

#[test]
fn released_progress_is_bounded_and_old_wire_is_rejected_as_production_reorder() {
    let (mut host, mut guest) = session_pair();
    let request = host
        .create_request(9, MethodClassV2::Query, b"request")
        .expect("request");
    let transaction = fresh_transaction(guest.admit_request_wire(request.wire()).expect("fresh"));
    let guest_request_bytes = guest.aggregate_bytes;
    let first_handle = guest
        .commit_progress_response(&transaction, b"progress-1")
        .expect("first progress committed");
    let first = Vec::from(first_handle.wire());
    guest
        .mark_progress_response_enqueued(first_handle)
        .expect("first progress enqueued");
    let second_handle = guest
        .commit_progress_response(&transaction, b"progress-2")
        .expect("second progress committed");
    let second = Vec::from(second_handle.wire());
    guest
        .mark_progress_response_enqueued(second_handle)
        .expect("second progress enqueued");
    assert_eq!(guest.state(), AuthenticatedSessionStateV2::Active);
    assert_eq!(guest.aggregate_bytes, guest_request_bytes);
    let request_bytes = host.aggregate_bytes;
    let first_response = fresh_response(
        host.admit_response_wire(&first, &request)
            .expect("first progress"),
    );
    assert_eq!(first_response.wire(), first);
    let aggregate_with_first = host.aggregate_bytes;
    assert!(!core::mem::needs_drop::<
        ExactDuplicateAuthenticatedResponseV2,
    >());
    let duplicates: [ExactDuplicateAuthenticatedResponseV2; 64] = core::array::from_fn(|_| {
        match host
            .admit_response_wire(&first, &request)
            .expect("exact response duplicate")
        {
            AuthenticatedResponseAdmissionV2::ExactDuplicate(duplicate) => duplicate,
            AuthenticatedResponseAdmissionV2::Fresh(_) => panic!("duplicate must not be fresh"),
        }
    });
    for duplicate in duplicates {
        assert_eq!(duplicate.sequence(), 1);
        assert_eq!(duplicate.request_id(), 9);
        assert_eq!(duplicate.disposition(), ResponseDispositionV2::Progress);
        assert!(!duplicate.is_terminal());
        assert_eq!(duplicate.payload_digest(), sha256(b"progress-1"));
        assert_eq!(duplicate.wire_digest(), sha256(&first));
    }
    assert_eq!(host.aggregate_bytes, aggregate_with_first);
    host.release_progress_response(first_response)
        .expect("first progress released");
    assert_eq!(host.aggregate_bytes, request_bytes);
    assert_eq!(host.response_replay.entries.len(), 0);
    assert_eq!(host.response_replay.highest_sequence, Some(1));

    let second_response = fresh_response(
        host.admit_response_wire(&second, &request)
            .expect("second progress"),
    );
    assert_eq!(
        invalidated(host.admit_response_wire(&first, &request)).reason(),
        RemoteOpsChannelInvalidationReasonV2::SequenceReordered
    );
    drop(second_response);
    drop(transaction);
}

#[test]
fn response_ledger_full_has_zero_partial_commit() {
    let (host_bound, _) = bound_pair();
    let mut host = AuthenticatedSessionV2::from_bound_with_limits(
        host_bound,
        1,
        MAX_IN_FLIGHT_BYTES,
        MAX_IN_FLIGHT_REQUESTS,
    )
    .expect("small replay session");
    let request = host
        .create_request(9, MethodClassV2::Query, b"request")
        .expect("request");
    let first = RemoteOpsAuthenticatedResponseV2::new_signed(
        host.context,
        1,
        request.expectation.request_id,
        request.expectation.request_wire_digest,
        ResponseDispositionV2::Progress,
        b"progress-1",
        &host.response_key,
    )
    .expect("first")
    .encode()
    .expect("first wire");
    let second = RemoteOpsAuthenticatedResponseV2::new_signed(
        host.context,
        2,
        request.expectation.request_id,
        request.expectation.request_wire_digest,
        ResponseDispositionV2::Progress,
        b"progress-2",
        &host.response_key,
    )
    .expect("second")
    .encode()
    .expect("second wire");
    let first_response = fresh_response(
        host.admit_response_wire(&first, &request)
            .expect("first progress"),
    );
    assert_eq!(host.response_replay.entries.len(), 1);
    assert_eq!(
        invalidated(host.admit_response_wire(&second, &request)).reason(),
        RemoteOpsChannelInvalidationReasonV2::ReplayLedgerFull
    );
    assert_eq!(host.response_replay.entries.len(), 1);
    drop(first_response);
}

#[test]
fn host_request_and_response_aggregate_limits_are_atomic_and_max_plus_one_closed() {
    let (host_bound, _) = bound_pair();
    let request_preview = RemoteOpsAuthenticatedRequestV2::new_signed(
        host_bound.context,
        1,
        9,
        MethodClassV2::Query,
        b"request",
        &host_bound.request_key,
    )
    .expect("request preview")
    .encode()
    .expect("request preview wire");
    let mut host = AuthenticatedSessionV2::from_bound_with_limits(
        host_bound,
        MAX_REPLAY_LEDGER_ENTRIES,
        request_preview.len() - 1,
        MAX_IN_FLIGHT_REQUESTS,
    )
    .expect("bounded host");
    assert_eq!(
        invalidated(host.create_request(9, MethodClassV2::Query, b"request")).reason(),
        RemoteOpsChannelInvalidationReasonV2::InFlightByteLimit
    );
    assert_eq!(host.aggregate_bytes, 0);
    assert_eq!(host.next_outbound_request_sequence, 1);
    assert!(!host.outbound_request_created);
    assert_eq!(host.response_replay.entries.len(), 0);

    let (host_bound, _) = bound_pair();
    let request_preview = RemoteOpsAuthenticatedRequestV2::new_signed(
        host_bound.context,
        1,
        10,
        MethodClassV2::Query,
        b"request",
        &host_bound.request_key,
    )
    .expect("request preview")
    .encode()
    .expect("request preview wire");
    let request_digest = sha256(&request_preview);
    let first = RemoteOpsAuthenticatedResponseV2::new_signed(
        host_bound.context,
        1,
        10,
        request_digest,
        ResponseDispositionV2::Progress,
        b"first-progress",
        &host_bound.response_key,
    )
    .expect("first")
    .encode()
    .expect("first wire");
    let second = RemoteOpsAuthenticatedResponseV2::new_signed(
        host_bound.context,
        2,
        10,
        request_digest,
        ResponseDispositionV2::Progress,
        b"second-progress",
        &host_bound.response_key,
    )
    .expect("second")
    .encode()
    .expect("second wire");
    let aggregate_limit = request_preview.len() + first.len() + second.len() - 1;
    let mut host = AuthenticatedSessionV2::from_bound_with_limits(
        host_bound,
        MAX_REPLAY_LEDGER_ENTRIES,
        aggregate_limit,
        MAX_IN_FLIGHT_REQUESTS,
    )
    .expect("bounded host");
    let request = host
        .create_request(10, MethodClassV2::Query, b"request")
        .expect("request");
    assert_eq!(request.wire(), request_preview);
    let first_response = fresh_response(
        host.admit_response_wire(&first, &request)
            .expect("first response"),
    );
    let aggregate_before = host.aggregate_bytes;
    assert_eq!(aggregate_before, request_preview.len() + first.len());
    assert_eq!(host.response_replay.entries.len(), 1);
    assert_eq!(
        invalidated(host.admit_response_wire(&second, &request)).reason(),
        RemoteOpsChannelInvalidationReasonV2::InFlightByteLimit
    );
    assert_eq!(host.aggregate_bytes, aggregate_before);
    assert_eq!(host.response_replay.entries.len(), 1);
    assert_eq!(host.response_replay.highest_sequence, Some(1));
    drop(first_response);
}

#[test]
fn terminal_state_machine_requires_commit_enqueue_ack_then_close() {
    let (mut host, mut guest) = session_pair();
    let request = host
        .create_request(9, MethodClassV2::Query, b"request")
        .expect("request");
    let transaction = fresh_transaction(guest.admit_request_wire(request.wire()).expect("fresh"));
    let committed = guest
        .commit_terminal_response(transaction, ResponseDispositionV2::Complete, b"terminal")
        .expect("committed");
    assert_eq!(
        guest.state(),
        AuthenticatedSessionStateV2::ResponseMacCommitted
    );
    let terminal_wire = {
        let view = guest
            .committed_response_wire(&committed)
            .expect("terminal wire");
        Vec::from(view.wire())
    };
    let enqueued = guest.mark_response_enqueued(committed).expect("enqueued");
    assert_eq!(guest.state(), AuthenticatedSessionStateV2::ResponseEnqueued);
    let response = fresh_response(
        host.admit_response_wire(&terminal_wire, &request)
            .expect("host response"),
    );
    let committed_ack = host
        .ack_received_terminal(response)
        .expect("host commits ack");
    assert_eq!(host.state(), AuthenticatedSessionStateV2::ResponseEnqueued);
    let ack_wire = Vec::from(committed_ack.ack_wire());
    let received = host
        .mark_terminal_ack_enqueued(committed_ack)
        .expect("host enqueues ack");
    assert_eq!(host.state(), AuthenticatedSessionStateV2::TerminalAcked);
    let acked = guest
        .admit_terminal_ack_wire(enqueued, &ack_wire)
        .expect("guest verifies ack");
    assert_eq!(guest.state(), AuthenticatedSessionStateV2::TerminalAcked);
    assert_eq!(guest.terminal_ack_replay.entries.len(), 1);
    guest
        .close_sent_terminal(acked, TerminalCloseDispositionV2::Closed)
        .expect("closed");
    host.close_received_terminal(received, TerminalCloseDispositionV2::Closed)
        .expect("host closed");
    assert_eq!(guest.state(), AuthenticatedSessionStateV2::Closed);
    assert_eq!(
        invalidated(guest.admit_request_wire(request.wire())).reason(),
        RemoteOpsChannelInvalidationReasonV2::SessionClosed
    );
}
