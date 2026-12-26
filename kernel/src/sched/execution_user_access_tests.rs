// Only the kernel host harness owns this corpus. Other tests import the core directly.
include!("execution_user_access_core.rs");

mod tests {
    use super::*;
    use std::cell::Cell;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::rc::Rc;

    const ROOT: u64 = 0x4000_0000;
    const PID: u32 = 0x0001_002a;
    const INCARNATION: u64 = 11;
    const REVISION: u64 = 7;
    const TOPOLOGY: u64 = 3;
    const ONLINE: u64 = 0b11;
    type Core = ExecutionUserAccessCoreV1<4, 2>;

    #[derive(Debug)]
    struct DropProbe(Rc<Cell<usize>>);

    impl Drop for DropProbe {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    fn never_waits() {
        panic!("this unregister has no finite peer owner to wait for");
    }

    fn core_and_root() -> (Core, ExecutionUserAccessRootIdentityV1) {
        let core = Core::new();
        let root = core
            .register_root(ROOT, INCARNATION)
            .expect("register root");
        (core, root)
    }

    fn exit_writer(
        core: &Core,
        root: ExecutionUserAccessRootIdentityV1,
    ) -> ExecutionUserAccessWriterOwnerV1<'_, 4, 2> {
        PrepareExecutionUserAccessExclusiveErrorV1::from_writer_attempt(
            core.try_acquire_writer(root, PID, REVISION, 0, ONLINE, TOPOLOGY),
        )
        .unwrap()
    }

    #[test]
    fn last_exit_never_exposes_retiring_root_to_a_reader() {
        let (core, root) = core_and_root();
        let mut reader = None;
        let result = exit_writer(&core, root).retire_on_core(0, None, never_waits, || {
            if let Ok(seen) = core.observe_root(ROOT, INCARNATION) {
                reader = core
                    .try_acquire_reader(seen, PID, REVISION, 1, ONLINE, TOPOLOGY)
                    .ok();
            }
        });
        let entered = reader.is_some();
        if let Some(reader) = reader {
            reader.release_on_core(1).unwrap();
        }
        assert!(
            !entered,
            "a reader got the departing address space after release"
        );
        result.unwrap();
        assert_eq!(
            core.observe_root(ROOT, INCARNATION),
            Err(ExecutionUserAccessErrorV1::UnknownRoot)
        );
        assert_eq!(
            core.register_root(ROOT, INCARNATION + 1)
                .unwrap()
                .gate_generation(),
            root.gate_generation() + 1
        );
    }

    #[test]
    fn last_exit_never_exposes_retiring_root_to_a_writer() {
        let core = Core::new();
        let (first, _) = core
            .register_root_with_created_cohort(ROOT, INCARNATION, PID, 19)
            .unwrap();
        let cohort = core
            .retain_cohort_registration_exact(first, PID, 19)
            .unwrap();
        let root = exit_writer(&core, first).release_on_core(0).unwrap();
        let mut writer = None;
        let result = exit_writer(&core, root).retire_on_core(0, Some(cohort), never_waits, || {
            if let Ok(seen) = core.observe_root(ROOT, INCARNATION) {
                writer = PrepareExecutionUserAccessExclusiveErrorV1::from_writer_attempt(
                    core.try_acquire_writer(seen, PID, REVISION, 1, ONLINE, TOPOLOGY),
                )
                .ok();
            }
        });
        let entered = writer.is_some();
        if let Some(writer) = writer {
            writer.release_on_core(1).unwrap();
        }
        assert!(
            !entered,
            "a writer got the departing address space after release"
        );
        result.unwrap();
        assert_eq!(
            core.observe_cohort_registration_exact(cohort),
            Err(ExecutionUserAccessErrorV1::UnknownRoot)
        );
        assert_eq!(
            core.register_root(ROOT, INCARNATION + 1).unwrap().slot,
            root.slot
        );
    }

