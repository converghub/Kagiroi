extern crate alloc;

#[path = "../src/runtime/tasks/wayland_runtime/channel_introduction.rs"]
mod channel_introduction;

mod shared_channel_introduction {
    use super::channel_introduction::Introductions;
    use core::num::NonZeroU32;

    #[test]
    fn out_of_order_responses_only_adopt_their_own_channel() {
        let mut introductions = Introductions::new();
        let peer_a = NonZeroU32::new(41);
        let peer_b = NonZeroU32::new(42);
        introductions.expect(91, 100, "a");
        introductions.expect(92, 100, "b");
        introductions.complete(93, 25, peer_a);
        assert!(introductions.drain(25).is_empty());

        introductions.complete(92, 26, peer_b);
        introductions.complete(92, 27, peer_a);
        assert_eq!(introductions.drain(40), [("b", peer_b)]);
        introductions.complete(91, 45, peer_a);
        assert_eq!(introductions.drain(50), [("a", peer_a)]);
        assert!(introductions.drain(50).is_empty());
    }

    #[test]
    fn failed_missing_and_late_replies_never_adopt() {
        let mut introductions = Introductions::new();
        introductions.expect(12, 50, "missing");
        introductions.expect(13, 60, "late");
        introductions.expect(14, 70, "failed");
        introductions.complete(14, 12, None);
        assert_eq!(introductions.drain(49), [("failed", None)]);
        assert_eq!(introductions.drain(50), [("missing", None)]);

        introductions.expect(15, 100, "next");
        introductions.complete(12, 55, NonZeroU32::new(41));
        introductions.complete(13, 60, NonZeroU32::new(42));
        assert_eq!(introductions.drain(65), [("late", None)]);
        assert!(introductions.drain(66).is_empty());
    }
}

#[path = "../src/runtime/tasks/wayland_runtime/dbus_probe_policy.rs"]
mod dbus_probe_policy;

#[path = "../src/runtime/tasks/owned_child_cleanup.rs"]
mod owned_child_cleanup;

#[path = "../src/runtime/tasks/endpoint_mmio_probe.rs"]
mod endpoint_mmio_probe;
#[allow(dead_code)]
#[path = "../src/runtime/tasks/hello_hotload/memory.rs"]
mod hello_hotload_memory;
#[allow(dead_code)]
#[path = "../src/runtime/tasks/hello_world_process.rs"]
mod hello_world_process;

#[path = "../../orchestratoros/src/spawn_server/hello_sink_admission.rs"]
mod hello_sink_admission;

#[allow(dead_code)]
#[path = "../src/orchestrator/consumer_observation.rs"]
mod consumer_observation;

// Execute the production request builder with opaque image-selection fixtures.
// These bytes test serialization only; OrchestratorOS owns KEX validation/launch.
#[allow(dead_code)]
mod embedded_spawn_request {
    use super::hello_sink_admission as admission;
    use abi::spawn::{EntryKind, ImageKind, IntegrityPolicy, RuntimeId, SandboxServiceKind};
    use libos_common::spawn_request::SpawnRequestBuilder;

    const HELLO_BIN: &[u8] = b"hello-world-kex-fixture";
    const WIN_HELLO_BIN: &[u8] = b"windows-kex-fixture";
    const PROC_IPC_DEMO_BIN: &[u8] = b"proc-ipc-kex-fixture";
    const ORCHESTRATOROS_BIN: &[u8] = &[];

    include!("../src/runtime/tasks/spawn_prepare.rs");

    #[test]
    fn terminal_hello_uses_the_actual_utf8_arguments_and_exact_image() {
        use libos_common::spawn_policy::hello_terminal_argv;
        let argv = ["hello_world", "みのり"];
        let bytes = hello_terminal_spawn_request(&[7; 32], &argv).unwrap();
        let request = abi::spawn::validate_spawn_request_v2(&bytes).unwrap();
        assert_eq!(
            request
                .argv()
                .map(|arg| request.str_slice(arg))
                .collect::<Vec<_>>(),
            argv
        );
        assert_eq!(request.image_bytes(), HELLO_BIN);
        assert_eq!(request.integrity_hash_bytes(), &[7; 32]);
        assert!(hello_terminal_argv(argv.into_iter()));
        assert!(hello_terminal_argv(["hello_world"].into_iter()));
        for invalid in [
            vec![],
            vec!["other"],
            vec!["hello_world", ""],
            vec!["hello_world", "a\nb"],
            vec!["hello_world", "a", "b"],
        ] {
            assert!(!hello_terminal_argv(invalid.into_iter()));
        }
    }

