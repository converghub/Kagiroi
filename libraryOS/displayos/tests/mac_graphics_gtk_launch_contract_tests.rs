//! Host execution of the production one-shot state machine. Fixture PIDs and
//! response bytes do not prove a GTK child or surface exists in a guest.
extern crate alloc;
#[allow(dead_code)]
#[path = "../src/runtime/tasks/mac_graphics_gtk_contract.rs"]
mod contract;

use abi::spawn::*;
use contract::{Failure, LaunchIdentity, LaunchState, SOURCE, SpawnBinding};

const BINDING: SpawnBinding = SpawnBinding {
    request_seq: 33,
    request_trace: 17,
};

fn identity() -> LaunchIdentity {
    LaunchIdentity {
        namespace: libos_common::spawn_policy::USER_NAMESPACE_OCI_STAGING_ID,
        launch_digest: [0x31; 32],
        entry_digest: contract::ENTRY_SHA256,
    }
}
#[test]
fn private_cold_launch_keeps_tracked_posture_distinct_from_ordinary_gtk() {
    assert_ne!(contract::tracked_stdout_control_source(SOURCE), SOURCE);
    assert_eq!(
        contract::tracked_stdout_control_source("gio_probe"),
        "gio_probe"
    );
    assert_eq!(
        contract::tracked_stdout_control_source("other_tracked"),
        "other_tracked"
    );
    // These are the same callback routes used by try_send_request_inner and
    // handle_response. Both must deliver the User receipt exactly once and
    // never deliver its preceding stdout-bind control to the GTK owner.
    for _publication_or_response in 0..2 {
        let received = core::cell::Cell::new(0);
        for (source, user) in [
            (contract::tracked_stdout_control_source(SOURCE), false),
            (SOURCE, true),
            ("gio_probe", true),
            ("other_tracked", true),
        ] {
            let result = contract::dispatch_main_transport(source, user, || {
                received.set(received.get() + 1);
                7
            });
            assert_eq!(
                result,
                if source == SOURCE && user {
                    Some(7)
                } else {
                    None
                }
            );
        }
        assert_eq!(received.get(), 1);
        if cfg!(feature = "gtk-cold-search119") {
            assert_eq!(
                contract::dispatch_main_transport(SOURCE, false, || panic!(
                    "bind control routed to GTK main"
                )),
                None::<()>
            );
        }
    }
    let trace = SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | BINDING.request_trace;
    for (private, tracked, actual_trace, expected) in [
        (true, true, trace, true),
        (false, true, trace, false),
        (true, false, trace, false),
        (true, true, BINDING.request_trace, false),
        (true, true, SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED, false),
    ] {
        let mut state = if private {
            LaunchState::new_with_tracked_stdout()
        } else {
            LaunchState::new()
        };
        assert!(state.begin(0));
        assert!(state.prepared(identity()));
        assert_eq!(
            state.published(SOURCE, true, tracked, actual_trace, BINDING.request_seq),
            expected
        );
        if expected {
            let binding = SpawnBinding {
                request_seq: BINDING.request_seq,
                request_trace: trace,
            };
            assert!(state.response(
                SOURCE,
                true,
                true,
                binding,
                SPAWN_MSG_KIND_RESPONSE,
                core::mem::size_of::<SpawnResponseV2>(),
                trace,
                SPAWN_RING_OWNER_DISPLAYOS,
                response(),
                1,
                None
            ));
            assert_eq!(state.transport_receipt().unwrap().binding, binding);
            assert_eq!(state.poll(2).unwrap().unwrap().binding, BINDING);
            assert_eq!(state.original_binding(), Some(binding));
        }
    }
}

fn response() -> SpawnResponseV2 {
    SpawnResponseV2 {
        req_seq: BINDING.request_seq,
        status: SPAWN_RESP_STATUS_OK,
        reason: SPAWN_REASON_NONE,
        pid: (1 << abi::proc::PID_INDEX_BITS_V1) | 100,
        cap_count: 0,
    }
}

