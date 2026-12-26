//! Actual allocation-free Kernel reader/writer core -> production status
//! classification -> retained ProjectionOwner -> parent protocol. Only the
//! hardware mapping callback and EventTx I/O are modeled, never a raw EBUSY.
use super::*;
use abi::{eventtx::*, input_lifecycle::InputLifecycleGrantV1, proof::Digest256};
use libos_common::input_lifecycle::{ParentInputLifecycleV1, ParentPhaseV1};

#[allow(
    dead_code,
    reason = "test bridge imports the actual core; unrelated core APIs have their own corpus"
)]
mod actual_access {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../kernel/src/sched/execution_user_access_core.rs"
    ));
    const ROOT: u64 = 0x4000_0000;
    const INCARNATION: u64 = 11;
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../kernel/src/memory/endpoint_mmio_admission.rs"
    ));
    const REVISION: u64 = 7;
    const ONLINE: u64 = 0b11;
    const TOPOLOGY: u64 = 3;
    type Core = ExecutionUserAccessCoreV1<4, 2>;

    pub(super) struct Admission<'a> {
        core: &'a Core,
        pid: u32,
        initial: ExecutionUserAccessRootIdentityV1,
        reader: Option<ExecutionUserAccessReaderOwnerV1<'a, 4, 2>>,
        pub(super) mapping_calls: usize,
    }
    pub(super) fn with_core(pid: u32, test: impl FnOnce(&mut Admission<'_>)) {
        let core = Core::new();
        let initial = core.register_root(ROOT, INCARNATION).unwrap();
        test(&mut Admission {
            core: &core,
            pid,
            initial,
            reader: None,
            mapping_calls: 0,
        });
    }
    impl Admission<'_> {
        pub(super) fn generation(&self) -> u64 {
            self.core
                .observe_root(ROOT, INCARNATION)
                .unwrap()
                .gate_generation()
        }
        pub(super) fn hold_reader(&mut self) {
            assert!(self.reader.is_none());
            self.reader = Some(
                self.core
                    .try_acquire_reader(
                        self.core.observe_root(ROOT, INCARNATION).unwrap(),
                        self.pid,
                        REVISION,
                        1,
                        ONLINE,
                        TOPOLOGY,
                    )
                    .unwrap(),
            );
        }
        pub(super) fn release_reader(&mut self) {
            self.reader.take().unwrap().release_on_core(1).unwrap();
        }
        pub(super) fn stale_status(&mut self) -> isize {
            let result = PrepareExecutionUserAccessExclusiveErrorV1::from_writer_attempt(
                self.core
                    .try_acquire_writer(self.initial, self.pid, REVISION, 0, ONLINE, TOPOLOGY),
            );
            match result {
                Err(error @ PrepareExecutionUserAccessExclusiveErrorV1::StaleGateGeneration) => {
                    endpoint_unproject_capture_status(Some(error))
                }
                _ => panic!("an old gate generation must be rejected before unprojection"),
            }
        }
        pub(super) fn unproject(&mut self) -> isize {
            let root = self.core.observe_root(ROOT, INCARNATION).unwrap();
            match PrepareExecutionUserAccessExclusiveErrorV1::from_writer_attempt(
                self.core
                    .try_acquire_writer(root, self.pid, REVISION, 0, ONLINE, TOPOLOGY),
            ) {
                Err(error) => endpoint_unproject_capture_status(Some(error)),
                Ok(owner) => {
                    self.mapping_calls += 1;
                    owner
                        .release_on_core(0)
                        .expect("explicit exact writer release");
                    0
                }
            }
        }
    }
}