    #[test]
    fn hello_observation_v2_preserves_verified_image_digest_and_rejects_opaque_kex() {
        let digest = [0x42; 32];
        let payload = hello_observation_spawn_request(&digest).unwrap();
        let request = abi::spawn::validate_spawn_request_v2(&payload).unwrap();
        assert_eq!(request.integrity_hash_bytes(), digest);
        // Opaque fixtures serialize correctly but are never admitted as real KEX.
        assert!(!admission::allows(&request, HELLO_BIN));
        assert!(!admission::allows_virtio_gpu_probe(&request, HELLO_BIN));
        assert!(!admission::allows(&request, b"other-build"));
        assert!(!admission::allows(&request, &[]));
        assert!(!admission::allows_endpoint_mmio_probe(&request, HELLO_BIN));
        assert!(!admission::allows_pinned_elf(&request, HELLO_BIN));
        assert!(!admission::requires_gpu_admission(
            &request,
            PROC_IPC_DEMO_BIN
        ));
    }

    #[test]
    fn process_ipc_observation_names_its_own_image_and_asks_for_nothing_else() {
        let digest = [0x24; 32];
        let payload = proc_ipc_observation_spawn_request(&digest).unwrap();
        let request = abi::spawn::validate_spawn_request_v2(&payload).unwrap();
        assert_eq!(request.image_bytes(), PROC_IPC_DEMO_BIN);
        assert_eq!(request.integrity_hash_bytes(), digest);
        // The request differs from the hello observation only in its image:
        // what the app may do is its launch contract's, resolved by its creator.
        let hello_payload = hello_observation_spawn_request(&digest).unwrap();
        let hello = abi::spawn::validate_spawn_request_v2(&hello_payload).unwrap();
        assert_eq!(hello.image_bytes(), HELLO_BIN);
        assert_eq!(request.header.runtime, hello.header.runtime);
        assert_eq!(
            request.header.sandbox.service_kind,
            hello.header.sandbox.service_kind
        );
        assert_eq!(
            request.header.integrity.policy,
            hello.header.integrity.policy
        );
        assert_eq!(request.header.image.kind, hello.header.image.kind);
        // An opaque fixture is never admitted as the embedded app.
        assert!(!admission::allows_proc_ipc_demo(
            &request,
            PROC_IPC_DEMO_BIN
        ));
        assert!(!admission::allows_proc_ipc_demo(&request, &[]));
        assert!(!admission::allows(&request, HELLO_BIN));
    }

    #[test]
    fn hello_world_selects_linux_initial_image_contract() {
        let payload = spawn_request_payload_for_flavor(LibOsFlavor::Posix).unwrap();
        let request = abi::spawn::validate_spawn_request_v1(&payload).unwrap();
        assert_eq!(request.header.runtime, RuntimeId::LINUX);
        assert_eq!(request.header.domain.entry.kind, EntryKind::LIBOS);
        assert_eq!(
            request.header.sandbox.service_kind,
            SandboxServiceKind::USER
        );
        assert_eq!(
            request.header.integrity.policy,
            IntegrityPolicy::REQUIRE_HASH
        );
        assert_eq!(request.header.image.kind, ImageKind::KEX);
        assert_eq!(request.image_bytes(), HELLO_BIN);
    }

    #[test]
    fn windows_image_keeps_its_runtime_and_user_sandbox() {
        let payload = spawn_request_payload_for_flavor(LibOsFlavor::Windows).unwrap();
        let request = abi::spawn::validate_spawn_request_v1(&payload).unwrap();
        assert_eq!(request.header.runtime, RuntimeId::WINDOWS);
        assert_eq!(
            request.header.sandbox.service_kind,
            SandboxServiceKind::USER
        );
        assert_eq!(request.image_bytes(), WIN_HELLO_BIN);
    }

    #[test]
    fn reserved_services_keep_native_runtime_and_orchestrator_owned_image_selection() {
        for (flavor, service) in [
            (LibOsFlavor::Storage, SandboxServiceKind::STORAGE),
            (LibOsFlavor::Network, SandboxServiceKind::NETWORK),
            (LibOsFlavor::Diagnostics, SandboxServiceKind::DIAGNOSTICS),
        ] {
            let payload = spawn_request_payload_for_flavor(flavor).unwrap();
            let request = abi::spawn::validate_spawn_request_v1(&payload).unwrap();
            assert_eq!(request.header.runtime, RuntimeId::NATIVE);
            assert_eq!(request.header.sandbox.service_kind, service);
            assert!(request.image_bytes().is_empty());
            assert_eq!(
                request.header.integrity.policy,
                IntegrityPolicy::REQUIRE_HASH
            );
        }
    }