#[test]
fn actual_denial_and_deadline_have_distinct_primary_failure_observations() {
    let mut state = published();
    let denied = SpawnResponseV2 {
        status: SPAWN_RESP_STATUS_DENIED,
        reason: SPAWN_REASON_POLICY_DENY,
        pid: 0,
        ..response()
    };
    assert!(!accept(&mut state, denied, 100));
    let v = state.failure_observation().unwrap();
    assert_eq!(v.cause, Failure::ResponseOutcome as u32);
    assert_eq!(v.response, Some(denied));
    assert_eq!(v.request_seq, BINDING.request_seq);
    assert!(v.valid());
    let mut state = published();
    assert_eq!(
        state.poll(contract::RESPONSE_BUDGET_MS),
        Err(Failure::Deadline)
    );
    let v = state.failure_observation().unwrap();
    assert_eq!(v.cause, Failure::Deadline as u32);
    assert!(v.response.is_none() && v.valid());
}

fn published() -> LaunchState {
    let mut state = LaunchState::new();
    assert!(state.begin(0));
    assert!(state.prepared(identity()));
    assert!(state.published(
        SOURCE,
        true,
        false,
        BINDING.request_trace,
        BINDING.request_seq
    ));
    state
}

#[test]
fn bootstrap_transport_failure_is_prompt_exact_peer_bound_and_sticky() {
    let mut state = published();
    assert!(state.seat_bootstrap_failed(response().pid, 1, 33).is_none());
    assert!(accept(&mut state, response(), 100));
    assert!(
        state
            .seat_bootstrap_failed(response().pid + 1, 1, 33)
            .is_none()
    );
    assert!(state.seat_bootstrap_failed(response().pid, 0, 33).is_none());
    assert!(state.seat_bootstrap_failed(response().pid, 1, 0).is_none());
    assert!(state.seat_bootstrap_failed(response().pid, 1, 33).is_some());
    assert_eq!(state.poll(101), Err(Failure::SeatTransport));
    let original = state.failure_observation().unwrap();
    assert_eq!(original.response, Some(response()));
    assert_eq!(original.cause, Failure::SeatTransport as u32);
    assert!(state.seat_bootstrap_failed(response().pid, 1, 33).is_none());
    state.invalidate(Failure::SurfaceDeadline);
    assert_eq!(state.failure_observation(), Some(original));
    let mut probe = contract::StartupCpuProbe::new();
    let key = contract::StartupCpuKey {
        pid: response().pid,
        request_seq: BINDING.request_seq,
        request_trace: BINDING.request_trace,
    };
    assert!(probe.reserve_start(key));
    probe.retain_start(key, None, "query_unavailable", 100, None);
    assert!(probe.reserve_end(key, contract::StartupCpuEnd::BootstrapTransportFailure));
    assert!(!probe.reserve_end(key, contract::StartupCpuEnd::SurfaceDeadline));
}