    #[test]
    fn last_exit_leaves_preparing_to_its_owner_and_invalidates_old_lookups() {
        let (core, root) = core_and_root();
        let peer = &core.core_claims[1];
        let replacement = Cell::new(None);
        let stale = core.try_acquire_reader_with_initial_hook(
            root,
            PID,
            REVISION,
            1,
            ONLINE,
            TOPOLOGY,
            || {
                peer.claim_status
                    .store(CLAIM_SLOT_PREPARING, Ordering::Release);
                peer.initialize_preparing_identity(
                    PID,
                    ROOT,
                    INCARNATION,
                    REVISION,
                    root.gate_generation,
                    TOPOLOGY,
                );
                exit_writer(&core, root)
                    .retire_on_core(0, None, never_waits, || {})
                    .unwrap();
                assert_eq!(
                    peer.claim_status.load(Ordering::Acquire),
                    CLAIM_SLOT_PREPARING
                );
                let next = core.register_root(ROOT, INCARNATION + 1).unwrap();
                assert_eq!(next.slot, root.slot);
                replacement.set(Some(next));
                clear_prepared_claim_exact(&core.roots[root.slot], peer);
            },
        );
        assert!(matches!(
            stale,
            Err(ExecutionUserAccessErrorV1::StaleRootGeneration)
        ));
        assert!(core.core_slot_is_empty(1));
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            PHASE_OPEN
        );
        exit_writer(&core, replacement.get().unwrap())
            .release_on_core(0)
            .unwrap();
    }

    #[test]
    fn last_exit_keeps_gate_exclusive_until_registry_is_available() {
        let (core, root) = core_and_root();
        let owner = exit_writer(&core, root);
        let deferred = match core.observe_return_admission_gate(root).unwrap() {
            ExecutionUserReturnAdmissionGateObservationV1::WriterActive(wait) => wait,
            _ => panic!("return must defer"),
        };
        let mut busy = Some(RootRegistryGuardV1::try_acquire(&core.root_registry_guard).unwrap());
        owner
            .retire_on_core(
                0,
                None,
                || {
                    assert_eq!(
                        deferred.poll_exact_open(),
                        Ok(ExecutionUserReturnAdmissionDeferredPollV1::WriterActive)
                    );
                    assert!(matches!(
                        core.try_acquire_reader(root, PID, REVISION, 1, ONLINE, TOPOLOGY),
                        Err(ExecutionUserAccessErrorV1::GateClosed)
                    ));
                    assert!(matches!(
                        core.try_acquire_writer(root, PID, REVISION, 1, ONLINE, TOPOLOGY),
                        Err(ExecutionUserAccessErrorV1::GateClosed)
                    ));
                    drop(busy.take().expect("only the registry can delay retirement"));
                },
                || {},
            )
            .unwrap();
        assert!(busy.is_none());
        assert_eq!(
            deferred.poll_exact_open(),
            Err(ExecutionUserAccessErrorV1::UnknownRoot)
        );
        assert!(core.core_slot_is_empty(0) && core.core_slot_is_empty(1));
    }

    #[test]
    fn last_exit_rejects_stale_pair_prefix_without_touching_successor() {
        let (core, root) = core_and_root();
        let other = core.register_root(ROOT + 4096, INCARNATION + 2).unwrap();
        let stale = core.try_acquire_writer_pair_with_hooks(
            [(root, PID, REVISION), (other, PID + 1, REVISION)],
            1,
            ONLINE,
            TOPOLOGY,
            || {
                exit_writer(&core, root)
                    .retire_on_core(0, None, never_waits, || {})
                    .unwrap();
                assert_eq!(
                    core.register_root(ROOT, INCARNATION + 1).unwrap().slot,
                    root.slot
                );
            },
            || panic!("stale pair obtained its first member"),
        );
        assert!(matches!(
            stale,
            Err(ExecutionUserAccessErrorV1::IncarnationMismatch)
        ));
        assert!(core.core_slot_is_empty(1));
        for claim in &core.writer_batch_members[1] {
            assert_eq!(claim.claim_status.load(Ordering::Acquire), CLAIM_SLOT_EMPTY);
        }
        for slot in [root.slot, other.slot] {
            assert_eq!(core.roots[slot].writer_nonce.load(Ordering::Acquire), 0);
            assert_eq!(core.roots[slot].control.load(Ordering::Acquire), PHASE_OPEN);
        }
        let next = core.observe_root(ROOT, INCARNATION + 1).unwrap();
        exit_writer(&core, next).release_on_core(0).unwrap();
    }

    #[test]
    fn last_exit_refuses_foreign_cpu_or_cohort_without_reopening() {
        let core = Core::new();
        let (root, _) = core
            .register_root_with_created_cohort(ROOT, INCARNATION, PID, 19)
            .unwrap();
        let exact = core
            .retain_cohort_registration_exact(root, PID, 19)
            .unwrap();
        let mut owner = exit_writer(&core, root);
        let wrong = ExecutionUserAccessCohortRegistrationV1 {
            root_generation: 20,
            ..exact
        };
        for (cpu, binding) in [(0, None), (1, Some(exact)), (0, Some(wrong))] {
            let (_, retained) = owner
                .retire_on_core(cpu, binding, never_waits, || panic!("unexpected release"))
                .unwrap_err();
            assert!(retained.matches_live());
            owner = retained;
        }
        owner
            .retire_on_core(0, Some(exact), never_waits, || {})
            .unwrap();
        assert!(core.observe_root(ROOT, INCARNATION).is_err());
    }

    #[test]
    fn nonwaiting_writer_preserves_core_gate_and_stale_refusals_before_copy() {
        use PrepareExecutionUserAccessExclusiveErrorV1 as Failure;
        let (core, root) = core_and_root();
        let attempt = |root, cpu| {
            Failure::from_writer_attempt(
                core.try_acquire_writer(root, PID, REVISION, cpu, ONLINE, TOPOLOGY),
            )
        };
        let reader = core
            .try_acquire_reader(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .unwrap();
        assert_eq!(attempt(root, 0).err(), Some(Failure::CoreSlotBusy));
        reader.release_on_core(0).unwrap();
        let writer = attempt(root, 0).unwrap();
        assert_eq!(attempt(root, 1).err(), Some(Failure::GateClosed));
        let current = writer.release_on_core(0).unwrap();
        assert_eq!(attempt(root, 1).err(), Some(Failure::StaleGateGeneration));
        attempt(current, 1).unwrap().release_on_core(1).unwrap();
        let current = core.observe_root(ROOT, INCARNATION).unwrap();
        core.core_claims[0]
            .claim_status
            .store(CLAIM_QUARANTINED | 1, Ordering::Release);
        assert_eq!(attempt(current, 0).err(), Some(Failure::Busy));
    }

    #[test]
    fn quiescent_reader_waits_for_real_writer_then_acquires_a_real_reader() {
        let (core, root) = core_and_root();
        // The native harness includes the actual generic address mirror. Its
        // fresh-generation lifetime pin is not an execution-access reader.
        let identities =
            crate::execution_address_identity_core::ExecutionAddressIdentityMirrorV1::<1>::new();
        assert!(identities.publish(0, PID, root.root, REVISION));
        let fresh_pin = identities.pin_exact(0, PID, root.root, REVISION).unwrap();
        let ExecutionUserAccessWriterAttemptV1::Acquired(writer) = core
            .try_acquire_writer(root, PID + 1, REVISION, 1, ONLINE, TOPOLOGY)
            .unwrap()
        else {
            panic!("writer")
        };
        assert!(matches!(
            core.try_acquire_reader_with_admission(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                |_, _| true,
            ),
            Err(ExecutionUserAccessErrorV1::GateClosed)
        ));
        let mut writer = Some(writer);
        let waits = Cell::new(0);
        let reader = core
            .acquire_reader_after_exact_writer(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                |_, _| true,
                || {
                    assert!(core.core_slot_is_empty(0));
                    assert!(fresh_pin.revalidate());
                    waits.set(waits.get() + 1);
                    writer.take().unwrap().release_on_core(1).unwrap();
                },
            )
            .unwrap();
        assert_eq!(waits.get(), 1);
        assert_eq!(reader.identity.gate_generation, root.gate_generation + 1);
        assert_eq!(core.roots[root.slot].control.load(Ordering::Acquire), 1);
        reader.release_on_core(0).unwrap();
        assert!(fresh_pin.revalidate());
        assert!(fresh_pin.release_exact().is_ok());
        assert!(core.core_slot_is_empty(0) && core.core_slot_is_empty(1));
    }

    #[test]
    fn quiescent_reader_does_not_wait_for_return_only_barrier() {
        let (core, root) = core_and_root();
        let pending = core
            .try_begin_pending_writer(root, PID + 1, REVISION, 1, ONLINE, TOPOLOGY)
            .unwrap();
        let reader = core
            .acquire_reader_after_exact_writer(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                |_, _| true,
                || panic!("kernel reader is permitted during Pending"),
            )
            .unwrap();
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            RETURN_BARRIER | 1
        );
        reader.release_on_core(0).unwrap();
        pending.cancel_on_core(1).unwrap();
    }

    #[test]
    fn quiescent_reader_never_waits_on_own_claim_or_unattributed_closed_gate() {
        let (core, root) = core_and_root();
        let held = core
            .try_acquire_reader(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .unwrap();
        assert!(matches!(
            core.acquire_reader_after_exact_writer(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                |_, _| true,
                || panic!("own claim is not a waitable writer"),
            ),
            Err(ExecutionUserAccessErrorV1::CoreSlotBusy)
        ));
        held.release_on_core(0).unwrap();
        core.roots[root.slot]
            .control
            .store(PHASE_CLOSING, Ordering::Release);
        assert!(matches!(
            core.acquire_reader_after_exact_writer(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                |_, _| true,
                || panic!("unobserved owner is not a waitable writer"),
            ),
            Err(ExecutionUserAccessErrorV1::ExactOwnerLost)
        ));
        assert!(core.core_slot_is_empty(0));
        core.roots[root.slot]
            .control
            .store(PHASE_QUARANTINED, Ordering::Release);
        assert!(matches!(
            core.acquire_reader_after_exact_writer(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                |_, _| true,
                || panic!("quarantine cannot be retried"),
            ),
            Err(ExecutionUserAccessErrorV1::Quarantined)
        ));
    }

    #[test]
    fn quiescent_reader_rejects_root_reuse_after_writer_completion() {
        let (core, root) = core_and_root();
        let ExecutionUserAccessWriterAttemptV1::Acquired(first) = core
            .try_acquire_writer(root, PID + 1, REVISION, 1, ONLINE, TOPOLOGY)
            .unwrap()
        else {
            panic!("writer")
        };
        let mut writer = Some(first);
        assert!(matches!(
            core.acquire_reader_after_exact_writer(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                |_, _| true,
                || {
                    writer.take().unwrap().release_on_core(1).unwrap();
                    core.unregister_root(core.observe_root(ROOT, INCARNATION).unwrap())
                        .unwrap();
                    core.register_root(ROOT, INCARNATION + 1).unwrap();
                },
            ),
            Err(ExecutionUserAccessErrorV1::IncarnationMismatch)
        ));
        assert!(core.core_slot_is_empty(0) && core.core_slot_is_empty(1));
    }

    #[test]
    fn quiescent_reader_preserves_external_rejection_after_writer_completion() {
        let (core, root) = core_and_root();
        let ExecutionUserAccessWriterAttemptV1::Acquired(first) = core
            .try_acquire_writer(root, PID + 1, REVISION, 1, ONLINE, TOPOLOGY)
            .unwrap()
        else {
            panic!("writer")
        };
        let mut writer = Some(first);
        let allowed = Cell::new(true);
        assert!(matches!(
            core.acquire_reader_after_exact_writer(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                |_, _| allowed.get(),
                || {
                    writer.take().unwrap().release_on_core(1).unwrap();
                    allowed.set(false);
                },
            ),
            Err(ExecutionUserAccessErrorV1::InvalidIdentity)
        ));
        assert!(core.core_slot_is_empty(0) && core.core_slot_is_empty(1));
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            PHASE_OPEN
        );
    }

    #[test]
    fn only_online_active_el0_peers_of_the_pending_root_receive_a_kick() {
        let core = ExecutionUserAccessCoreV1::<4, 4>::new();
        let root = core.register_root(ROOT, INCARNATION).unwrap();
        let other = core.register_root(ROOT + 0x1000, INCARNATION + 1).unwrap();
        let online = 0b1111;
        for (index, address) in [(1, root), (2, other)] {
            core.try_reserve_return(
                address,
                PID + index as u32,
                REVISION,
                index,
                online,
                TOPOLOGY,
            )
            .unwrap()
            .publish_active_on_core_infallible(index, online, TOPOLOGY);
        }
        let copy = core
            .try_acquire_reader(root, PID + 3, REVISION, 3, online, TOPOLOGY)
            .unwrap();
        let mut pending = core
            .try_begin_pending_writer(root, PID, REVISION, 0, online, TOPOLOGY)
            .unwrap();
        assert_eq!(pending.active_el0_peer_mask(online), 0b0010);
        assert_eq!(pending.active_el0_peer_mask(0b1101), 0);
        assert!(matches!(
            pending.try_promote_on_core(0).unwrap(),
            ExecutionUserAccessPendingPollV1::Pending { readers: 2 }
        ));
        for (index, address) in [(1, root), (2, other)] {
            let pid = PID + index as u32;
            let nonce = core
                .active_return_nonce_exact(
                    pid,
                    address.root,
                    address.address_space_incarnation,
                    REVISION,
                    index,
                )
                .unwrap();
            core.release_active_return_on_entry(
                pid,
                address.root,
                address.address_space_incarnation,
                REVISION,
                index,
                nonce,
            )
            .unwrap();
        }
        assert_eq!(pending.active_el0_peer_mask(online), 0);
        assert!(matches!(
            pending.try_promote_on_core(0).unwrap(),
            ExecutionUserAccessPendingPollV1::Pending { readers: 1 }
        ));
        copy.release_on_core(3).unwrap();
        let ExecutionUserAccessPendingPollV1::Acquired(writer) =
            pending.try_promote_on_core(0).unwrap()
        else {
            panic!("actual last reader release must permit promotion")
        };
        writer.release_on_core(0).unwrap();
    }

    #[test]
    fn pending_writer_bars_only_new_returns_and_drains_real_kernel_readers() {
        let (core, root) = core_and_root();
        let reader = core
            .try_acquire_reader(root, PID + 1, REVISION, 1, ONLINE, TOPOLOGY)
            .unwrap();
        let mut pending = core
            .try_begin_pending_writer(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .unwrap();
        assert_eq!(pending.identity().full_pid(), PID);
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            RETURN_BARRIER | 1
        );
        assert!(matches!(
            pending.try_promote_on_core(0),
            Ok(ExecutionUserAccessPendingPollV1::Pending { readers: 1 })
        ));
        reader.release_on_core(1).unwrap();
        let deferred = match core
            .try_reserve_return_admission(root, PID + 1, REVISION, 1, ONLINE, TOPOLOGY)
            .unwrap()
        {
            ExecutionUserReturnAdmissionAttemptV1::ReturnAdmissionDeferred { writer, .. } => writer,
            _ => panic!("post-barrier return cannot reserve a reader"),
        };
        assert_eq!(deferred.writer, pending.identity());
        assert_eq!(
            core.unregister_root(root),
            Err(ExecutionUserAccessErrorV1::GateClosed)
        );
        let reader = core
            .try_acquire_reader(root, PID + 1, REVISION, 1, ONLINE, TOPOLOGY)
            .unwrap();
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            RETURN_BARRIER | 1
        );
        reader.release_on_core(1).unwrap();
        let writer = match pending.try_promote_on_core(0).unwrap() {
            ExecutionUserAccessPendingPollV1::Acquired(owner) => owner,
            _ => panic!("zero real readers permits exclusive promotion"),
        };
        assert_eq!(writer.writer_nonce(), deferred.writer.claim_nonce());
        assert!(matches!(
            core.try_acquire_reader(root, PID + 1, REVISION, 1, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::GateClosed)
        ));
        let refreshed = writer.release_on_core(0).unwrap();
        assert_eq!(
            deferred.poll_exact_open(),
            Ok(ExecutionUserReturnAdmissionDeferredPollV1::ExactOpen {
                refreshed_root: refreshed
            })
        );
        core.unregister_root(refreshed).unwrap();
    }

    #[test]
    fn pending_return_cas_orders_barrier_before_or_after_actual_reservation() {
        for publish_active in [false, true] {
            let (core, root) = core_and_root();
            let pending = Cell::new(None);
            let returned = core
                .try_reserve_return_with_hooks(
                    root,
                    PID + 1,
                    REVISION,
                    1,
                    ONLINE,
                    TOPOLOGY,
                    || {},
                    || {
                        pending.set(Some(
                            core.try_begin_pending_writer(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
                                .unwrap(),
                        ))
                    },
                )
                .unwrap();
            let mut pending = pending.take().unwrap();
            assert!(matches!(
                pending.try_promote_on_core(0),
                Ok(ExecutionUserAccessPendingPollV1::Pending { readers: 1 })
            ));
            if publish_active {
                returned.publish_active_on_core_infallible(1, ONLINE, TOPOLOGY);
                let nonce = core
                    .active_return_nonce_exact(PID + 1, ROOT, INCARNATION, REVISION, 1)
                    .unwrap();
                core.release_active_return_on_entry(PID + 1, ROOT, INCARNATION, REVISION, 1, nonce)
                    .unwrap();
            } else {
                drop(returned);
            }
            let writer = match pending.try_promote_on_core(0).unwrap() {
                ExecutionUserAccessPendingPollV1::Acquired(owner) => owner,
                _ => panic!("exact reservation consumption releases the counted reader"),
            };
            writer.release_on_core(0).unwrap();
        }
        let (core, root) = core_and_root();
        let pending = Cell::new(None);
        let returned = core.try_reserve_return_with_hooks(
            root,
            PID + 1,
            REVISION,
            1,
            ONLINE,
            TOPOLOGY,
            || {
                pending.set(Some(
                    core.try_begin_pending_writer(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
                        .unwrap(),
                ))
            },
            || panic!("late reservation must not cross its reader CAS"),
        );
        assert!(matches!(
            returned,
            Err(ExecutionUserAccessErrorV1::GateClosed)
        ));
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            RETURN_BARRIER
        );
        pending.take().unwrap().cancel_on_core(0).unwrap();
    }

    #[test]
    fn pending_promotion_cas_loses_to_a_real_new_kernel_reader() {
        let (core, root) = core_and_root();
        let mut pending = core
            .try_begin_pending_writer(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .unwrap();
        let reader = Cell::new(None);
        assert!(matches!(
            pending.try_promote_with_hook(0, || {
                reader.set(Some(
                    core.try_acquire_reader(root, PID + 1, REVISION, 1, ONLINE, TOPOLOGY)
                        .unwrap(),
                ));
            }),
            Ok(ExecutionUserAccessPendingPollV1::Pending { readers: 1 })
        ));
        assert!(pending.matches_live());
        reader.take().unwrap().release_on_core(1).unwrap();
        let writer = match pending.try_promote_on_core(0).unwrap() {
            ExecutionUserAccessPendingPollV1::Acquired(owner) => owner,
            _ => panic!("reader release permits a later promotion"),
        };
        writer.release_on_core(0).unwrap();
    }

    #[test]
    fn pending_cancel_preserves_old_and_new_generation_readers_and_suffix_identity() {
        let core = ExecutionUserAccessCoreV1::<4, 3>::new();
        let online = 0b111;
        let root = core.register_root(ROOT, INCARNATION).unwrap();
        let old = core
            .try_acquire_reader(root, PID + 1, REVISION, 1, online, TOPOLOGY)
            .unwrap();
        let pending = core
            .try_begin_pending_writer(root, PID, REVISION, 0, online, TOPOLOGY)
            .unwrap();
        let deferred = match core.observe_return_admission_gate(root).unwrap() {
            ExecutionUserReturnAdmissionGateObservationV1::WriterActive(writer) => writer,
            _ => panic!("barrier is an exact pending writer"),
        };
        let next_reader = Cell::new(None);
        let refreshed = pending
            .cancel_with_generation_hook(0, || {
                assert_eq!(
                    deferred.poll_exact_open(),
                    Ok(ExecutionUserReturnAdmissionDeferredPollV1::WriterActive)
                );
                assert!(matches!(
                    core.try_acquire_reader(root, PID + 2, REVISION, 2, online, TOPOLOGY),
                    Err(ExecutionUserAccessErrorV1::StaleRootGeneration)
                ));
                let next = core.observe_root(ROOT, INCARNATION).unwrap();
                next_reader.set(Some(
                    core.try_acquire_reader(next, PID + 2, REVISION, 2, online, TOPOLOGY)
                        .unwrap(),
                ));
            })
            .unwrap();
        assert_eq!(core.roots[root.slot].control.load(Ordering::Acquire), 2);
        assert_eq!(
            deferred.poll_exact_open(),
            Ok(ExecutionUserReturnAdmissionDeferredPollV1::ExactOpen {
                refreshed_root: refreshed
            })
        );
        old.release_on_core(1).unwrap();
        next_reader.take().unwrap().release_on_core(2).unwrap();
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            PHASE_OPEN
        );
        assert_eq!(
            core.roots[root.slot].writer_nonce.load(Ordering::Acquire),
            0
        );
        core.unregister_root(refreshed).unwrap();
    }

    #[test]
    fn pending_prefix_has_no_registry_busy_and_closing_requires_same_identity() {
        let (core, root) = core_and_root();
        let registry = RootRegistryGuardV1::try_acquire(&core.root_registry_guard).unwrap();
        let pending = core
            .try_begin_pending_writer(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .unwrap();
        drop(registry);
        let root = pending.cancel_on_core(0).unwrap();
        let observed = Cell::new(0);
        let pending = core
            .try_begin_pending_writer_with_hooks(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                || {
                    core.roots[root.slot]
                        .control
                        .store(PHASE_CLOSING, Ordering::Release)
                },
                || {
                    observed.set(observed.get() + 1);
                    // Unregister's atomic-only busy rollback, before its guard Drop.
                    core.roots[root.slot]
                        .control
                        .store(PHASE_OPEN, Ordering::Release);
                },
                || {},
            )
            .unwrap();
        assert_eq!(observed.get(), 1);
        let root = pending.cancel_on_core(0).unwrap();
        assert!(matches!(
            core.try_begin_pending_writer_with_hooks(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                || core.roots[root.slot]
                    .control
                    .store(PHASE_CLOSING, Ordering::Release),
                || {
                    core.roots[root.slot]
                        .generation
                        .store(root.gate_generation + 1, Ordering::Release);
                    core.roots[root.slot]
                        .control
                        .store(PHASE_OPEN, Ordering::Release);
                },
                || {},
            ),
            Err(ExecutionUserAccessErrorV1::StaleRootGeneration)
        ));
        assert!(core.core_slot_is_empty(0));
        assert_eq!(
            core.roots[root.slot].writer_nonce.load(Ordering::Acquire),
            0
        );
    }

    #[test]
    fn pending_post_barrier_identity_check_undoes_only_its_exact_prefix() {
        let (core, root) = core_and_root();
        assert!(matches!(
            core.try_begin_pending_writer_with_hooks(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                || {},
                || {},
                || {
                    // An unregister which passed its busy check before this claim
                    // changed the identity. Its old Open ABA grants no authority.
                    core.roots[root.slot]
                        .generation
                        .store(root.gate_generation + 1, Ordering::Release);
                    core.roots[root.slot]
                        .address_space_incarnation
                        .store(0, Ordering::Release);
                    core.roots[root.slot].root.store(0, Ordering::Release);
                },
            ),
            Err(ExecutionUserAccessErrorV1::UnknownRoot)
        ));
        assert!(core.core_slot_is_empty(0));
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            PHASE_OPEN
        );
        assert_eq!(
            core.roots[root.slot].writer_nonce.load(Ordering::Acquire),
            0
        );
        let reused = core.register_root(ROOT, INCARNATION + 1).unwrap();
        assert_eq!(reused.gate_generation, root.gate_generation + 1);
        assert!(matches!(
            core.try_begin_pending_writer(root, PID, REVISION, 0, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::IncarnationMismatch)
        ));
        core.unregister_root(reused).unwrap();

        let (core, root) = core_and_root();
        assert!(matches!(
            core.try_begin_pending_writer_with_hooks(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                || {},
                || {},
                || {
                    core.roots[root.slot]
                        .address_space_incarnation
                        .store(INCARNATION + 1, Ordering::Release);
                    core.roots[root.slot]
                        .writer_nonce
                        .store(99, Ordering::Release);
                },
            ),
            Err(ExecutionUserAccessErrorV1::ExactOwnerLost)
        ));
        assert_eq!(
            core.roots[root.slot].writer_nonce.load(Ordering::Acquire),
            99
        );
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            RETURN_BARRIER
        );
        assert_eq!(
            core.roots[root.slot]
                .address_space_incarnation
                .load(Ordering::Acquire),
            INCARNATION + 1
        );
    }

    #[test]
    fn pending_old_defer_cannot_take_successor_nonce_or_reused_slot() {
        let (core, root) = core_and_root();
        let pending = core
            .try_begin_pending_writer(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .unwrap();
        let old = match core.observe_return_admission_gate(root).unwrap() {
            ExecutionUserReturnAdmissionGateObservationV1::WriterActive(writer) => writer,
            _ => panic!("pending writer must be observed exactly"),
        };
        assert!(matches!(
            core.try_begin_pending_writer(root, PID + 1, REVISION, 1, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::GateClosed)
        ));
        assert!(matches!(
            core.try_begin_pending_writer(root, PID, REVISION, 0, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::CoreSlotBusy)
        ));
        let refreshed = pending.cancel_on_core(0).unwrap();
        let mut successor = core
            .try_begin_pending_writer(refreshed, PID + 1, REVISION + 1, 0, ONLINE, TOPOLOGY)
            .unwrap();
        assert_ne!(successor.identity().claim_nonce, old.writer.claim_nonce);
        assert_eq!(
            old.poll_exact_open(),
            Ok(ExecutionUserReturnAdmissionDeferredPollV1::ExactOpen {
                refreshed_root: refreshed
            })
        );
        assert_eq!(
            successor.try_promote_on_core(1).unwrap_err(),
            ExecutionUserAccessErrorV1::InvalidCore
        );
        let (error, successor) = successor.cancel_on_core(1).unwrap_err();
        assert_eq!(error, ExecutionUserAccessErrorV1::InvalidCore);
        let final_root = successor.cancel_on_core(0).unwrap();
        core.unregister_root(final_root).unwrap();
        let replacement = core.register_root(ROOT, INCARNATION + 1).unwrap();
        assert_eq!(
            old.poll_exact_open(),
            Err(ExecutionUserAccessErrorV1::IncarnationMismatch)
        );
        core.unregister_root(replacement).unwrap();
    }

    #[test]
    fn pending_barrier_capacity_and_legacy_writer_pair_fail_closed() {
        let (core, root) = core_and_root();
        let second = core.register_root(ROOT + 4096, INCARNATION + 1).unwrap();
        core.roots[root.slot]
            .control
            .store(RETURN_BARRIER | READER_MASK, Ordering::Release);
        assert!(matches!(
            core.try_acquire_reader(root, PID, REVISION, 0, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::Capacity)
        ));
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            RETURN_BARRIER | READER_MASK
        );
        core.roots[root.slot]
            .control
            .store(RETURN_BARRIER, Ordering::Release);
        assert!(matches!(
            core.try_acquire_writer(root, PID, REVISION, 0, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::GateClosed)
        ));
        assert!(matches!(
            core.try_acquire_writer_pair(
                [(root, PID, REVISION), (second, PID + 1, REVISION)],
                0,
                ONLINE,
                TOPOLOGY
            ),
            Err(ExecutionUserAccessErrorV1::GateClosed)
        ));
        assert_eq!(
            core.unregister_root(root),
            Err(ExecutionUserAccessErrorV1::GateClosed)
        );
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            RETURN_BARRIER
        );
        assert!(core.core_slot_is_empty(0));
        core.roots[root.slot]
            .control
            .store(PHASE_OPEN, Ordering::Release);
        core.unregister_root(root).unwrap();
        core.unregister_root(second).unwrap();
    }

    #[test]
    fn aborting_a_closed_clone_uses_the_attachment_without_publishing_the_child() {
        let core = Core::new();
        let (root, _) = core
            .register_root_with_created_cohort(ROOT, INCARNATION, PID, 19)
            .unwrap();
        let slot = AdmittedCloneMember::new();
        let child = PID + 1;
        let binding = (PID, 19);
        assert!(!slot.matches(child, REVISION, ROOT, INCARNATION, binding));
        assert!(
            slot.permits_closed_abort(child, REVISION, child, Some(binding), || {
                core.root_cohort_binding(root) == Ok(Some(binding))
            })
        );
        let owner = PrepareExecutionUserAccessExclusiveErrorV1::from_writer_attempt(
            core.try_acquire_writer(root, child, REVISION, 0, ONLINE, TOPOLOGY),
        )
        .unwrap();
        let current = owner.release_on_core(0).unwrap();
        assert_eq!(core.root_cohort_binding(current), Ok(Some(binding)));
        assert!(!slot.matches(child, REVISION, ROOT, INCARNATION, binding));
        let parent = core
            .try_acquire_reader(current, PID, REVISION, 1, ONLINE, TOPOLOGY)
            .unwrap();
        parent.release_on_core(1).unwrap();
        core.unregister_root(current).unwrap();
    }

    #[test]
    fn closed_abort_refuses_moved_attachment_wrong_child_and_published_members() {
        let slot = AdmittedCloneMember::new();
        let child = PID + 1;
        let binding = (PID, 19);
        let check = |pid, rev, owner, current| {
            slot.permits_closed_abort(pid, rev, child, Some(owner), || current)
        };
        assert!(!check(child, REVISION, binding, false));
        assert!(!check(child + 1, REVISION, binding, true));
        assert!(!check(child, 0, binding, true));
        assert!(!check(child, REVISION, (child, 19), true));
        assert!(
            !slot.permits_closed_abort(child, REVISION, child, Some(binding), || {
                slot.publish(child, REVISION, ROOT, INCARNATION, binding);
                true
            })
        );
        assert!(!check(child, REVISION, binding, true));
        assert!(!check(child, REVISION + 1, binding, true));
        assert!(slot.matches(child, REVISION, ROOT, INCARNATION, binding));
    }

    #[test]
    fn clone_member_is_exact_to_admitted_address_and_published_owner() {
        let slot = AdmittedCloneMember::new();
        let binding = (4105, 7);
        assert!(!slot.matches(4106, 41, ROOT, INCARNATION, binding));
        slot.publish(4106, 41, ROOT, INCARNATION, binding);
        assert!(slot.matches(4106, 41, ROOT, INCARNATION, binding));
        assert!(!slot.matches(4107, 41, ROOT, INCARNATION, binding));
        assert!(!slot.matches(4106, 42, ROOT, INCARNATION, binding));
        assert!(!slot.matches(4106, 41, ROOT + 4096, INCARNATION, binding));
        assert!(!slot.matches(4106, 41, ROOT, INCARNATION + 1, binding));
        assert!(!slot.matches(4106, 41, ROOT, INCARNATION, (4104, 7)));
        assert!(!slot.matches(4106, 41, ROOT, INCARNATION, (4105, 8)));
        slot.retire(4107);
        assert!(slot.matches(4106, 41, ROOT, INCARNATION, binding));
        slot.retire(4106);
        assert!(!slot.matches(4106, 41, ROOT, INCARNATION, binding));
        slot.publish(8202, 42, ROOT, INCARNATION, binding);
        assert!(!slot.matches(4106, 41, ROOT, INCARNATION, binding));
        assert!(slot.matches(8202, 42, ROOT, INCARNATION, binding));
    }

    #[test]
    fn cohort_root_binding_is_exact_and_cannot_alias_legacy_registration() {
        let core = Core::new();
        let root_generation = 19;
        let (cohort, created) = core
            .register_root_with_created_cohort(ROOT, INCARNATION, PID, root_generation)
            .expect("exact cohort root registration");
        assert!(created);
        assert_eq!(
            core.root_cohort_binding(cohort),
            Ok(Some((PID, root_generation)))
        );
        assert_eq!(
            core.register_root_with_created(ROOT, INCARNATION),
            Err(ExecutionUserAccessErrorV1::RegistryBusy)
        );
        assert_eq!(
            core.register_root_with_created_cohort(ROOT, INCARNATION, PID, root_generation + 1,),
            Err(ExecutionUserAccessErrorV1::RegistryBusy)
        );
        assert_eq!(
            core.register_root_with_created_cohort(ROOT, INCARNATION, PID + 1, root_generation,),
            Err(ExecutionUserAccessErrorV1::RegistryBusy)
        );
        core.unregister_root(cohort)
            .expect("selector-closed exact cohort root removal");

        let (legacy, created) = core
            .register_root_with_created(ROOT, INCARNATION + 1)
            .expect("clean slot can return to legacy registration");
        assert!(created);
        assert_eq!(core.root_cohort_binding(legacy), Ok(None));
        core.unregister_root(legacy).expect("legacy cleanup");
    }

    #[test]
    fn retained_cohort_registration_survives_writers_without_refreshing_access_permits() {
        let core = Core::new();
        let (initial, _) = core
            .register_root_with_created_cohort(ROOT, INCARNATION, PID, 19)
            .unwrap();
        let registration = core
            .retain_cohort_registration_exact(initial, PID, 19)
            .unwrap();
        let second = writer(&core, initial).release_on_core(0).unwrap();
        let current = writer(&core, second).release_on_core(0).unwrap();
        assert_eq!(current.gate_generation(), initial.gate_generation() + 2);
        assert_eq!(
            core.root_cohort_binding(initial),
            Err(ExecutionUserAccessErrorV1::StaleRootGeneration)
        );
        assert!(matches!(
            core.try_acquire_reader(initial, PID, REVISION, 0, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::StaleRootGeneration)
        ));
        assert_eq!(
            core.observe_cohort_registration_exact(registration),
            Ok(current)
        );
        core.unregister_cohort_registration_exact(registration, never_waits)
            .unwrap();
        assert_eq!(
            core.observe_cohort_registration_exact(registration),
            Err(ExecutionUserAccessErrorV1::UnknownRoot)
        );
    }

    #[test]
    fn retained_cohort_registration_rejects_foreign_binding_slot_incarnation_and_rollback() {
        let core = Core::new();
        let (initial, _) = core
            .register_root_with_created_cohort(ROOT, INCARNATION, PID, 19)
            .unwrap();
        let current = writer(&core, initial).release_on_core(0).unwrap();
        let registration = core
            .retain_cohort_registration_exact(current, PID, 19)
            .unwrap();
        let foreign = [
            ExecutionUserAccessCohortRegistrationV1 {
                full_pid: PID + 1,
                ..registration
            },
            ExecutionUserAccessCohortRegistrationV1 {
                root_generation: 20,
                ..registration
            },
            ExecutionUserAccessCohortRegistrationV1 {
                registered: ExecutionUserAccessRootIdentityV1 {
                    slot: current.slot + 1,
                    ..current
                },
                ..registration
            },
            ExecutionUserAccessCohortRegistrationV1 {
                registered: ExecutionUserAccessRootIdentityV1 {
                    root: ROOT + 4096,
                    ..current
                },
                ..registration
            },
            ExecutionUserAccessCohortRegistrationV1 {
                registered: ExecutionUserAccessRootIdentityV1 {
                    address_space_incarnation: INCARNATION + 1,
                    ..current
                },
                ..registration
            },
        ];
        for value in foreign {
            assert!(core.observe_cohort_registration_exact(value).is_err());
            assert!(
                core.unregister_cohort_registration_exact(value, never_waits)
                    .is_err()
            );
            assert_eq!(core.root_cohort_binding(current), Ok(Some((PID, 19))));
        }
        core.roots[current.slot]
            .generation
            .store(initial.gate_generation(), Ordering::Release);
        assert_eq!(
            core.observe_cohort_registration_exact(registration),
            Err(ExecutionUserAccessErrorV1::StaleRootGeneration)
        );
        assert_eq!(
            core.unregister_cohort_registration_exact(registration, never_waits),
            Err(ExecutionUserAccessErrorV1::StaleRootGeneration)
        );
        core.roots[current.slot]
            .generation
            .store(current.gate_generation(), Ordering::Release);
        core.unregister_cohort_registration_exact(registration, never_waits)
            .unwrap();
        let (replacement, _) = core
            .register_root_with_created_cohort(ROOT, INCARNATION + 1, PID, 20)
            .unwrap();
        assert_eq!(replacement.slot, current.slot);
        assert_eq!(
            core.unregister_cohort_registration_exact(registration, never_waits),
            Err(ExecutionUserAccessErrorV1::IncarnationMismatch)
        );
        assert_eq!(core.root_cohort_binding(replacement), Ok(Some((PID, 20))));
        core.unregister_root(replacement).unwrap();
    }

    #[test]
    fn infallible_unregister_waits_for_peer_preparing_without_reading_its_identity() {
        let core = Core::new();
        let (initial, _) = core
            .register_root_with_created_cohort(ROOT, INCARNATION, PID, 19)
            .unwrap();
        let registration = core
            .retain_cohort_registration_exact(initial, PID, 19)
            .unwrap();
        // A peer core is Preparing and its unpublished identity words name
        // this root. The fallible unregister refuses; the selector-closed one
        // holds Closing, so the peer can only leave, and waits for that.
        let peer = &core.core_claims[1];
        peer.claim_status
            .compare_exchange(
                CLAIM_SLOT_EMPTY,
                CLAIM_SLOT_PREPARING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .unwrap();
        peer.initialize_preparing_identity(
            PID,
            ROOT,
            INCARNATION,
            REVISION,
            initial.gate_generation(),
            TOPOLOGY,
        );
        assert_eq!(
            core.unregister_root(initial),
            Err(ExecutionUserAccessErrorV1::GateClosed)
        );
        let mut waits = 0;
        core.unregister_cohort_registration_exact(registration, || {
            waits += 1;
            assert_eq!(
                core.roots[initial.slot].control.load(Ordering::Acquire),
                PHASE_CLOSING
            );
            clear_prepared_claim_exact(&core.roots[initial.slot], peer);
        })
        .unwrap();
        assert_eq!(waits, 1);
        assert_eq!(
            core.observe_cohort_registration_exact(registration),
            Err(ExecutionUserAccessErrorV1::UnknownRoot)
        );
    }

    #[test]
    fn infallible_unregister_returns_exact_root_claims_and_reports_them_once() {
        let core = Core::new();
        let (root, _) = core
            .register_root_with_created_cohort(ROOT, INCARNATION, PID, 19)
            .unwrap();
        let registration = core
            .retain_cohort_registration_exact(root, PID, 19)
            .unwrap();
        let other = core.register_root(ROOT + 0x1000, INCARNATION + 1).unwrap();
        let peer_reader = core
            .try_acquire_reader(other, PID + 1, REVISION, 1, ONLINE, TOPOLOGY)
            .unwrap();
        let reader = core
            .try_acquire_reader(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .unwrap();
        assert_eq!(
            core.unregister_cohort_registration_exact(registration, never_waits),
            Err(ExecutionUserAccessErrorV1::GateClosed)
        );
        let (control, writer_nonce, blocking) =
            core.unregister_refusal_observation(registration.registered);
        assert_eq!(control & READER_MASK, 1);
        assert_eq!(writer_nonce, 0);
        assert_eq!(blocking, 0b01);
        reader.release_on_core(0).unwrap();
        // A settled claim on another root is read, not waited for.
        core.unregister_cohort_registration_exact(registration, never_waits)
            .unwrap();
        peer_reader.release_on_core(1).unwrap();
        core.unregister_abandoned_root(other, never_waits).unwrap();
    }

    #[test]
    fn abandoned_root_rollback_waits_for_registry_scan_then_peer_preparing() {
        let (core, root) = core_and_root();
        let mut registry =
            Some(RootRegistryGuardV1::try_acquire(&core.root_registry_guard).unwrap());
        assert_eq!(
            core.unregister_root(root),
            Err(ExecutionUserAccessErrorV1::RegistryBusy)
        );
        let peer = &core.core_claims[1];
        peer.claim_status
            .compare_exchange(
                CLAIM_SLOT_EMPTY,
                CLAIM_SLOT_PREPARING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .unwrap();
        let mut waits = 0;
        core.unregister_abandoned_root(root, || {
            waits += 1;
            if registry.take().is_none() {
                clear_prepared_claim_exact(&core.roots[root.slot], peer);
            }
        })
        .unwrap();
        assert_eq!(waits, 2);
        assert_eq!(
            core.observe_root(ROOT, INCARNATION),
            Err(ExecutionUserAccessErrorV1::UnknownRoot)
        );
    }

    #[test]
    fn active_topology_slot_is_single_owner_same_core_and_exact_nonce() {
        let drops = Rc::new(Cell::new(0));
        let slots = ExecutionUserActiveTopologySlotsV1::<DropProbe, 2>::new();
        slots
            .install_active(0, 7, DropProbe(drops.clone()))
            .expect("first exact topology owner");
        assert!(slots.is_active_exact(0, 7));
        assert!(!slots.is_active_exact(1, 7));
        assert!(slots.release_exact(1, 7).is_err());
        assert!(slots.release_exact(0, 8).is_err());

        let competing = slots
            .install_active(0, 8, DropProbe(drops.clone()))
            .expect_err("double publish retains competing owner");
        drop(competing);
        assert_eq!(drops.get(), 1);
        assert!(slots.is_active_exact(0, 7));

        let owner = slots.release_exact(0, 7).expect("same-core exact release");
        assert!(!slots.is_active_exact(0, 7));
        assert!(slots.release_exact(0, 7).is_err());
        drop(owner);
        assert_eq!(drops.get(), 2);
    }

    #[test]
    fn revoked_before_eret_needs_exact_withdrawal_for_writer_progress() {
        let (core, root) = core_and_root();
        let slots = ExecutionUserActiveTopologySlotsV1::<(), 2>::new();
        assert!(slots.is_empty_on_core(1));
        assert!(!slots.is_empty_on_core(2));
        let claim = core
            .try_reserve_return(root, PID + 1, REVISION, 1, ONLINE, TOPOLOGY)
            .unwrap();
        claim.publish_active_on_core_infallible(1, ONLINE, TOPOLOGY);
        let nonce = core
            .active_return_nonce_exact(PID + 1, ROOT, INCARNATION, REVISION, 1)
            .unwrap();
        slots.install_active(1, nonce, ()).unwrap();
        let mut writer = core
            .try_begin_pending_writer(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .unwrap();
        assert!(matches!(
            writer.try_promote_on_core(0),
            Ok(ExecutionUserAccessPendingPollV1::Pending { readers: 1 })
        ));
        for allowed in [false, true] {
            assert_eq!(
                core.active_return_nonce_with_admission(
                    PID + 1,
                    ROOT,
                    INCARNATION,
                    REVISION,
                    1,
                    |_, _| allowed
                ),
                Ok(allowed.then_some(nonce))
            );
        }
        assert!(
            core.release_active_return_on_entry(PID, ROOT, INCARNATION, REVISION, 1, nonce)
                .is_err()
        );
        assert!(!core.core_slot_is_empty(1));
        assert!(slots.is_active_exact(1, nonce));
        core.release_active_return_on_entry(PID + 1, ROOT, INCARNATION, REVISION, 1, nonce)
            .unwrap();
        assert!(!slots.is_empty_on_core(1));
        slots.release_exact(1, nonce).unwrap();
        assert!(core.core_slot_is_empty(1) && slots.is_empty_on_core(1));
        let ExecutionUserAccessPendingPollV1::Acquired(owner) =
            writer.try_promote_on_core(0).unwrap()
        else {
            panic!("writer failed to drain");
        };
        core.unregister_root(owner.release_on_core(0).unwrap())
            .unwrap();
    }

    #[test]
    fn return_reservation_publishes_active_and_entry_release_is_unique() {
        let (core, root) = core_and_root();
        let reservation = core
            .try_reserve_return(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .expect("reserve return");
        assert_eq!(
            core.core_claims[0].claim_status.load(Ordering::Acquire) & CLAIM_KIND_MASK,
            CLAIM_RETURN_RESERVED
        );
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            PHASE_OPEN | 1
        );
        reservation.publish_active_on_core_infallible(0, ONLINE, TOPOLOGY);
        let nonce = core
            .active_return_nonce_exact(PID, ROOT, INCARNATION, REVISION, 0)
            .expect("active return nonce");
        assert!(core.active_return_matches_exact(PID, ROOT, INCARNATION, REVISION, 0));
        core.release_active_return_on_entry(PID, ROOT, INCARNATION, REVISION, 0, nonce)
            .expect("first EL0 entry consumes the claim");
        assert!(core.core_slot_is_empty(0));
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            PHASE_OPEN
        );
        assert_eq!(
            core.release_active_return_on_entry(PID, ROOT, INCARNATION, REVISION, 0, nonce),
            Err(ExecutionUserAccessErrorV1::ExactOwnerLost)
        );
    }

    #[test]
    fn entry_release_then_exact_writer_defers_return_until_successor_open() {
        let (core, root) = core_and_root();
        let active = core
            .try_reserve_return(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .expect("initial return reservation");
        active.publish_active_on_core_infallible(0, ONLINE, TOPOLOGY);
        let active_nonce = core
            .active_return_nonce_exact(PID, ROOT, INCARNATION, REVISION, 0)
            .expect("initial ActiveEL0 nonce");
        core.release_active_return_on_entry(PID, ROOT, INCARNATION, REVISION, 0, active_nonce)
            .expect("exception entry releases exact ActiveEL0");

        let writer = match core
            .try_acquire_writer(root, PID, REVISION, 1, ONLINE, TOPOLOGY)
            .expect("exact writer attempt")
        {
            ExecutionUserAccessWriterAttemptV1::Acquired(writer) => writer,
            ExecutionUserAccessWriterAttemptV1::ReadersActive { .. } => {
                panic!("entry release must drain the sole reader")
            }
        };
        let deferred = match core
            .try_reserve_return_admission(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .expect("writer conflict is a typed return-admission outcome")
        {
            ExecutionUserReturnAdmissionAttemptV1::ReturnAdmissionDeferred {
                reason: ExecutionUserReturnAdmissionDeferredReasonV1::WriterActive,
                writer,
            } => writer,
            ExecutionUserReturnAdmissionAttemptV1::Ready(_) => {
                panic!("exclusive writer cannot admit an EL0 return")
            }
        };
        assert_eq!(
            deferred.poll_exact_open(),
            Ok(ExecutionUserReturnAdmissionDeferredPollV1::WriterActive)
        );

        let refreshed = writer
            .release_on_core(1)
            .expect("exact writer release publishes successor Open");
        assert_eq!(
            deferred.poll_exact_open(),
            Ok(ExecutionUserReturnAdmissionDeferredPollV1::ExactOpen {
                refreshed_root: refreshed,
            })
        );
        let returned = match core
            .try_reserve_return_admission(refreshed, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .expect("retry after exact successor Open")
        {
            ExecutionUserReturnAdmissionAttemptV1::Ready(owner) => owner,
            ExecutionUserReturnAdmissionAttemptV1::ReturnAdmissionDeferred { .. } => {
                panic!("released writer cannot remain admission-authoritative")
            }
        };
        returned.publish_active_on_core_infallible(0, ONLINE, TOPOLOGY);
        let returned_nonce = core
            .active_return_nonce_exact(PID, ROOT, INCARNATION, REVISION, 0)
            .expect("exact successful return after deferral");
        core.release_active_return_on_entry(PID, ROOT, INCARNATION, REVISION, 0, returned_nonce)
            .expect("next entry consumes the successful return");
    }

    #[test]
    fn deferred_return_rejects_identity_drift_owner_loss_and_quarantine() {
        let (core, root) = core_and_root();
        let writer = writer(&core, root);
        let writer_nonce = writer.writer_nonce();
        let deferred = match core
            .try_reserve_return_admission(root, PID, REVISION, 1, ONLINE, TOPOLOGY)
            .expect("exact writer conflict")
        {
            ExecutionUserReturnAdmissionAttemptV1::ReturnAdmissionDeferred {
                reason: ExecutionUserReturnAdmissionDeferredReasonV1::WriterActive,
                writer,
            } => writer,
            ExecutionUserReturnAdmissionAttemptV1::Ready(_) => {
                panic!("exclusive writer cannot admit a return")
            }
        };
        let root_slot = &core.roots[root.slot];
        let writer_slot = &core.core_claims[0];

        root_slot
            .address_space_incarnation
            .store(INCARNATION + 1, Ordering::Release);
        assert_eq!(
            deferred.poll_exact_open(),
            Err(ExecutionUserAccessErrorV1::IncarnationMismatch)
        );
        root_slot
            .address_space_incarnation
            .store(INCARNATION, Ordering::Release);

        writer_slot
            .claim_status
            .store(CLAIM_SLOT_EMPTY, Ordering::Release);
        assert_eq!(
            deferred.poll_exact_open(),
            Err(ExecutionUserAccessErrorV1::ExactOwnerLost)
        );
        writer_slot
            .claim_status
            .store(CLAIM_WRITER | writer_nonce, Ordering::Release);

        root_slot
            .control
            .store(PHASE_QUARANTINED, Ordering::Release);
        assert_eq!(
            deferred.poll_exact_open(),
            Err(ExecutionUserAccessErrorV1::Quarantined)
        );
        root_slot.control.store(PHASE_EXCLUSIVE, Ordering::Release);
        writer
            .release_on_core(0)
            .expect("restore exact writer state");
    }

    #[test]
    fn writer_to_releasing_snapshot_race_is_typed_unstable_and_retryable() {
        let (core, root) = core_and_root();
        let writer = writer(&core, root);
        let root_slot = &core.roots[root.slot];
        let writer_slot = &core.core_claims[0];
        let writer_nonce = writer.writer_nonce();
        let control = root_slot.control.load(Ordering::Acquire);
        let generation = root_slot.generation.load(Ordering::Acquire);

        assert_eq!(
            core.stable_writer_observation_exact_with_hooks(
                root_slot,
                ROOT,
                INCARNATION,
                control,
                generation,
                || {
                    writer_slot
                        .claim_status
                        .compare_exchange(
                            CLAIM_WRITER | writer_nonce,
                            CLAIM_RELEASING | writer_nonce,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .expect("inject normal Writer to Releasing transition");
                },
                || {},
            ),
            ExecutionUserAccessStableWriterObservationV1::Unstable
        );
        writer_slot
            .claim_status
            .compare_exchange(
                CLAIM_RELEASING | writer_nonce,
                CLAIM_WRITER | writer_nonce,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .expect("restore test fixture");
        assert!(matches!(
            core.stable_writer_observation_exact(
                root_slot,
                ROOT,
                INCARNATION,
                control,
                generation,
            ),
            ExecutionUserAccessStableWriterObservationV1::Stable(_)
        ));
        writer.release_on_core(0).expect("release restored writer");
    }

    #[test]
    fn open_release_during_metadata_capture_is_unstable_then_exact_open() {
        let (core, root) = core_and_root();
        let writer = writer(&core, root);
        let deferred = match core
            .try_reserve_return_admission(root, PID + 1, REVISION, 1, ONLINE, TOPOLOGY)
            .expect("exact writer conflict")
        {
            ExecutionUserReturnAdmissionAttemptV1::ReturnAdmissionDeferred {
                reason: ExecutionUserReturnAdmissionDeferredReasonV1::WriterActive,
                writer,
            } => writer,
            ExecutionUserReturnAdmissionAttemptV1::Ready(_) => {
                panic!("exclusive writer cannot admit a return")
            }
        };
        let root_slot = &core.roots[root.slot];
        let control = root_slot.control.load(Ordering::Acquire);
        let generation = root_slot.generation.load(Ordering::Acquire);
        let refreshed = Cell::new(None);

        assert_eq!(
            core.stable_writer_observation_exact_with_hooks(
                root_slot,
                ROOT,
                INCARNATION,
                control,
                generation,
                || {},
                || {
                    refreshed.set(Some(
                        writer
                            .release_on_core(0)
                            .expect("normal Open and metadata-clear suffix"),
                    ));
                },
            ),
            ExecutionUserAccessStableWriterObservationV1::Unstable
        );
        let refreshed = refreshed.get().expect("release publishes successor Open");
        assert_eq!(
            deferred.poll_exact_open(),
            Ok(ExecutionUserReturnAdmissionDeferredPollV1::ExactOpen {
                refreshed_root: refreshed,
            })
        );
    }

    fn pair_requests(
        core: &Core,
        first: ExecutionUserAccessRootIdentityV1,
    ) -> [(ExecutionUserAccessRootIdentityV1, u32, u64); 2] {
        let second = core.register_root(ROOT + 0x1000, INCARNATION + 1).unwrap();
        [(first, PID, REVISION), (second, PID + 1, REVISION + 1)]
    }

    #[test]
    fn quiescent_pair_drains_actual_active_el0_on_both_roots_and_allows_kernel_copies() {
        let core = ExecutionUserAccessCoreV1::<4, 4>::new();
        let roots = [
            core.register_root(ROOT, INCARNATION).unwrap(),
            core.register_root(ROOT + 0x1000, INCARNATION + 1).unwrap(),
        ];
        let requests = [(roots[0], PID, REVISION), (roots[1], PID + 1, REVISION + 1)];
        let mut nonces = [0; 2];
        for index in 0..2 {
            let (root, pid, revision) = requests[index];
            core.try_reserve_return(root, pid, revision, index + 1, 0b1111, TOPOLOGY)
                .unwrap()
                .publish_active_on_core_infallible(index + 1, 0b1111, TOPOLOGY);
            nonces[index] = core
                .active_return_nonce_exact(
                    pid,
                    root.root,
                    root.address_space_incarnation,
                    revision,
                    index + 1,
                )
                .unwrap();
        }
        let mut drained = [false; 2];
        let pair = core
            .try_acquire_quiescent_writer_pair(requests, 0, 0b1111, TOPOLOGY, |index| {
                assert!(!drained[index]);
                let (root, pid, revision) = requests[index];
                assert_eq!(
                    core.roots[root.slot].control.load(Ordering::Acquire),
                    RETURN_BARRIER | 1
                );
                assert!(matches!(
                    core.try_reserve_return(root, pid, revision, 3, 0b1111, TOPOLOGY),
                    Err(ExecutionUserAccessErrorV1::GateClosed)
                ));
                // A real finite copy stays legal while peer EL0 is being drained.
                core.try_acquire_reader(root, pid, revision, 3, 0b1111, TOPOLOGY)
                    .unwrap()
                    .release_on_core(3)
                    .unwrap();
                let observed = core.observe_return_admission_gate(root).unwrap();
                let ExecutionUserReturnAdmissionGateObservationV1::WriterActive(writer) = observed
                else {
                    panic!("batch member must be the exact blocking writer")
                };
                assert_eq!(writer.writer.core, 0);
                assert_eq!(writer.writer.root, root.root);
                core.release_active_return_on_entry(
                    pid,
                    root.root,
                    root.address_space_incarnation,
                    revision,
                    index + 1,
                    nonces[index],
                )
                .unwrap();
                drained[index] = true;
            })
            .unwrap();
        assert_eq!(drained, [true, true]);
        for (root, pid, revision) in requests {
            assert!(pair.matches_exact(pid, root.root, root.address_space_incarnation, revision));
            assert_eq!(
                core.roots[root.slot].control.load(Ordering::Acquire),
                PHASE_EXCLUSIVE
            );
        }
        pair.release_on_core(0).unwrap();
        for cpu in 0..4 {
            assert!(core.core_slot_is_empty(cpu));
        }
        for root in roots {
            let current = core
                .observe_root(root.root, root.address_space_incarnation)
                .unwrap();
            assert_eq!(current.gate_generation, root.gate_generation + 1);
            assert_eq!(
                core.roots[root.slot].writer_nonce.load(Ordering::Acquire),
                0
            );
        }
    }

    #[test]
    fn quiescent_pair_foreign_second_writer_returns_exact_blocker_after_full_rollback() {
        let (core, first) = core_and_root();
        let requests = pair_requests(&core, first);
        let ExecutionUserAccessWriterAttemptV1::Acquired(foreign) = core
            .try_acquire_writer(requests[1].0, PID + 1, REVISION + 1, 1, ONLINE, TOPOLOGY)
            .unwrap()
        else {
            panic!("foreign writer")
        };
        let error = core
            .try_acquire_quiescent_writer_pair(requests, 0, ONLINE, TOPOLOGY, |_| {
                panic!("no reader drain on foreign writer")
            })
            .unwrap_err();
        assert_eq!(
            error,
            (ExecutionUserAccessErrorV1::GateClosed, Some(requests[1].0))
        );
        assert!(core.core_slot_is_empty(0));
        assert!(
            core.writer_batch_members[0]
                .iter()
                .all(|m| m.claim_status.load(Ordering::Acquire) == CLAIM_SLOT_EMPTY)
        );
        assert_eq!(
            core.roots[first.slot].control.load(Ordering::Acquire),
            PHASE_OPEN
        );
        assert!(foreign.matches_live());
        foreign.release_on_core(1).unwrap();
        let refreshed = requests.map(|(root, pid, revision)| {
            (
                core.observe_root(root.root, root.address_space_incarnation)
                    .unwrap(),
                pid,
                revision,
            )
        });
        core.try_acquire_quiescent_writer_pair(refreshed, 0, ONLINE, TOPOLOGY, |_| {
            panic!("no readers")
        })
        .unwrap()
        .release_on_core(0)
        .unwrap();
    }

    #[test]
    fn quiescent_pair_never_waits_on_own_claim_or_invalid_identity() {
        let (core, first) = core_and_root();
        let requests = pair_requests(&core, first);
        let reader = core
            .try_acquire_reader(first, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .unwrap();
        assert_eq!(
            core.try_acquire_quiescent_writer_pair(requests, 0, ONLINE, TOPOLOGY, |_| panic!(
                "own-core contention is an error"
            ))
            .unwrap_err(),
            (ExecutionUserAccessErrorV1::CoreSlotBusy, None)
        );
        reader.release_on_core(0).unwrap();
        let mut bad = requests;
        bad[1].0.address_space_incarnation += 1;
        assert_eq!(
            core.try_acquire_quiescent_writer_pair(bad, 0, ONLINE, TOPOLOGY, |_| panic!(
                "stale identity is an error"
            ))
            .unwrap_err(),
            (ExecutionUserAccessErrorV1::IncarnationMismatch, None)
        );
        assert!(core.core_slot_is_empty(0));
        for (root, _, _) in requests {
            assert_eq!(
                core.roots[root.slot].control.load(Ordering::Acquire),
                PHASE_OPEN
            );
            assert_eq!(
                core.roots[root.slot].generation.load(Ordering::Acquire),
                root.gate_generation
            );
        }
    }

    #[test]
    fn quiescent_pair_pending_member_detects_lost_batch_epoch_and_quarantines() {
        let (core, first) = core_and_root();
        let requests = pair_requests(&core, first);
        let mut reader = Some(
            core.try_acquire_reader(first, PID, REVISION, 1, ONLINE, TOPOLOGY)
                .unwrap(),
        );
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = core.try_acquire_quiescent_writer_pair(requests, 0, ONLINE, TOPOLOGY, |_| {
                reader.take().unwrap().release_on_core(1).unwrap();
                core.core_claims[0]
                    .topology_generation
                    .store(TOPOLOGY + 1, Ordering::Release);
            });
        }));
        assert!(result.is_err());
        assert_eq!(
            core.roots[first.slot].control.load(Ordering::Acquire) & PHASE_MASK,
            PHASE_QUARANTINED
        );
        assert_eq!(
            core.core_claims[0].claim_status.load(Ordering::Acquire) & CLAIM_KIND_MASK,
            CLAIM_QUARANTINED
        );
        assert!(core.core_slot_is_empty(1));
        // The unprocessed second member never owned its root.
        assert_eq!(
            core.roots[requests[1].0.slot]
                .control
                .load(Ordering::Acquire),
            PHASE_OPEN
        );
    }

    #[test]
    fn writer_pair_nonce_exhaustion_and_bad_shape_have_no_closing_effect() {
        let (core, first) = core_and_root();
        let requests = pair_requests(&core, first);
        core.roots[requests[1].0.slot]
            .next_nonce
            .store(CLAIM_NONCE_MASK, Ordering::Release);
        assert_eq!(
            core.try_acquire_writer_pair(requests, 0, ONLINE, TOPOLOGY)
                .unwrap_err(),
            ExecutionUserAccessErrorV1::NonceExhausted
        );
        for (root, _, _) in requests {
            assert_eq!(
                core.roots[root.slot].control.load(Ordering::Acquire),
                PHASE_OPEN
            );
            assert_eq!(
                core.roots[root.slot].generation.load(Ordering::Acquire),
                root.gate_generation
            );
        }
        for bad in [
            [requests[0], requests[0]],
            [requests[1], requests[0]],
            [requests[0], (requests[1].0, PID, REVISION + 1)],
        ] {
            assert_eq!(
                core.try_acquire_writer_pair(bad, 0, ONLINE, TOPOLOGY)
                    .unwrap_err(),
                ExecutionUserAccessErrorV1::InvalidIdentity
            );
        }
        assert!(core.core_slot_is_empty(0));
        assert!(
            core.writer_batch_members[0]
                .iter()
                .all(|slot| slot.claim_status.load(Ordering::Acquire) == CLAIM_SLOT_EMPTY)
        );
    }

    #[test]
    fn writer_pair_empty_reuse_does_not_clear_the_new_real_cpu_claim() {
        let (core, first) = core_and_root();
        let requests = pair_requests(&core, first);
        let mut pair = core
            .try_acquire_writer_pair(requests, 0, ONLINE, TOPOLOGY)
            .unwrap();
        let mut reader = None;
        pair.finish_members_with_hooks(
            || {},
            |_| {},
            || {
                let root = core.observe_root(ROOT, INCARNATION).unwrap();
                reader = Some(
                    core.try_acquire_reader(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
                        .unwrap(),
                );
            },
        );
        assert_eq!(
            core.core_claims[0].claim_status.load(Ordering::Acquire) & CLAIM_KIND_MASK,
            CLAIM_READER
        );
        assert_eq!(core.core_claims[0].batch_nonce.load(Ordering::Acquire), 0);
        reader.take().unwrap().release_on_core(0).unwrap();
        let roots = requests.map(|(root, pid, revision)| {
            (
                core.observe_root(root.root, root.address_space_incarnation)
                    .unwrap(),
                pid,
                revision,
            )
        });
        core.try_acquire_writer_pair(roots, 0, ONLINE, TOPOLOGY)
            .unwrap()
            .release_on_core(0)
            .unwrap();
    }

    #[test]
    fn writer_pair_owner_loss_quarantines_both_roots_and_real_cpu() {
        let (core, first) = core_and_root();
        let requests = pair_requests(&core, first);
        let pair = core
            .try_acquire_writer_pair(requests, 0, ONLINE, TOPOLOGY)
            .unwrap();
        assert!(catch_unwind(AssertUnwindSafe(|| drop(pair))).is_err());
        assert_eq!(
            core.core_claims[0].claim_status.load(Ordering::Acquire) & CLAIM_KIND_MASK,
            CLAIM_QUARANTINED
        );
        for (root, _, _) in requests {
            assert_eq!(
                core.roots[root.slot].control.load(Ordering::Acquire),
                PHASE_QUARANTINED
            );
            assert!(matches!(
                core.unregister_root(root),
                Err(ExecutionUserAccessErrorV1::Quarantined)
            ));
        }
    }

    #[test]
    fn return_reservation_can_publish_or_abort_after_failed_writer_refresh() {
        for publish in [false, true] {
            let (core, root) = core_and_root();
            let reservation = core
                .try_reserve_return(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
                .expect("reserve exact return");
            let nonce = reservation.identity.claim_nonce;
            let refreshed = match core
                .try_acquire_writer(root, PID, REVISION, 1, ONLINE, TOPOLOGY)
                .expect("non-waiting writer attempt")
            {
                ExecutionUserAccessWriterAttemptV1::ReadersActive { refreshed_root } => {
                    refreshed_root
                }
                ExecutionUserAccessWriterAttemptV1::Acquired(_) => {
                    panic!("ReturnReserved reader must prevent exclusive acquisition")
                }
            };
            if publish {
                reservation.publish_active_on_core_infallible(0, ONLINE, TOPOLOGY);
                core.release_active_return_on_entry(PID, ROOT, INCARNATION, REVISION, 0, nonce)
                    .expect("publish and release old-generation exact return");
            } else {
                drop(reservation);
            }
            assert!(core.core_slot_is_empty(0));
            assert_eq!(
                core.roots[root.slot].control.load(Ordering::Acquire),
                PHASE_OPEN
            );
            let new_reader = core
                .try_acquire_reader(refreshed, PID, REVISION, 0, ONLINE, TOPOLOGY)
                .expect("refreshed generation remains usable");
            new_reader.release_on_core(0).expect("release new reader");
        }
    }

    #[test]
    fn active_el0_return_rejects_every_nonexact_identity_and_future_generation() {
        let (core, root) = core_and_root();
        let reservation = core
            .try_reserve_return(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .expect("reserve active return");
        reservation.publish_active_on_core_infallible(0, ONLINE, TOPOLOGY);
        let nonce = core
            .active_return_nonce_exact(PID, ROOT, INCARNATION, REVISION, 0)
            .expect("active nonce");

        for (pid, root_value, incarnation, revision, claim_core, claim_nonce) in [
            (PID + 1, ROOT, INCARNATION, REVISION, 0, nonce),
            (PID, ROOT + 0x1000, INCARNATION, REVISION, 0, nonce),
            (PID, ROOT, INCARNATION + 1, REVISION, 0, nonce),
            (PID, ROOT, INCARNATION, REVISION + 1, 0, nonce),
            (PID, ROOT, INCARNATION, REVISION, 1, nonce),
            (PID, ROOT, INCARNATION, REVISION, 0, nonce + 1),
        ] {
            assert_eq!(
                core.release_active_return_on_entry(
                    pid,
                    root_value,
                    incarnation,
                    revision,
                    claim_core,
                    claim_nonce,
                ),
                Err(ExecutionUserAccessErrorV1::ExactOwnerLost)
            );
        }
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire) & READER_MASK,
            1
        );

        let claim = &core.core_claims[0];
        claim
            .gate_generation
            .store(root.gate_generation() + 1, Ordering::Release);
        assert_eq!(
            core.active_return_nonce_exact(PID, ROOT, INCARNATION, REVISION, 0),
            None,
            "future-generation ActiveEL0 claims are never return-authoritative"
        );
        claim
            .gate_generation
            .store(root.gate_generation(), Ordering::Release);
        core.release_active_return_on_entry(PID, ROOT, INCARNATION, REVISION, 0, nonce)
            .expect("exact identity remains releasable after negative corpus");
    }

    #[test]
    fn topology_change_before_return_frontier_is_terminal_quarantine() {
        let (core, root) = core_and_root();
        let reservation = core
            .try_reserve_return(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .expect("reserve against exact topology");
        let result = catch_unwind(AssertUnwindSafe(|| {
            reservation.publish_active_on_core_infallible(0, ONLINE, TOPOLOGY + 1);
        }));
        assert!(result.is_err());
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire) & PHASE_MASK,
            PHASE_QUARANTINED
        );
        assert_eq!(
            core.core_claims[0].claim_status.load(Ordering::Acquire) & CLAIM_KIND_MASK,
            CLAIM_QUARANTINED
        );
    }

    fn claim_identity_words(slot: &ExecutionUserAccessCoreClaimSlotV1) -> [u64; 6] {
        [
            u64::from(slot.full_pid.load(Ordering::Acquire)),
            slot.root.load(Ordering::Acquire),
            slot.address_space_incarnation.load(Ordering::Acquire),
            slot.address_revision.load(Ordering::Acquire),
            slot.gate_generation.load(Ordering::Acquire),
            slot.topology_generation.load(Ordering::Acquire),
        ]
    }

    fn writer<'a>(
        core: &'a Core,
        root: ExecutionUserAccessRootIdentityV1,
    ) -> ExecutionUserAccessWriterOwnerV1<'a, 4, 2> {
        match core
            .try_acquire_writer(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .expect("writer attempt")
        {
            ExecutionUserAccessWriterAttemptV1::Acquired(writer) => writer,
            ExecutionUserAccessWriterAttemptV1::ReadersActive { .. } => panic!("no readers"),
        }
    }

    #[test]
    fn reader_binds_exact_identity_and_requires_exact_core_release() {
        let (core, root) = core_and_root();
        let reader = core
            .try_acquire_reader(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .expect("reader");
        let identity = reader.identity();
        assert_eq!(identity.full_pid(), PID);
        assert_eq!(identity.root(), ROOT);
        assert_eq!(identity.address_space_incarnation(), INCARNATION);
        assert_eq!(identity.address_revision(), REVISION);
        assert_eq!(identity.gate_generation(), 1);
        assert_ne!(identity.claim_nonce(), 0);
        assert_eq!(identity.core(), 0);
        assert_eq!(identity.topology_generation(), TOPOLOGY);
        assert!(!core.core_slot_is_empty(0));
        let (error, reader) = reader.release_on_core(1).expect_err("wrong core");
        assert_eq!(error, ExecutionUserAccessErrorV1::InvalidCore);
        assert!(!core.core_slot_is_empty(0));
        reader.release_on_core(0).expect("exact release");
        assert!(core.core_slot_is_empty(0));
    }

    #[test]
    fn duplicate_offline_and_invalid_core_claims_are_rejected() {
        let (core, root) = core_and_root();
        let reader = core
            .try_acquire_reader(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .expect("reader");
        assert!(matches!(
            core.try_acquire_reader(root, PID + 1, REVISION, 0, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::CoreSlotBusy)
        ));
        assert!(matches!(
            core.try_acquire_reader(root, PID, REVISION, 1, 0b01, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::CoreOffline)
        ));
        assert!(matches!(
            core.try_acquire_reader(root, PID, REVISION, 2, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::InvalidCore)
        ));
        reader.release_on_core(0).expect("release");
    }

    #[test]
    fn stale_writer_after_initial_lookup_cannot_close_refreshed_root() {
        let (core, root) = core_and_root();
        let result = core.try_acquire_writer_with_initial_hook(
            root,
            PID,
            REVISION,
            0,
            ONLINE,
            TOPOLOGY,
            || {
                let competing = match core
                    .try_acquire_writer(root, PID + 1, REVISION, 1, ONLINE, TOPOLOGY)
                    .expect("competing writer")
                {
                    ExecutionUserAccessWriterAttemptV1::Acquired(writer) => writer,
                    ExecutionUserAccessWriterAttemptV1::ReadersActive { .. } => {
                        panic!("no readers")
                    }
                };
                competing.release_on_core(1).expect("refresh root");
            },
        );
        assert!(matches!(
            result,
            Err(ExecutionUserAccessErrorV1::StaleRootGeneration)
        ));
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            PHASE_OPEN
        );
        assert_eq!(core.roots[root.slot].generation.load(Ordering::Acquire), 2);
        assert_eq!(
            core.roots[root.slot].writer_nonce.load(Ordering::Acquire),
            0
        );
        assert!(core.core_slot_is_empty(0));
        assert!(core.core_slot_is_empty(1));
    }

    #[test]
    fn stale_reader_after_initial_lookup_cannot_join_reused_root() {
        let core = ExecutionUserAccessCoreV1::<1, 2>::new();
        let root = core.register_root(ROOT, INCARNATION).expect("first root");
        let reused = Cell::new(None);
        let result = core.try_acquire_reader_with_initial_hook(
            root,
            PID,
            REVISION,
            0,
            ONLINE,
            TOPOLOGY,
            || {
                core.unregister_root(root).expect("clean unregister");
                reused.set(Some(
                    core.register_root(ROOT, INCARNATION + 1)
                        .expect("same slot new incarnation"),
                ));
            },
        );
        assert!(matches!(
            result,
            Err(ExecutionUserAccessErrorV1::StaleRootGeneration)
        ));
        let reused = reused.get().expect("reused root identity");
        assert_eq!(
            core.roots[reused.slot].control.load(Ordering::Acquire),
            PHASE_OPEN
        );
        assert!(core.core_slot_is_empty(0));
        let reader = core
            .try_acquire_reader(reused, PID, REVISION + 1, 0, ONLINE, TOPOLOGY)
            .expect("new incarnation remains usable");
        reader.release_on_core(0).expect("exact release");
    }

    #[test]
    fn long_lived_reader_and_two_rollbacks_follow_nonwrapping_generation_successors() {
        type ThreeCore = ExecutionUserAccessCoreV1<1, 3>;
        let core = ThreeCore::new();
        let online = 0b111;
        let initial = core.register_root(ROOT, INCARNATION).expect("root");
        let long_lived = core
            .try_acquire_reader(initial, PID, REVISION, 2, online, TOPOLOGY)
            .expect("long-lived exact reader");
        let generation_two = match core
            .try_acquire_writer(initial, PID + 1, REVISION, 0, online, TOPOLOGY)
            .expect("first nonwaiting writer")
        {
            ExecutionUserAccessWriterAttemptV1::ReadersActive { refreshed_root } => refreshed_root,
            ExecutionUserAccessWriterAttemptV1::Acquired(_) => panic!("reader remains active"),
        };
        let generation_three = match core
            .try_acquire_writer(generation_two, PID + 2, REVISION + 1, 1, online, TOPOLOGY)
            .expect("second nonwaiting writer")
        {
            ExecutionUserAccessWriterAttemptV1::ReadersActive { refreshed_root } => refreshed_root,
            ExecutionUserAccessWriterAttemptV1::Acquired(_) => panic!("reader remains active"),
        };
        assert_eq!(generation_three.gate_generation(), 3);

        let stale_admission = core
            .try_reserve_return_admission(initial, PID + 3, REVISION + 2, 0, online, TOPOLOGY)
            .expect("G to G+2 Open refresh is legal");
        let ExecutionUserReturnAdmissionAttemptV1::Ready(stale_admission) = stale_admission else {
            panic!("Open G+2 must retry with the refreshed exact generation")
        };
        drop(stale_admission);
        long_lived
            .release_on_core(2)
            .expect("old-generation reader retains exact release custody");

        let current_writer = match core
            .try_acquire_writer(generation_three, PID + 4, REVISION + 3, 0, online, TOPOLOGY)
            .expect("current generation writer")
        {
            ExecutionUserAccessWriterAttemptV1::Acquired(writer) => writer,
            ExecutionUserAccessWriterAttemptV1::ReadersActive { .. } => panic!("reader drained"),
        };
        let deferred = match core
            .try_reserve_return_admission(initial, PID + 5, REVISION + 4, 1, online, TOPOLOGY)
            .expect("stale return refreshes then defers to the current writer")
        {
            ExecutionUserReturnAdmissionAttemptV1::ReturnAdmissionDeferred {
                reason: ExecutionUserReturnAdmissionDeferredReasonV1::WriterActive,
                writer,
            } => writer,
            ExecutionUserReturnAdmissionAttemptV1::Ready(_) => {
                panic!("current writer must retain return exclusion")
            }
        };
        assert_eq!(deferred.expected_open_generation, 4);
        let generation_four = current_writer
            .release_on_core(0)
            .expect("current writer publishes generation four");
        let successor = match core
            .try_acquire_writer(generation_four, PID + 6, REVISION + 5, 0, online, TOPOLOGY)
            .expect("successor writer")
        {
            ExecutionUserAccessWriterAttemptV1::Acquired(writer) => writer,
            ExecutionUserAccessWriterAttemptV1::ReadersActive { .. } => panic!("no readers"),
        };
        assert_eq!(
            deferred.poll_exact_open(),
            Ok(ExecutionUserReturnAdmissionDeferredPollV1::ExactOpen {
                refreshed_root: generation_four,
            })
        );
        let successor_deferred = match core
            .try_reserve_return_admission(
                generation_four,
                PID + 7,
                REVISION + 6,
                1,
                online,
                TOPOLOGY,
            )
            .expect("fresh admission classifies the successor writer")
        {
            ExecutionUserReturnAdmissionAttemptV1::ReturnAdmissionDeferred {
                reason: ExecutionUserReturnAdmissionDeferredReasonV1::WriterActive,
                writer,
            } => writer,
            ExecutionUserReturnAdmissionAttemptV1::Ready(_) => {
                panic!("successor writer remains exclusive")
            }
        };
        assert_eq!(
            successor_deferred.poll_exact_open(),
            Ok(ExecutionUserReturnAdmissionDeferredPollV1::WriterActive)
        );
        let generation_five = successor
            .release_on_core(0)
            .expect("successor release remains monotonic");
        assert_eq!(generation_five.gate_generation(), 5);
        assert_eq!(
            successor_deferred.poll_exact_open(),
            Ok(ExecutionUserReturnAdmissionDeferredPollV1::ExactOpen {
                refreshed_root: generation_five,
            })
        );
    }

    #[test]
    fn exclusive_writer_occupies_core_slot_and_explicit_release_is_sole_reopen() {
        let (core, root) = core_and_root();
        let writer = writer(&core, root);
        assert!(!core.core_slot_is_empty(0));
        assert!(matches!(
            core.try_acquire_reader(root, PID + 1, REVISION, 1, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::GateClosed)
        ));
        let (error, writer) = writer.release_on_core(1).expect_err("wrong core");
        assert_eq!(error, ExecutionUserAccessErrorV1::InvalidCore);
        assert!(!core.core_slot_is_empty(0));
        let refreshed = writer.release_on_core(0).expect("exact release");
        assert_eq!(refreshed.gate_generation(), 2);
        assert!(core.core_slot_is_empty(0));
        let reader = core
            .try_acquire_reader(refreshed, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .expect("reopened");
        reader.release_on_core(0).expect("release");
    }

    #[test]
    fn writer_release_retains_exact_custody_through_open_publication() {
        type OneRootCore = ExecutionUserAccessCoreV1<1, 2>;
        let core = OneRootCore::new();
        let root = core.register_root(ROOT, INCARNATION).expect("root");
        let mut writer = match core
            .try_acquire_writer(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .expect("writer attempt")
        {
            ExecutionUserAccessWriterAttemptV1::Acquired(writer) => writer,
            ExecutionUserAccessWriterAttemptV1::ReadersActive { .. } => panic!("no readers"),
        };
        let root_slot = &core.roots[root.slot];
        let core_slot = &core.core_claims[0];
        let writer_nonce = writer.writer_nonce;
        let writer_identity = claim_identity_words(core_slot);
        assert_eq!(
            core_slot.claim_status.load(Ordering::Acquire),
            CLAIM_WRITER | writer_nonce
        );
        let prepared =
            prepare_writer_open_suffix_exact(root_slot, core_slot, writer_nonce, PHASE_EXCLUSIVE)
                .expect("prepare release");
        assert_eq!(root_slot.control.load(Ordering::Acquire), PHASE_EXCLUSIVE);
        assert_eq!(root_slot.writer_nonce.load(Ordering::Acquire), writer_nonce);
        assert_eq!(
            core_slot.claim_status.load(Ordering::Acquire),
            CLAIM_RELEASING | writer_nonce
        );
        assert_eq!(claim_identity_words(core_slot), writer_identity);
        assert!(matches!(
            core.try_acquire_writer(root, PID + 1, REVISION, 1, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::GateClosed)
        ));
        assert!(matches!(
            core.try_acquire_reader(root, PID + 1, REVISION, 0, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::CoreSlotBusy)
        ));
        assert!(!core.core_slot_is_empty(0));
        assert!(core.core_slot_is_empty(1));
        let published = prepared.publish_exclusive_open_store_only(2);
        assert_eq!(root_slot.generation.load(Ordering::Acquire), 2);
        assert_eq!(root_slot.control.load(Ordering::Acquire), PHASE_OPEN);
        assert_eq!(root_slot.writer_nonce.load(Ordering::Acquire), writer_nonce);
        assert_eq!(root_slot.writer_pid.load(Ordering::Acquire), PID);
        assert_eq!(
            core_slot.claim_status.load(Ordering::Acquire),
            CLAIM_RELEASING | writer_nonce
        );
        let refreshed = ExecutionUserAccessRootIdentityV1 {
            gate_generation: 2,
            ..root
        };
        assert!(matches!(
            core.try_acquire_writer(refreshed, PID + 1, REVISION, 1, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::GateClosed)
        ));
        let reader = core
            .try_acquire_reader(refreshed, PID + 1, REVISION, 1, ONLINE, TOPOLOGY)
            .expect("Open admits readers while old writer nonce blocks writers");
        assert_eq!(
            core.unregister_root(refreshed),
            Err(ExecutionUserAccessErrorV1::GateClosed)
        );
        assert_eq!(
            core.register_root(ROOT + 0x1000, INCARNATION + 1),
            Err(ExecutionUserAccessErrorV1::Capacity)
        );
        assert_eq!(root_slot.control.load(Ordering::Acquire), PHASE_OPEN | 1);
        reader.release_on_core(1).expect("post-Open reader release");
        let saw_empty_before_final_nonce = Cell::new(false);
        published.finish_store_only_with_hook(|| {
            assert_eq!(root_slot.control.load(Ordering::Acquire), PHASE_OPEN);
            assert_eq!(root_slot.generation.load(Ordering::Acquire), 2);
            assert_eq!(root_slot.writer_nonce.load(Ordering::Acquire), writer_nonce);
            assert_eq!(writer_metadata_snapshot(root_slot).full_pid, 0);
            assert_eq!(writer_metadata_snapshot(root_slot).address_revision, 0);
            assert_eq!(writer_metadata_snapshot(root_slot).core, 0);
            assert_eq!(writer_metadata_snapshot(root_slot).topology_generation, 0);
            assert!(core.core_slot_is_empty(0));
            let gap_reader = core
                .try_acquire_reader(refreshed, PID + 1, REVISION + 1, 1, ONLINE, TOPOLOGY)
                .expect("Open admits a reader during Empty-to-final-nonce gap");
            gap_reader
                .release_on_core(1)
                .expect("gap reader releases exactly");
            assert!(matches!(
                core.try_acquire_writer(refreshed, PID + 2, REVISION + 2, 1, ONLINE, TOPOLOGY,),
                Err(ExecutionUserAccessErrorV1::GateClosed)
            ));
            assert!(core.core_slot_is_empty(1));
            assert_eq!(
                core.unregister_root(refreshed),
                Err(ExecutionUserAccessErrorV1::GateClosed)
            );
            saw_empty_before_final_nonce.set(true);
        });
        writer.armed = false;
        assert!(saw_empty_before_final_nonce.get());
        assert_eq!(claim_identity_words(core_slot), writer_identity);
        assert_eq!(root_slot.writer_nonce.load(Ordering::Acquire), 0);
        assert_eq!(root_slot.writer_pid.load(Ordering::Acquire), 0);
        assert!(core.core_slot_is_empty(0));
        core.unregister_root(refreshed)
            .expect("unregister after exact cleanup");
        let replacement = core
            .register_root(ROOT + 0x1000, INCARNATION + 1)
            .expect("slot reuse after exact cleanup");
        assert_eq!(replacement.slot, root.slot);
    }

    #[test]
    fn explicit_reader_release_invariant_returns_owner_without_internal_panic() {
        let (core, root) = core_and_root();
        let reader = core
            .try_acquire_reader(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .expect("reader");
        core.roots[root.slot]
            .control
            .store(PHASE_OPEN, Ordering::Release);
        let outcome = catch_unwind(AssertUnwindSafe(|| reader.release_on_core(0)));
        let (error, retained_owner) = outcome
            .expect("explicit release must not panic while owner is armed")
            .expect_err("corrupt reader count must fail closed");
        assert_eq!(error, ExecutionUserAccessErrorV1::ExactOwnerLost);
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire) & PHASE_MASK,
            PHASE_QUARANTINED
        );
        core::mem::forget(retained_owner);
    }

    #[test]
    fn unexpected_writer_drop_is_sticky_quarantine() {
        let (core, root) = core_and_root();
        let result = catch_unwind(AssertUnwindSafe(|| drop(writer(&core, root))));
        assert!(result.is_err());
        assert!(!core.core_slot_is_empty(0));
        assert!(matches!(
            core.try_acquire_reader(root, PID + 1, REVISION, 1, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::Quarantined)
        ));
        assert!(matches!(
            core.try_acquire_writer(root, PID + 1, REVISION, 1, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::Quarantined)
        ));
    }

    #[test]
    fn capacity_nonce_and_generation_exhaustion_are_mutation_zero() {
        let core = ExecutionUserAccessCoreV1::<1, 2>::new();
        let root = core.register_root(ROOT, INCARNATION).expect("root");
        assert!(matches!(
            core.register_root(ROOT + 0x1000, INCARNATION + 1),
            Err(ExecutionUserAccessErrorV1::Capacity)
        ));
        core.roots[root.slot]
            .next_nonce
            .store(u64::MAX - 1, Ordering::Release);
        assert!(matches!(
            core.try_acquire_reader(root, PID, REVISION, 0, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::NonceExhausted)
        ));
        assert!(core.core_slot_is_empty(0));
        core.roots[root.slot]
            .generation
            .store(u64::MAX, Ordering::Release);
        let exhausted = ExecutionUserAccessRootIdentityV1 {
            gate_generation: u64::MAX,
            ..root
        };
        assert!(matches!(
            core.try_acquire_writer(exhausted, PID, REVISION, 0, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::GenerationExhausted)
        ));
        assert!(core.core_slot_is_empty(0));
    }

    #[test]
    fn admission_return_postcheck_uses_owner_after_precheck_writer_completion() {
        let core = Core::new();
        let (root, _) = core
            .register_root_with_created_cohort(ROOT, INCARNATION, PID, 19)
            .unwrap();
        let calls = Cell::new(0);
        let attempt = core
            .try_reserve_return_with_admission(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                |observed, binding| {
                    calls.set(calls.get() + 1);
                    assert_eq!(binding, Some((PID, 19)));
                    if calls.get() == 1 {
                        let owner = match core
                            .try_acquire_writer(root, PID, REVISION, 1, ONLINE, TOPOLOGY)
                            .unwrap()
                        {
                            ExecutionUserAccessWriterAttemptV1::Acquired(owner) => owner,
                            _ => panic!("no reader exists before reservation"),
                        };
                        owner.release_on_core(1).unwrap();
                        assert_eq!(
                            core.root_cohort_binding(observed),
                            Err(ExecutionUserAccessErrorV1::StaleRootGeneration)
                        );
                    } else {
                        assert_eq!(observed.gate_generation, root.gate_generation + 1);
                    }
                    true // real cohort/selector predicate is the injected boundary
                },
            )
            .unwrap();
        let ExecutionUserReturnAdmissionAttemptV1::Ready(owner) = attempt else {
            panic!("completed writer cannot remain deferred");
        };
        assert_eq!(calls.get(), 2);
        assert_eq!(owner.identity.gate_generation, root.gate_generation + 1);
        owner.publish_active_on_core_infallible(0, ONLINE, TOPOLOGY);
        let nonce = core
            .active_return_nonce_with_admission(
                PID,
                ROOT,
                INCARNATION,
                REVISION,
                0,
                |_, binding| binding == Some((PID, 19)),
            )
            .unwrap()
            .unwrap();
        core.release_active_return_on_entry(PID, ROOT, INCARNATION, REVISION, 0, nonce)
            .unwrap();
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            PHASE_OPEN
        );
    }

    #[test]
    fn admission_reader_refreshes_scalar_epoch_without_waiting_for_closed_gate() {
        let (core, root) = core_and_root();
        let calls = Cell::new(0);
        let reader = core
            .try_acquire_reader_with_admission(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                |_, binding| {
                    assert_eq!(binding, None);
                    calls.set(calls.get() + 1);
                    if calls.get() == 1 {
                        let owner = match core
                            .try_acquire_writer(root, PID, REVISION, 1, ONLINE, TOPOLOGY)
                            .unwrap()
                        {
                            ExecutionUserAccessWriterAttemptV1::Acquired(owner) => owner,
                            _ => panic!("no initial reader"),
                        };
                        owner.release_on_core(1).unwrap();
                    }
                    true
                },
            )
            .unwrap();
        assert_eq!(calls.get(), 3); // pre, refreshed pre, actual owner postcheck
        assert_eq!(reader.identity.gate_generation, root.gate_generation + 1);
        reader.release_on_core(0).unwrap();
        let current = core.observe_root(ROOT, INCARNATION).unwrap();
        let writer = match core
            .try_acquire_writer(current, PID, REVISION, 1, ONLINE, TOPOLOGY)
            .unwrap()
        {
            ExecutionUserAccessWriterAttemptV1::Acquired(owner) => owner,
            _ => panic!("reader was released"),
        };
        let rejected = Cell::new(0);
        assert!(matches!(
            core.try_acquire_reader_with_admission(
                current,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                |_, _| {
                    rejected.set(rejected.get() + 1);
                    true
                },
            ),
            Err(ExecutionUserAccessErrorV1::GateClosed)
        ));
        assert_eq!(rejected.get(), 1);
        writer.release_on_core(1).unwrap();
    }

    #[test]
    fn admission_owner_drift_and_quarantine_are_not_epoch_refresh() {
        let core = Core::new();
        let (root, _) = core
            .register_root_with_created_cohort(ROOT, INCARNATION, PID, 19)
            .unwrap();
        let mut owner = core
            .try_reserve_return(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .unwrap();
        let original = owner.identity;
        for changed in [
            ExecutionUserAccessClaimIdentityV1 {
                full_pid: PID + 1,
                ..original
            },
            ExecutionUserAccessClaimIdentityV1 {
                root: ROOT + 0x1000,
                ..original
            },
            ExecutionUserAccessClaimIdentityV1 {
                address_space_incarnation: INCARNATION + 1,
                ..original
            },
            ExecutionUserAccessClaimIdentityV1 {
                address_revision: REVISION + 1,
                ..original
            },
            ExecutionUserAccessClaimIdentityV1 {
                gate_generation: original.gate_generation + 1,
                ..original
            },
            ExecutionUserAccessClaimIdentityV1 {
                claim_nonce: original.claim_nonce + 1,
                ..original
            },
            ExecutionUserAccessClaimIdentityV1 {
                core: 1,
                ..original
            },
            ExecutionUserAccessClaimIdentityV1 {
                topology_generation: TOPOLOGY + 1,
                ..original
            },
        ] {
            owner.identity = changed;
            assert_eq!(
                owner.admission_is_current_with(|_, _| panic!("invalid owner cannot authenticate")),
                Err(ExecutionUserAccessErrorV1::ExactOwnerLost)
            );
            owner.identity = original;
        }
        owner.root_slot = root.slot + 1;
        assert_eq!(
            owner.admission_is_current_with(|_, _| true),
            Err(ExecutionUserAccessErrorV1::ExactOwnerLost)
        );
        owner.root_slot = root.slot;
        assert_eq!(
            owner.admission_is_current_with(|_, binding| binding == Some((PID + 1, 19))),
            Ok(false)
        );
        assert_eq!(
            owner.admission_is_current_with(|_, binding| binding == Some((PID, 20))),
            Ok(false)
        );
        let control = core.roots[root.slot].control.load(Ordering::Acquire);
        core.roots[root.slot]
            .control
            .store(control | PHASE_QUARANTINED, Ordering::Release);
        assert_eq!(
            owner.admission_is_current_with(|_, _| true),
            Err(ExecutionUserAccessErrorV1::ExactOwnerLost)
        );
        core.roots[root.slot]
            .control
            .store(control, Ordering::Release);
        drop(owner);
        assert!(core.core_slot_is_empty(0));
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            PHASE_OPEN
        );
    }

    #[test]
    fn admission_external_denial_rolls_back_each_real_owner_once() {
        let (core, root) = core_and_root();
        let calls = Cell::new(0);
        assert!(matches!(
            core.try_acquire_reader_with_admission(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                |_, _| {
                    calls.set(calls.get() + 1);
                    calls.get() == 1
                },
            ),
            Err(ExecutionUserAccessErrorV1::InvalidIdentity)
        ));
        assert_eq!(calls.get(), 2);
        assert!(core.core_slot_is_empty(0));
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            PHASE_OPEN
        );
        calls.set(0);
        assert!(matches!(
            core.try_reserve_return_with_admission(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                |_, _| {
                    calls.set(calls.get() + 1);
                    calls.get() == 1
                },
            ),
            Err(ExecutionUserAccessErrorV1::InvalidIdentity)
        ));
        assert_eq!(calls.get(), 2);
        assert!(core.core_slot_is_empty(0));
        assert_eq!(
            core.roots[root.slot].control.load(Ordering::Acquire),
            PHASE_OPEN
        );
    }

    #[test]
    fn admission_busy_future_epoch_reuse_and_quarantine_stay_rejected() {
        assert_eq!(ExecutionUserAccessErrorV1::GateClosed.diagnostic_code(), 8);
        assert_ne!(
            ExecutionUserAccessErrorV1::StaleRootGeneration.diagnostic_code(),
            8
        );
        let (core, root) = core_and_root();
        let reader = core
            .try_acquire_reader(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
            .unwrap();
        assert!(matches!(
            core.try_acquire_reader_with_admission(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                |_, _| true
            ),
            Err(ExecutionUserAccessErrorV1::CoreSlotBusy)
        ));
        assert!(matches!(
            core.try_reserve_return_with_admission(
                root,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                |_, _| true
            ),
            Err(ExecutionUserAccessErrorV1::CoreSlotBusy)
        ));
        reader.release_on_core(0).unwrap();
        assert_eq!(
            core.observe_root_admission(ExecutionUserAccessRootIdentityV1 {
                gate_generation: 0,
                ..root
            }),
            Err(ExecutionUserAccessErrorV1::InvalidIdentity)
        );
        assert_eq!(
            core.observe_root_admission(ExecutionUserAccessRootIdentityV1 {
                gate_generation: root.gate_generation + 1,
                ..root
            }),
            Err(ExecutionUserAccessErrorV1::StaleRootGeneration)
        );
        core.unregister_root(root).unwrap();
        core.register_root(ROOT, INCARNATION + 1).unwrap();
        assert_eq!(
            core.observe_root_admission(root),
            Err(ExecutionUserAccessErrorV1::IncarnationMismatch)
        );
        let current = core.observe_root(ROOT, INCARNATION + 1).unwrap();
        core.roots[current.slot]
            .control
            .store(PHASE_QUARANTINED, Ordering::Release);
        assert!(matches!(
            core.try_reserve_return_with_admission(
                current,
                PID,
                REVISION,
                0,
                ONLINE,
                TOPOLOGY,
                |_, _| panic!("quarantine is not admission")
            ),
            Err(ExecutionUserAccessErrorV1::Quarantined)
        ));
    }

    #[test]
    fn root_identity_binds_incarnation_and_clean_slot_reuse_advances_generation() {
        let core = ExecutionUserAccessCoreV1::<1, 2>::new();
        let first = core.register_root(ROOT, INCARNATION).expect("first");
        assert_eq!(
            core.register_root(ROOT, INCARNATION).expect("idempotent"),
            first
        );
        assert!(matches!(
            core.register_root(ROOT, INCARNATION + 1),
            Err(ExecutionUserAccessErrorV1::IncarnationMismatch)
        ));
        core.unregister_root(first).expect("clean unregister");
        let reused = core
            .register_root(ROOT, INCARNATION + 1)
            .expect("same physical root new incarnation");
        assert_eq!(reused.slot, first.slot);
        assert!(reused.gate_generation() > first.gate_generation());
        assert_eq!(reused.address_space_incarnation, INCARNATION + 1);
        assert!(matches!(
            core.try_acquire_reader(first, PID, REVISION, 0, ONLINE, TOPOLOGY),
            Err(ExecutionUserAccessErrorV1::IncarnationMismatch)
                | Err(ExecutionUserAccessErrorV1::StaleRootGeneration)
        ));
    }

    #[test]
    fn quarantined_root_cannot_unregister_or_reuse_its_slot() {
        let core = ExecutionUserAccessCoreV1::<1, 2>::new();
        let root = core.register_root(ROOT, INCARNATION).expect("root");
        let panic = catch_unwind(AssertUnwindSafe(|| {
            drop(
                core.try_acquire_reader(root, PID, REVISION, 0, ONLINE, TOPOLOGY)
                    .expect("reader"),
            );
        }));
        assert!(panic.is_err());
        assert_eq!(
            core.unregister_root(root),
            Err(ExecutionUserAccessErrorV1::Quarantined)
        );
        assert!(matches!(
            core.register_root(ROOT + 0x1000, INCARNATION + 1),
            Err(ExecutionUserAccessErrorV1::Capacity)
        ));
    }
}