    #[test]
    fn absent_embedded_recovery_image_remains_unavailable() {
        assert_eq!(
            spawn_request_payload_for_flavor(LibOsFlavor::Orchestrator),
            Err(libos_common::spawn_request::SpawnBuildError::Unavailable),
        );
    }
}

mod consumer_observation_tests {
    use super::consumer_observation as obs;
    use abi::dispatch_wait as dw;
    use kagiroi_rt::dispatch_wait::QueryOutcomeV1;

    fn observed_row(sequence: u64) -> dw::DispatchWaitObservationV1 {
        let mut row = dw::DispatchWaitObservationV1::absent(1, 21_538, 0);
        row.status = dw::STATUS_OBSERVED;
        row.source = dw::SOURCE_EXACT_TARGET_SELECTION;
        row.sequence = sequence;
        row.decision_tick = 19_351;
        row.post_guard_status = dw::POST_GUARD_CURRENT_PUBLISHED;
        row.entry_status = dw::ENTRY_OBSERVED;
        row.entry_kind = dw::ENTRY_SYNC;
        row.entry_budget_kind = dw::ENTRY_BUDGET_SYSCALLS;
        row.entry_budget_remaining = 1;
        row.entry_core = 3;
        row.entry_handoff_generation = 7;
        row.entry_source_pid = 2;
        row.entry_publication_word = (9u64 << 32) | 1;
        row.entry_publication_tick = 19_351;
        row.entry_tick = 19_352;
        row.entry_elr = 0x4000_1234;
        row.entry_esr = 0x0000_0001_5600_0000;
        assert!(row.valid());
        row
    }

    fn attempted(row: &dw::DispatchWaitObservationV1) -> QueryOutcomeV1 {
        QueryOutcomeV1::Attempted {
            raw_result: dw::BYTES as i64,
            reply: row.encode().expect("valid row encodes"),
        }
    }

    fn attempt(seq: u64, tick_ms: u64, errno: i32) -> obs::HandoffAttemptV1 {
        obs::HandoffAttemptV1 {
            seq,
            tick_ms,
            target_pid: 1,
            errno,
        }
    }

    #[test]
    fn handoff_log_keeps_each_pids_own_errno_latest_and_first_error() {
        let log = obs::HandoffAttemptLogV1::new();
        assert_eq!(log.attempts(1), obs::HandoffAttemptsV1::default());
        let a = log.begin(1, 100).unwrap();
        log.finish(a, 0);
        let b = log.begin(1, 200).unwrap();
        let c = log.begin(3, 210).unwrap();
        log.finish(c, 11);
        log.finish(b, 16);
        let d = log.begin(1, 300).unwrap();
        log.finish(d, 16);
        let consumer = log.attempts(1);
        assert_eq!(consumer.latest, Some(attempt(4, 300, 16)));
        assert_eq!(consumer.first_error, Some(attempt(2, 200, 16)));
        let other = log.attempts(3);
        assert_eq!(
            other.latest.map(|a| (a.seq, a.target_pid, a.errno)),
            Some((3, 3, 11))
        );
        // An older reservation finishing late never replaces a newer result,
        // and the first errno attempt is kept.
        let e = log.begin(1, 400).unwrap();
        let f = log.begin(1, 500).unwrap();
        log.finish(f, 0);
        log.finish(e, 22);
        let consumer = log.attempts(1);
        assert_eq!(consumer.latest, Some(attempt(6, 500, 0)));
        assert_eq!(consumer.first_error, Some(attempt(2, 200, 16)));
        // Generation-bearing, zero and out-of-range PIDs are never recorded.
        assert!(log.begin(4103, 1).is_none());
        assert!(log.begin(0, 1).is_none());
        assert!(log.begin(obs::HANDOFF_ATTEMPT_SLOTS_V1 as u32, 1).is_none());
        assert_eq!(log.attempts(4103), obs::HandoffAttemptsV1::default());
    }

    #[test]
    fn handoff_errno_is_the_status_errno_before_any_error_class() {
        assert_eq!(obs::handoff_errno(&Ok(())), 0);
        for errno in [16, 11, 1, 2, 22, 5] {
            let result: kagiroi_rt::RtResult<()> = Err(kagiroi_rt::Status {
                errno,
                flags: kagiroi_rt::STATUS_FLAG_ERROR,
                trace_id: 0,
            });
            assert_eq!(obs::handoff_errno(&result), errno);
        }
    }