fn surface() -> libos_common::mac_graphics_gtk_surface::GtkSurfaceV1 {
    use libos_common::mac_graphics_gtk_surface::{GTK_APP_ID, GtkSurfaceV1, ShmSpanV1};
    use sha2::{Digest, Sha256};
    GtkSurfaceV1 {
        source_namespace: 3,
        pid: response().pid,
        client_tag: 1,
        peer_pid: response().pid,
        peer_uid: 1000,
        peer_gid: 1000,
        window_id: 0x5000,
        surface_id: 11,
        xdg_surface_id: 12,
        toplevel_id: 13,
        buffer_id: 14,
        pool_id: 15,
        format: 0,
        span: ShmSpanV1 {
            offset: 0,
            width: 2,
            height: 2,
            stride: 8,
            pool_len: 16,
        },
        configured_serial: 7,
        acked_serial: 7,
        commit_sequence: 2,
        owned_revision: 1,
        request_seq: BINDING.request_seq,
        request_trace: BINDING.request_trace,
        launch_digest: identity().launch_digest,
        entry_digest: identity().entry_digest,
        pixels_bgra_digest: [4; 32],
        app_id_digest: Sha256::digest(GTK_APP_ID.as_bytes()).into(),
    }
}
#[test]
fn surface_wait_is_bounded_from_exact_spawn_and_late_commit_cannot_revive_or_reset_it() {
    let mut launch = published();
    assert!(accept(&mut launch, response(), 100));
    let spawn = launch.poll(100).unwrap().unwrap();
    let mut state = contract::SurfaceState::new();
    state.begin_after_spawn(100).unwrap();
    assert_eq!(contract::SURFACE_BUDGET_MS, 120_000);
    assert_eq!(state.poll(100 + 60_000), Ok(None));
    assert_eq!(state.poll(100 + contract::SURFACE_BUDGET_MS - 1), Ok(None));
    assert_eq!(
        state.poll(100 + contract::SURFACE_BUDGET_MS),
        Err(Failure::SurfaceDeadline)
    );
    assert_eq!(
        state.committed(surface(), &spawn, 100 + contract::SURFACE_BUDGET_MS),
        Err(Failure::SurfaceDeadline)
    );
    assert!(state.begin_after_spawn(101).is_err() && state.original_receipt().is_none());
}
#[test]
fn surface_copy_binding_requires_exact_spawn_and_retains_original_on_destroy_or_bad_commit() {
    let mut launch = published();
    assert!(accept(&mut launch, response(), 100));
    let spawn = launch.poll(100).unwrap().unwrap();
    for case in 0..5 {
        let mut state = contract::SurfaceState::new();
        state.begin_after_spawn(100).unwrap();
        let mut v = surface();
        match case {
            0 => v.request_trace += 1,
            1 => v.request_seq += 1,
            2 => v.launch_digest[0] ^= 1,
            3 => v.peer_pid += 1,
            _ => v.acked_serial += 1,
        }
        assert_eq!(
            state.committed(v, &spawn, 101),
            Err(Failure::SurfaceIdentity)
        );
        assert!(state.committed(surface(), &spawn, 102).is_err());
    }
    let mut state = contract::SurfaceState::new();
    state.begin_after_spawn(100).unwrap();
    state.committed(surface(), &spawn, 101).unwrap();
    let prior = state.original_receipt().unwrap();
    let mut next = surface();
    next.commit_sequence += 1;
    next.buffer_id += 1;
    state.committed(next, &spawn, 102).unwrap();
    let next = state.original_receipt().unwrap();
    assert!(next.same_source(&prior) && next.owned_revision == 2);
    let _ = state.invalidate::<()>(Failure::SurfaceGone);
    assert_eq!(state.poll(103), Err(Failure::SurfaceGone));
    assert_eq!(state.original_receipt(), Some(next));
    let mut copied = contract::SurfaceState::new();
    copied.begin_after_spawn(100).unwrap();
    copied.committed(surface(), &spawn, 101).unwrap();
    let prior = copied.original_receipt();
    let _ = copied.invalidate::<()>(Failure::SurfaceCopy);
    assert_eq!(copied.poll(102), Err(Failure::SurfaceCopy));
    assert_eq!(copied.original_receipt(), prior);
}

fn accept(state: &mut LaunchState, resp: SpawnResponseV2, now: u64) -> bool {
    state.response(
        SOURCE,
        true,
        false,
        BINDING,
        SPAWN_MSG_KIND_RESPONSE,
        core::mem::size_of::<SpawnResponseV2>(),
        BINDING.request_trace,
        SPAWN_RING_OWNER_DISPLAYOS,
        resp,
        now,
        None,
    )
}