fn parent(root: CapToken) -> (ParentInputLifecycleV1, EventTxObserveReplyV1) {
    let grant = InputLifecycleGrantV1 {
        version: 1,
        size: 88,
        grantor_pid: 1,
        target_pid: 2,
        request_signal: CapToken {
            res_id: 0xd0000011,
            rights: 2,
            mac: 3,
        },
        completion_read: CapToken {
            res_id: 0xd0000012,
            rights: 1,
            mac: 4,
        },
        binding_set_digest: Digest256::from_bytes([7; 32]),
        ..Default::default()
    };
    let full = (abi::capability::Rights::R
        | abi::capability::Rights::W
        | abi::capability::Rights::D
        | abi::capability::Rights::S)
        .bits();
    let sources = [grant.request_signal, grant.completion_read].map(|cap| CapToken {
        rights: full,
        ..cap
    });
    let baseline = EventTxObserveReplyV1 {
        version: 1,
        size: 112,
        capability: sources[0],
        resource_incarnation: 7,
        publication_epoch: 9,
        stats: EventTxStatsV1 {
            version: 1,
            event_id: 0x11,
            owner_pid: 1,
            target_pid: 1,
            rate: 1,
            burst: 1,
            tokens: 1,
            active_events: 1,
            ..Default::default()
        },
        ..Default::default()
    };
    let parent = ParentInputLifecycleV1::from_prepared(grant, sources, baseline).unwrap();
    parent.bind_created_root(root).unwrap();
    parent
        .publish_with(|request| {
            libos_common::eventtx::EventTxProjectionEffectV1::Complete(Some(
                EventTxProjectionReplyV1 {
                    version: 1,
                    size: 32,
                    capability: if request.rights == 2 {
                        grant.request_signal
                    } else {
                        grant.completion_read
                    },
                    publication_epoch: 20 + request.rights as u64,
                    ..Default::default()
                },
            ))
        })
        .unwrap();
    (
        parent,
        EventTxObserveReplyV1 {
            stats: EventTxStatsV1 {
                signals_total: 1,
                ..baseline.stats
            },
            ..baseline
        },
    )
}

fn exact_request(owner: &EndpointProjectionOwner, op: &Operation, root: CapToken) -> usize {
    let Operation::Unproject(request) = op else {
        panic!("retirement operation")
    };
    assert!(request.canonical());
    assert_eq!(request.target_root, root);
    assert_eq!(request.iommu_root, owner.operands.root());
    let slot = (0..owner.operands.member_count())
        .find(|&slot| owner.operands.member(slot).unwrap().0.capability == request.endpoint)
        .unwrap();
    assert_eq!(
        request.generation,
        owner.owned.lock().descriptors[slot].unwrap().generation
    );
    slot
}

mod contract_tests {
    use super::*;