    #[test]
    fn dispatch_wait_query_keeps_unobserved_lost_invalid_and_read_failure_apart() {
        let sampler = obs::ConsumerSamplerV1::new();
        let classify = |outcome: QueryOutcomeV1| sampler.classify(1, &outcome);
        let class_detail = |r: obs::DispatchWaitResultV1| (r.class, r.detail, r.row.is_some());
        assert_eq!(
            class_detail(classify(QueryOutcomeV1::InvalidTarget)),
            (obs::QUERY_INVALID_TARGET_V1, 0, false)
        );
        assert_eq!(
            class_detail(classify(QueryOutcomeV1::UnsupportedAbi)),
            (obs::QUERY_UNSUPPORTED_ABI_V1, 0, false)
        );
        assert_eq!(
            class_detail(classify(QueryOutcomeV1::AbiQueryUnavailable {
                raw_result: -38
            })),
            (obs::QUERY_ABI_UNAVAILABLE_V1, 38, false)
        );
        assert_eq!(
            class_detail(classify(QueryOutcomeV1::AbiQueryUnavailable {
                raw_result: 5
            })),
            (
                obs::QUERY_ABI_UNAVAILABLE_V1 | obs::DETAIL_POSITIVE_V1,
                5,
                false
            )
        );
        // The read errno is recorded on its own, apart from any handoff errno.
        assert_eq!(
            class_detail(classify(QueryOutcomeV1::Attempted {
                raw_result: -16,
                reply: [0; dw::BYTES],
            })),
            (obs::QUERY_READ_FAILED_V1, 16, false)
        );
        assert_eq!(
            class_detail(classify(QueryOutcomeV1::Attempted {
                raw_result: dw::BYTES as i64,
                reply: [0; dw::BYTES],
            })),
            (
                obs::QUERY_REPLY_INVALID_V1 | obs::DETAIL_POSITIVE_V1,
                dw::BYTES as u32,
                false
            )
        );
        let row = observed_row(5);
        assert_eq!(
            class_detail(classify(QueryOutcomeV1::Attempted {
                raw_result: 80,
                reply: row.encode().unwrap(),
            })),
            (
                obs::QUERY_REPLY_INVALID_V1 | obs::DETAIL_POSITIVE_V1,
                80,
                false
            )
        );
        let mut foreign = observed_row(5);
        foreign.target_pid = 2;
        foreign.entry_source_pid = 3;
        foreign.entry_publication_word = (9u64 << 32) | 2;
        assert!(foreign.valid());
        assert_eq!(
            classify(attempted(&foreign)).class,
            obs::QUERY_REPLY_INVALID_V1 | obs::DETAIL_POSITIVE_V1
        );
        let absent = dw::DispatchWaitObservationV1::absent(1, 21_538, 0);
        assert_eq!(
            class_detail(classify(attempted(&absent))),
            (obs::ROW_NOT_OBSERVED_V1, 0, true)
        );
        let lost = dw::DispatchWaitObservationV1::absent(1, 21_538, 2);
        assert_eq!(
            class_detail(classify(attempted(&lost))),
            (obs::ROW_LOST_V1, 0, true)
        );
        // An unchanged sequence is reported as "no newer record" only.
        assert_eq!(classify(attempted(&row)).class, obs::ROW_FIRST_V1);
        assert_eq!(classify(attempted(&row)).class, obs::ROW_UNCHANGED_V1);
        assert_eq!(classify(attempted(&observed_row(6))).class, obs::ROW_NEW_V1);
        // A failed read in between does not reset or advance the comparison.
        classify(QueryOutcomeV1::Attempted {
            raw_result: -16,
            reply: [0; dw::BYTES],
        });
        assert_eq!(
            classify(attempted(&observed_row(6))).class,
            obs::ROW_UNCHANGED_V1
        );
    }