#[test]
fn typed_activation_failure_is_retained_only_for_exact_gtk_request() {
    use abi::initial_image_activation::{FailureObservationV1, FailureOutcomeV1, FailurePhaseV1};
    let observed = FailureObservationV1 {
        outcome: FailureOutcomeV1::AttemptedWithoutReceipt,
        request_seq: BINDING.request_seq,
        request_trace: BINDING.request_trace,
        target_pid: response().pid,
        phase: FailurePhaseV1::ActivationIncomplete,
        transaction_generation: 1,
        mirror_generation: 2,
        raw_result: -abi::errno::EFAULT as i64,
        active_error_kind: 0,
        receipt: None,
    };
    let failed = SpawnResponseV2 {
        status: abi::spawn::SPAWN_RESP_STATUS_ERROR,
        reason: abi::spawn::SPAWN_REASON_INTERNAL,
        pid: 0,
        cap_count: 0,
        req_seq: BINDING.request_seq,
    };
    for mismatch in [false, true] {
        let mut state = published();
        let mut actual = observed;
        if mismatch {
            actual.request_seq += 1;
        } // e.g. a distinct helper request
        assert!(!state.response(
            SOURCE,
            true,
            false,
            BINDING,
            abi::spawn::SPAWN_MSG_KIND_INITIAL_ACTIVATION_FAILURE_V1,
            core::mem::size_of::<SpawnResponseV2>() + FailureObservationV1::BYTES,
            BINDING.request_trace,
            SPAWN_RING_OWNER_DISPLAYOS,
            failed,
            1,
            Some(actual),
        ));
        if mismatch {
            assert_eq!(state.poll(2), Err(Failure::ResponseShape));
            assert_eq!(state.activation_failure_observation(), Ok(None));
        } else {
            assert_eq!(state.poll(2), Err(Failure::ResponseOutcome));
            assert_eq!(state.activation_failure_observation(), Ok(Some(observed)));
            assert!(!accept(&mut state, response(), 2));
            assert_eq!(state.activation_failure_observation(), Ok(Some(observed)));
        }
    }
}

#[test]
fn one_shot_reserves_before_effects_and_repeated_begin_cannot_extend_deadline() {
    let mut state = LaunchState::new();
    assert!(state.begin(100));
    assert_eq!(state.remaining_ms(110), Ok(11_990));
    assert!(!state.begin(12_000));
    assert_eq!(state.poll(12_100), Err(Failure::Deadline));
    assert!(!state.begin(12_100));
}

#[test]
fn exact_ordinary_response_preserves_actual_binding_pid_and_result() {
    let mut state = published();
    let resp = response();
    assert!(abi::proc::is_dynamic_pid_v1(resp.pid));
    assert!(accept(&mut state, resp, 1));
    let receipt = state.poll(12_000).unwrap().unwrap();
    assert_eq!(receipt.identity, identity());
    assert_eq!(receipt.binding, BINDING);
    assert_eq!(receipt.response_trace, BINDING.request_trace);
    assert_eq!(receipt.response_owner, SPAWN_RING_OWNER_DISPLAYOS);
    assert_eq!(receipt.response, resp);
}

#[test]
fn preparation_rejects_root_unbound_foreign_namespace_and_missing_digest() {
    for field in 0..5 {
        let mut state = LaunchState::new();
        assert!(state.begin(0));
        let mut id = identity();
        match field {
            0 => id.namespace = abi::namespace::NAMESPACE_ROOT,
            1 => id.namespace = abi::namespace::NAMESPACE_UNBOUND,
            2 => id.namespace += 1,
            3 => id.launch_digest = [0; 32],
            _ => id.entry_digest = [0; 32],
        }
        assert!(!state.prepared(id));
        assert_eq!(state.poll(1), Err(Failure::InvalidIdentity));
    }
}

#[test]
fn publication_rejects_wrong_source_service_tracking_trace_and_sequence() {
    for field in 0..6 {
        let mut state = LaunchState::new();
        assert!(state.begin(0));
        assert!(state.prepared(identity()));
        let (mut source, mut user, mut tracked, mut trace, mut seq) = (SOURCE, true, false, 17, 33);
        match field {
            0 => source = "shell_wayland_probe_xdg_toplevel",
            1 => user = false,
            2 => tracked = true,
            3 => trace = 0,
            4 => trace |= SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED,
            _ => seq = 0,
        }
        assert!(!state.published(source, user, tracked, trace, seq));
        assert_eq!(state.poll(1), Err(Failure::PublicationIdentity));
    }
}