    #[test]
    fn finite_real_reader_must_not_permanently_quarantine_parent_retirement() {
        use core::cell::Cell;
        use libos_common::input_parent_service_diagnostic as d;
        let (plan, root, projection) = fixture();
        projection.bind_created_root(root, &plan).unwrap();
        projection.project_all_with(modeled_outcome).unwrap();
        let held = projection.owned.lock().descriptors;
        let (parent, stop) = parent(root);
        let memory = d::Memory::new();
        let signals = Cell::new(0);
        let mut successes = [0; INPUT.count];
        actual_access::with_core(projection.target_pid(), |access| {
            // Retire only the highest member in this service. The original Root,
            // endpoint and descriptor generation select every actual attempt.
            let a = memory.attempt();
            let first = parent.poll_and_retire_with(
                |_| Ok(stop),
                |actual_root| {
                    assert_eq!(actual_root, root);
                    projection
                        .retire_observed_with(
                            &a,
                            |op| {
                                let slot = exact_request(&projection, op, root);
                                assert_eq!(slot, 1);
                                let status = access.unproject();
                                if status == 0 {
                                    successes[slot] += 1;
                                }
                                Outcome {
                                    status,
                                    descriptor: Default::default(),
                                }
                            },
                            || None,
                        )
                        .map_err(|_| libos_common::Error::IOError)
                },
                |_| {
                    signals.set(signals.get() + 1);
                    Ok(())
                },
            );
            a.finish(first);
            assert_eq!(first, Ok(false));
            assert_eq!(access.mapping_calls, 1);
            assert_eq!(signals.get(), 0);
            assert_eq!(parent.phase(), ParentPhaseV1::RetirePending);

            access.hold_reader();
            // More deferrals than the whole 2N+N successful-operation budget.
            // No arbitrary small count turns a finite reader into permanent failure.
            for _ in 0..16 {
                let generation = access.generation();
                let a = memory.attempt();
                let result = parent.poll_and_retire_with(
                    |_| panic!("the original STOP observation is retained"),
                    |actual_root| {
                        assert_eq!(actual_root, root);
                        projection
                            .retire_observed_with(
                                &a,
                                |op| {
                                    assert_eq!(exact_request(&projection, op, root), 0);
                                    assert_eq!(
                                        projection
                                            .retire_exact_with(|_| panic!("concurrent admission")),
                                        Err(ProjectionError::NotReady)
                                    );
                                    assert_eq!(
                                        parent.poll_and_retire_with(
                                            |_| panic!("concurrent observe"),
                                            |_| panic!("concurrent retirement"),
                                            |_| panic!("concurrent ACK")
                                        ),
                                        Err(libos_common::Error::PermissionDenied)
                                    );
                                    Outcome {
                                        status: access.unproject(),
                                        descriptor: Default::default(),
                                    }
                                },
                                || None,
                            )
                            .map_err(|_| libos_common::Error::IOError)
                    },
                    |_| {
                        signals.set(signals.get() + 1);
                        Ok(())
                    },
                );
                a.finish(result);
                assert_eq!(result, Ok(false));
                assert_eq!(
                    access.mapping_calls, 1,
                    "no new mapping mutation on ReadersActive"
                );
                assert_eq!(access.generation(), generation + 1);
                let state = projection.owned.lock();
                assert_eq!(state.target_root, Some(root));
                assert_eq!(
                    state.descriptors[0].unwrap().generation,
                    held[0].unwrap().generation
                );
                assert!(state.descriptors[1].is_none());
                assert!(state.pending.is_none());
                assert_eq!(state.completed_calls, 5);
                assert_eq!(state.phase, Phase::Retiring);
                assert_eq!(signals.get(), 0);
            }
            access.release_reader();
            let a = memory.attempt();
            let complete = parent.poll_and_retire_with(
                |_| panic!("STOP is not observed again"),
                |_| {
                    projection
                        .retire_observed_with(
                            &a,
                            |op| {
                                let slot = exact_request(&projection, op, root);
                                assert_eq!(slot, 0);
                                let status = access.unproject();
                                if status == 0 {
                                    successes[slot] += 1;
                                }
                                Outcome {
                                    status,
                                    descriptor: Default::default(),
                                }
                            },
                            || None,
                        )
                        .map_err(|_| libos_common::Error::IOError)
                },
                |_| {
                    assert!(projection.is_retired());
                    signals.set(signals.get() + 1);
                    Ok(())
                },
            );
            a.finish(complete);
            assert_eq!(complete, Ok(true));
            assert_eq!(access.mapping_calls, 2);
            assert_eq!(signals.get(), 1);
            assert_eq!(successes, [1, 1]);
            let state = projection.owned.lock();
            assert_eq!(state.completed_calls, 6);
            assert_eq!(state.calls, 22);
            drop(state);
            assert_eq!(parent.phase(), ParentPhaseV1::Completed);
            assert_eq!(
                parent.poll_and_retire_with(
                    |_| panic!("completed observation replay"),
                    |_| panic!("completed retirement replay"),
                    |_| panic!("completed ACK replay"),
                ),
                Ok(true)
            );
            let snapshot = d::decode(&memory.snapshot()).unwrap();
            assert_eq!(snapshot.first_terminal_owner_error, None);
            assert_eq!(snapshot.loss, 0);
        });
    }