    #[test]
    fn encoded_sample_binds_every_field_to_one_index_within_the_bound() {
        let sampler = obs::ConsumerSamplerV1::new();
        let result = sampler.classify(1, &attempted(&observed_row(5)));
        let attempts = obs::HandoffAttemptsV1 {
            latest: Some(attempt(9, 30_000, 16)),
            first_error: Some(attempt(2, 19_400, 16)),
        };
        let (items, used) = obs::encode_sample_v1(2, attempts, 21_600, &result);
        assert_eq!(used, obs::SAMPLE_EVENTS_MAX_V1);
        assert!(items.iter().all(|item| item.target == 2));
        let codes: Vec<u32> = items.iter().map(|item| item.effect_code).collect();
        assert_eq!(codes, (0x5350_0003..=0x5350_000d).collect::<Vec<u32>>());
        let fields: Vec<(u64, u32, u32)> = items
            .iter()
            .map(|i| (i.line_seq, i.status, i.flags))
            .collect();
        assert_eq!(
            fields,
            vec![
                (9, obs::ATTEMPT_ERRNO_V1, 16),
                (30_000, 1, 9),
                (2, obs::ATTEMPT_ERRNO_V1, 16),
                (19_400, 1, 2),
                (21_600, obs::ROW_FIRST_V1, 0),
                (
                    5,
                    u32::from(dw::STATUS_OBSERVED)
                        | (u32::from(dw::SOURCE_EXACT_TARGET_SELECTION) << 16),
                    0
                ),
                (
                    19_351,
                    u32::from(dw::BLOCKED_UNKNOWN)
                        | (u32::from(dw::POST_GUARD_CURRENT_PUBLISHED) << 8)
                        | (u32::from(dw::ENTRY_OBSERVED) << 16)
                        | (u32::from(dw::ENTRY_SYNC) << 24),
                    0
                ),
                (21_538, (1 << 16) | (1 << 24), 0),
                (19_351, 2, 3),
                (19_352, 0x5600_0000, 7),
                (0x4000_1234, 0, 1),
            ]
        );
        // A read failure keeps only the handoff and query items; an absent
        // first error and a zero return stay distinct from an errno.
        let failed = sampler.classify(
            1,
            &QueryOutcomeV1::Attempted {
                raw_result: -5,
                reply: [0; dw::BYTES],
            },
        );
        let attempts = obs::HandoffAttemptsV1 {
            latest: Some(attempt(3, 40, 0)),
            first_error: None,
        };
        let (items, used) = obs::encode_sample_v1(0, attempts, 41, &failed);
        assert_eq!(used, 5);
        let fields: Vec<(u32, u64, u32, u32)> = items[..used]
            .iter()
            .map(|i| (i.effect_code, i.line_seq, i.status, i.flags))
            .collect();
        assert_eq!(
            fields,
            vec![
                (
                    obs::HANDOFF_ATTEMPT_EFFECT_CODE_V1,
                    3,
                    obs::ATTEMPT_RETURNED_ZERO_V1,
                    0
                ),
                (obs::HANDOFF_ATTEMPT_TICK_EFFECT_CODE_V1, 40, 1, 3),
                (
                    obs::HANDOFF_FIRST_ERROR_EFFECT_CODE_V1,
                    0,
                    obs::ATTEMPT_NONE_V1,
                    0
                ),
                (obs::HANDOFF_FIRST_ERROR_TICK_EFFECT_CODE_V1, 0, 0, 0),
                (
                    obs::DISPATCH_WAIT_QUERY_EFFECT_CODE_V1,
                    41,
                    obs::QUERY_READ_FAILED_V1,
                    5
                ),
            ]
        );
    }

    #[test]
    fn consumer_sample_index_is_bounded() {
        let sampler = obs::ConsumerSamplerV1::new();
        let taken: Vec<u32> = (0..32).filter_map(|_| sampler.next_index()).collect();
        assert_eq!(taken, (0..obs::SAMPLE_MAX_V1).collect::<Vec<u32>>());
    }

    #[test]
    fn dispatch_query_record_keeps_the_callers_sample_time() {
        // Exercise the production encoder, including a failed query. A zero
        // timestamp is still the caller's observation, not a clock-read cue.
        for now_ms in [0, 21_600, u64::MAX] {
            for outcome in [attempted(&observed_row(5)), QueryOutcomeV1::UnsupportedAbi] {
                let sampler = obs::ConsumerSamplerV1::new();
                let result = sampler.classify(1, &outcome);
                let (items, used) =
                    obs::encode_sample_v1(0, obs::HandoffAttemptsV1::default(), now_ms, &result);
                let query: Vec<_> = items[..used]
                    .iter()
                    .filter(|item| item.effect_code == obs::DISPATCH_WAIT_QUERY_EFFECT_CODE_V1)
                    .collect();
                assert_eq!(query.len(), 1);
                assert_eq!(query[0].line_seq, now_ms);
                assert_eq!(query[0].status, result.class);
            }
        }
    }
}

// The Codex trail and the JSON reader it shares with the guest's
// `codex exec --json` parser above.
#[allow(dead_code)]
#[path = "../src/util/json_cursor.rs"]
mod json_cursor;
/// The trail reads `crate::util::json_cursor`, as in the guest.
mod util {
    pub(crate) use super::json_cursor;
}
#[allow(dead_code)]
#[path = "../src/ui/codex_trail/mod.rs"]
mod codex_trail;
#[path = "support/codex_trail_tests.rs"]
mod codex_trail_tests;