#[test]
fn response_rejects_wrong_inflight_source_owner_trace_and_request_seq() {
    for field in 0..8 {
        let mut state = published();
        let (mut source, mut user, mut tracked, mut inflight, mut trace, mut owner, mut resp) = (
            SOURCE,
            true,
            false,
            BINDING,
            17,
            SPAWN_RING_OWNER_DISPLAYOS,
            response(),
        );
        match field {
            0 => source = "codex_cli",
            1 => user = false,
            2 => tracked = true,
            3 => inflight.request_seq += 1,
            4 => inflight.request_trace += 1,
            5 => trace += 1,
            6 => owner = SPAWN_RING_OWNER_IOOS,
            _ => resp.req_seq += 1,
        }
        assert!(!state.response(
            source,
            user,
            tracked,
            inflight,
            SPAWN_MSG_KIND_RESPONSE,
            core::mem::size_of::<SpawnResponseV2>(),
            trace,
            owner,
            resp,
            1,
            None,
        ));
        assert_eq!(state.poll(2), Err(Failure::ResponseIdentity));
    }
}

#[test]
fn response_rejects_truncation_trailing_bytes_and_nonresponse_kind() {
    let size = core::mem::size_of::<SpawnResponseV2>();
    for (kind, len) in [
        (SPAWN_MSG_KIND_RESPONSE, size - 1),
        (SPAWN_MSG_KIND_RESPONSE, size + 1),
        (SPAWN_MSG_KIND_REQUEST, size),
    ] {
        let mut state = published();
        assert!(!state.response(
            SOURCE,
            true,
            false,
            BINDING,
            kind,
            len,
            17,
            SPAWN_RING_OWNER_DISPLAYOS,
            response(),
            1,
            None,
        ));
        assert_eq!(state.poll(2), Err(Failure::ResponseShape));
    }
}

#[test]
fn response_status_reason_caps_and_noncanonical_pids_cannot_be_success() {
    for field in 0..7 {
        let mut state = published();
        let mut resp = response();
        let failure = if field < 3 {
            Failure::ResponseOutcome
        } else {
            Failure::ResponsePid
        };
        match field {
            0 => resp.status = SPAWN_RESP_STATUS_TIMEOUT,
            1 => resp.reason = SPAWN_REASON_POLICY_DENY,
            2 => resp.cap_count = 1,
            3 => resp.pid = 0,
            4 => resp.pid = libos_common::spawn_policy::DISPLAYOS_PID,
            5 => resp.pid = 100, // dynamic slot without generation
            _ => resp.pid |= 1 << 31,
        }
        assert!(!accept(&mut state, resp, 1));
        assert_eq!(state.poll(2), Err(failure));
        assert!(!state.begin(2));
    }
}

#[test]
fn publication_does_not_restart_deadline_and_late_response_stays_invalid() {
    let mut state = LaunchState::new();
    assert!(state.begin(0));
    assert!(state.prepared(identity()));
    assert!(state.published(SOURCE, true, false, 17, 33));
    assert!(!accept(
        &mut state,
        response(),
        contract::RESPONSE_BUDGET_MS
    ));
    assert_eq!(state.poll(12_001), Err(Failure::Deadline));
    assert!(!accept(&mut state, response(), 12_001));
    assert_eq!(state.poll(12_002), Err(Failure::Deadline));
}

#[test]
fn duplicate_or_orphan_response_invalidates_previous_success_without_replay() {
    for by_trace in [true, false] {
        let mut state = published();
        assert!(accept(&mut state, response(), 1));
        state.orphan(
            if by_trace { 17 } else { 18 },
            if by_trace { 34 } else { 33 },
        );
        assert_eq!(state.poll(2), Err(Failure::ResponseReplay));
        assert!(!state.begin(2));
        assert!(!accept(&mut state, response(), 2));
        assert_eq!(state.poll(3), Err(Failure::ResponseReplay));
    }
}