    #[test]
    fn stale_writer_busy_and_unexpected_status_keep_unknown_custody() {
        actual_access::with_core(2, |access| {
            assert_eq!(access.unproject(), 0);
            let stale = access.stale_status();
            assert_eq!(stale, -abi::errno::EBUSY);
            for status in [stale, -abi::errno::EIO, 1, isize::MIN] {
                let (plan, root, projection) = fixture();
                projection.bind_created_root(root, &plan).unwrap();
                projection.project_all_with(modeled_outcome).unwrap();
                let (parent, stop) = parent(root);
                assert!(
                    parent
                        .poll_and_retire_with(
                            |_| Ok(stop),
                            |_| projection
                                .retire_exact_with(|op| {
                                    exact_request(&projection, op, root);
                                    Outcome {
                                        status,
                                        descriptor: Default::default(),
                                    }
                                })
                                .map_err(|_| libos_common::Error::IOError),
                            |_| panic!("unknown ACK"),
                        )
                        .is_err()
                );
                assert_eq!(projection.owned.lock().phase, Phase::Quarantined);
                assert_eq!(parent.phase(), ParentPhaseV1::Quarantined);
                assert!(
                    parent
                        .poll_and_retire_with(
                            |_| panic!("unknown observation replay"),
                            |_| panic!("unknown mutation replay"),
                            |_| panic!("unknown ACK replay"),
                        )
                        .is_err()
                );
            }
        });
    }

    #[test]
    fn unfinished_retirement_and_admission_overflow_never_reopen_the_owner() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let (plan, root, projection) = fixture();
        projection.bind_created_root(root, &plan).unwrap();
        projection.project_all_with(modeled_outcome).unwrap();
        let (parent, stop) = parent(root);
        let unwound = catch_unwind(AssertUnwindSafe(|| {
            parent.poll_and_retire_with(
                |_| Ok(stop),
                |_| {
                    projection
                        .retire_exact_with(|op| {
                            exact_request(&projection, op, root);
                            panic!("unreturned mutation");
                        })
                        .map_err(|_| libos_common::Error::IOError)
                },
                |_| panic!("unreturned ACK"),
            )
        }));
        assert!(unwound.is_err());
        assert_eq!(parent.phase(), ParentPhaseV1::Quarantined);
        let held = projection.owned.lock();
        assert_eq!(held.phase, Phase::Quarantined);
        assert!(held.pending.is_some());
        assert!(!held.retirement_call_active);
        assert_eq!(held.descriptors.iter().flatten().count(), 2);
        drop(held);
        assert!(
            projection
                .retire_exact_with(|_| panic!("unreturned replay"))
                .is_err()
        );
        for exhausted in [false, true] {
            let (plan, root, owner) = fixture();
            owner.bind_created_root(root, &plan).unwrap();
            owner.project_all_with(modeled_outcome).unwrap();
            if exhausted {
                owner.owned.lock().completed_calls = 6;
            } else {
                owner.owned.lock().calls = u32::MAX;
            }
            assert_eq!(
                owner.retire_exact_with(|_| panic!("pre-call accounting rejection")),
                Err(ProjectionError::Replay)
            );
            assert_eq!(owner.owned.lock().descriptors.iter().flatten().count(), 2);
        }
    }

    #[test]
    fn unproject_pending_tag_is_unknown_for_project_and_query() {
        for query in [false, true] {
            let (plan, root, owner) = fixture();
            owner.bind_created_root(root, &plan).unwrap();
            assert_eq!(
                owner.project_all_with(|op| {
                    let mut result = modeled_outcome(op);
                    if matches!(op, Operation::Query(_)) == query {
                        result.status = mmio::UNPROJECT_DEFERRED_READERS_ACTIVE;
                    }
                    result
                }),
                Err(ProjectionError::Unknown {
                    operation: if query {
                        mmio::QUERY_TARGET
                    } else {
                        mmio::PROJECT
                    },
                    status: mmio::UNPROJECT_DEFERRED_READERS_ACTIVE
                })
            );
            assert_eq!(owner.owned.lock().phase, Phase::Quarantined);
            assert!(
                owner
                    .retire_exact_with(|_| panic!("foreign operation status cannot be retried"))
                    .is_err()
            );
        }
    }
}