#[test]
fn malformed_bound_envelope_poison_is_scoped_and_never_overwritten() {
    let mut state = published();
    state.malformed(18);
    state.orphan(18, 34);
    assert_eq!(state.poll(1), Ok(None));
    state.malformed(17);
    assert_eq!(state.poll(2), Err(Failure::ResponseShape));
    assert!(!accept(&mut state, response(), 2));
    assert_eq!(state.poll(3), Err(Failure::ResponseShape));
}

#[test]
fn enqueue_unknown_and_clock_overflow_are_terminal_and_not_retried() {
    let mut state = LaunchState::new();
    assert!(!state.begin(u64::MAX));
    assert_eq!(state.poll(1), Err(Failure::ClockOverflow));
    let mut state = published();
    state.invalidate(Failure::EnqueueUnknown);
    assert_eq!(state.poll(1), Err(Failure::EnqueueUnknown));
    assert!(!state.begin(1));
    assert!(!accept(&mut state, response(), 1));
    assert_eq!(state.poll(2), Err(Failure::EnqueueUnknown));
    let mut state = LaunchState::new();
    assert!(state.begin(0));
    state.invalidate(Failure::Preparation);
    assert_eq!(state.poll(1), Err(Failure::Preparation));
    assert!(!state.begin(1));
}

#[test]
fn entry_pin_rejects_shadow_bytes_wrong_kind_extra_argv_and_wrong_app_identity() {
    assert_eq!(contract::APP_ID, "org.gtk.Demo4");
    assert!(contract::entry_identity_valid(
        ImageKind::ELF,
        [contract::ENTRY_PATH].into_iter(),
        &contract::ENTRY_SHA256
    ));
    assert!(!contract::entry_identity_valid(
        ImageKind::ELF,
        [contract::ENTRY_PATH].into_iter(),
        &[0x41; 32]
    ));
    assert!(!contract::entry_identity_valid(
        ImageKind::KEX,
        [contract::ENTRY_PATH].into_iter(),
        &contract::ENTRY_SHA256
    ));
    assert!(!contract::entry_identity_valid(
        ImageKind::ELF,
        [contract::ENTRY_PATH, "--other"].into_iter(),
        &contract::ENTRY_SHA256
    ));
    assert!(!contract::entry_identity_valid(
        ImageKind::ELF,
        ["/usr/bin/shadow-demo"].into_iter(),
        &contract::ENTRY_SHA256
    ));
}

fn ring_fixture() -> (libos_common::spawn_transport::SpawnRing, Vec<u64>) {
    use libos_common::spawn_transport::{SPAWN_RING_HEADER_BYTES, SpawnRing};
    let count = 4;
    let stride = 256;
    let mut memory =
        vec![0u64; (SPAWN_RING_HEADER_BYTES + count as usize * stride as usize).div_ceil(8)];
    let ring = SpawnRing::new(memory.as_mut_ptr() as usize, count, stride);
    unsafe {
        ring.init().unwrap();
    }
    (ring, memory)
}

#[test]
fn actual_ring_cursors_stay_unchanged_when_deferred_request_expires_or_is_invalidated() {
    use libos_common::spawn_transport::{SpawnRingError, SpawnRingLaneV2};
    use std::sync::atomic::Ordering;
    for invalidated in [false, true] {
        let (ring, _memory) = ring_fixture();
        let mut state = LaunchState::new();
        assert!(state.begin(0));
        assert!(state.prepared(identity()));
        let full = state.publish_on_ring(SOURCE, true, false, 17, 1, || Err(SpawnRingError::Full));
        assert_eq!(full, Err(SpawnRingError::Full));
        if invalidated {
            state.invalidate(Failure::EnqueueUnknown);
        }
        let before = unsafe {
            (
                (*ring.header_ptr()).head.load(Ordering::Acquire),
                (*ring.header_ptr()).tail.load(Ordering::Acquire),
                (*ring.header_ptr()).seq.load(Ordering::Acquire),
            )
        };
        let result = state.publish_on_ring(SOURCE, true, false, 17, 12_000, || {
            ring.try_push_on_lane_with_trace(
                SpawnRingLaneV2::DisplayOs,
                SPAWN_MSG_KIND_REQUEST,
                SPAWN_RING_OWNER_DISPLAYOS,
                17,
                b"late-payload",
            )
        });
        assert_eq!(result, Err(SpawnRingError::BadLayout));
        let after = unsafe {
            (
                (*ring.header_ptr()).head.load(Ordering::Acquire),
                (*ring.header_ptr()).tail.load(Ordering::Acquire),
                (*ring.header_ptr()).seq.load(Ordering::Acquire),
            )
        };
        assert_eq!(after, before);
        assert_eq!(ring.lane_fill_len(SpawnRingLaneV2::DisplayOs), Ok(0));
        assert!(!state.begin(12_001));
    }
}

#[test]
fn actual_ring_publication_receipt_binds_before_later_observation_failure() {
    use libos_common::spawn_transport::SpawnRingLaneV2;
    let (ring, _memory) = ring_fixture();
    let mut state = LaunchState::new();
    assert!(state.begin(0));
    assert!(state.prepared(identity()));
    let published = state
        .publish_on_ring(SOURCE, true, false, 17, 1, || {
            ring.try_push_on_lane_with_trace(
                SpawnRingLaneV2::DisplayOs,
                SPAWN_MSG_KIND_REQUEST,
                SPAWN_RING_OWNER_DISPLAYOS,
                17,
                b"real-ring-payload",
            )
        })
        .unwrap();
    assert_eq!(ring.lane_fill_len(SpawnRingLaneV2::DisplayOs), Ok(1));
    let bound = SpawnBinding {
        request_seq: published.sequence,
        request_trace: 17,
    };
    assert_eq!(state.original_binding(), Some(bound));
    state.invalidate(Failure::EnqueueUnknown);
    assert_eq!(state.original_binding(), Some(bound));
    assert_eq!(state.poll(4), Err(Failure::EnqueueUnknown));
    assert!(!state.begin(4));
    assert_eq!(ring.lane_fill_len(SpawnRingLaneV2::DisplayOs), Ok(1));
}

#[test]
fn app_id_diagnostic_preserves_actual_bytes_and_escapes_control_quotes_and_unicode() {
    let (value, truncated) = contract::app_id_diagnostic_json("gtk\"\\\n\0é");
    assert_eq!(value, "\"gtk\\\"\\\\\\u000a\\u0000é\"");
    assert!(!truncated);
    let text = "é".repeat(129);
    let (value, truncated) = contract::app_id_diagnostic_json(&text);
    assert!(truncated);
    assert_eq!(value, format!("\"{}\"", "é".repeat(128)));
}

#[test]
fn seat_transport_failure_after_spawn_keeps_original_identity_and_is_sticky() {
    let mut state = published();
    assert!(accept(&mut state, response(), 100));
    state.invalidate(Failure::SeatTransport);
    let observation = state.failure_observation().unwrap();
    assert_eq!(observation.cause, 18);
    assert_eq!(
        (observation.request_seq, observation.request_trace),
        (BINDING.request_seq, BINDING.request_trace)
    );
    assert_eq!(observation.response, Some(response()));
    assert_eq!(
        libos_common::mac_graphics_frame::GtkLaunchFailureV1::decode(&observation.encode()),
        Some(observation)
    );
    assert_eq!(state.poll(101), Err(Failure::SeatTransport));
    state.invalidate(Failure::SurfaceDeadline);
    assert_eq!(state.poll(999), Err(Failure::SeatTransport));
}
