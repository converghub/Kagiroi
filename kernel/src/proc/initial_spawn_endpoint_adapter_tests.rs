//! Executes the actual AArch bind adapter with real RES and real
//! selector/admission/permits. Registry storage and output/quarantine leaves
//! are finite host fixtures; actual output bytes are tested separately.

use super::*;
use crate::cap::res_table::{RES_TABLE_SIZE, ResTable};
use crate::cap::resid::ResId;
use crate::proc::initial_spawn_endpoint::InitialSpawnEndpointMemberV1;
use alloc::{vec, vec::Vec};
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

type AarchInitialGenerationIdentityPairV1 = [UnpublishedGenerationIdentityV1; 2];
#[derive(Clone, Copy)]
struct PairMember {
    identities: AarchInitialGenerationIdentityPairV1,
    ordinal: u8,
}
struct Member {
    identity: UnpublishedGenerationIdentityV1,
    spawn_endpoint: InitialSpawnEndpointMemberV1<'static, RES_TABLE_SIZE>,
}
struct AarchInitialGenerationRuntimePairPublicationV1 {
    identities: AarchInitialGenerationIdentityPairV1,
    members: [Member; 2],
    retirement_permits: Option<ExecutionGenerationRetirementPermitSetV1<2>>,
}
impl AarchInitialGenerationRuntimePairPublicationV1 {
    fn revalidate_exact(&self) -> bool {
        self.retirement_permits.is_none()
            && self.members.iter().all(|member| {
                member.spawn_endpoint.custody_is_exact(member.identity)
                    && published_execution_generation_admission_for_pid_exact(
                        member.identity.full_pid(),
                    )
                    .is_some_and(|a| a.identity() == member.identity)
            })
    }
}
struct Resident {
    identity: UnpublishedGenerationIdentityV1,
    pair_member: Option<PairMember>,
    pair_publication: Option<AarchInitialGenerationRuntimePairPublicationV1>,
}
enum AarchInitialGenerationRuntimeCustodySlotV1 {
    Other,
    Resident(Resident),
}
static AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1: crate::sync::Mutex<
    Vec<AarchInitialGenerationRuntimeCustodySlotV1>,
> = crate::sync::Mutex::new(Vec::new());
fn aarch_initial_generation_runtime_pair_slot_indices_exact(
    slots: &[AarchInitialGenerationRuntimeCustodySlotV1],
    identities: AarchInitialGenerationIdentityPairV1,
) -> Option<[usize; 2]> {
    let first = slots.iter().position(|slot| matches!(slot, AarchInitialGenerationRuntimeCustodySlotV1::Resident(r) if r.identity == identities[0]))?;
    let second = slots.iter().position(|slot| matches!(slot, AarchInitialGenerationRuntimeCustodySlotV1::Resident(r) if r.identity == identities[1]))?;
    (first + 1 == second).then_some([first, second])
}
fn proc_group_exit_preclaimed_fail_stop() -> ! {
    panic!("adapter custody lost")
}

static TABLE: ResTable<RES_TABLE_SIZE> = ResTable::new();
static CURRENT_PID: AtomicU32 = AtomicU32::new(0);
static OUTPUTS: AtomicUsize = AtomicUsize::new(0);
static QUARANTINES: AtomicUsize = AtomicUsize::new(0);
static COPIED: AtomicUsize = AtomicUsize::new(0);

mod spawn_endpoint_bind_platform {
    use super::*;
    pub(super) fn current_pid() -> Option<u32> {
        Some(CURRENT_PID.load(Ordering::Relaxed))
    }
    pub(super) use super::super::published_execution_generation_admission_for_pid_exact;
    pub(super) struct InitialImageOutputMappingOwnerV1 {
        pub(super) admission: ExecutionGenerationAdmissionBindingV1,
        pub(super) fault: u8,
        pub(super) require_inflight_on_drop: bool,
    }
    impl InitialImageOutputMappingOwnerV1 {
        pub(super) fn new(admission: ExecutionGenerationAdmissionBindingV1, fault: u8) -> Self {
            OUTPUTS.fetch_add(1, Ordering::Relaxed);
            Self {
                admission,
                fault,
                require_inflight_on_drop: true,
            }
        }
        pub(super) fn retains_admission_exact(
            &self,
            admission: ExecutionGenerationAdmissionBindingV1,
        ) -> bool {
            self.admission == admission
        }
        pub(super) fn arm_commit(&mut self) -> Result<(), ()> {
            assert!(
                AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1
                    .try_lock()
                    .is_some(),
                "mapping arm outside runtime mutex"
            );
            if self.fault == 1 { Err(()) } else { Ok(()) }
        }
        pub(super) fn copy_exact(&self, bytes: &[u8]) -> Result<(), ()> {
            assert!(
                AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1
                    .try_lock()
                    .is_some(),
                "copy outside runtime mutex"
            );
            assert_eq!(bytes.len(), 32);
            COPIED.store(
                if self.fault == 2 { 1 } else { bytes.len() },
                Ordering::Relaxed,
            );
            if self.fault == 2 || self.fault == 3 {
                Err(())
            } else {
                Ok(())
            }
        }
    }
    impl Drop for InitialImageOutputMappingOwnerV1 {
        fn drop(&mut self) {
            let slots = AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1
                .try_lock()
                .expect("output Drop outside runtime mutex");
            if self.require_inflight_on_drop {
                assert!(slots.iter().any(|slot| matches!(slot,
                    AarchInitialGenerationRuntimeCustodySlotV1::Resident(r) if r.pair_publication.as_ref()
                        .is_some_and(|p| p.members.iter().any(|m| m.spawn_endpoint.binding_in_flight()))
                )), "output must drop before member restoration");
            }
            assert!(OUTPUTS.fetch_sub(1, Ordering::Relaxed) > 0);
        }
    }
    pub(super) fn quarantine_open_initial_images_after_endpoint_rotation(
        pid: u32,
        generation: u64,
    ) {
        assert!(
            AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1
                .try_lock()
                .is_some(),
            "quarantine outside runtime mutex"
        );
        assert_eq!(Some(pid), current_pid());
        assert!(generation > 0);
        assert_eq!(OUTPUTS.load(Ordering::Relaxed), 1);
        QUARANTINES.fetch_add(1, Ordering::Relaxed);
    }
}

#[path = "arch/aarch64/initial_spawn_endpoint.rs"]
mod adapter;

#[test]
fn actual_bind_adapter_relooks_up_moved_pair_and_keeps_copy_failures() {
    use spawn_endpoint_bind_platform::InitialImageOutputMappingOwnerV1 as Output;
    let _serial = lock_generic_selector_test_state();
    for fault in 0..6 {
        // A member keeps its endpoint for good, so each case has its own pair.
        let pid = 0x6121 + u32::from(fault) * 2;
        let identities = [identity(pid + 1, ROOT_A), identity(pid, ROOT_B)];
        let expected = identities[1];
        CURRENT_PID.store(expected.full_pid(), Ordering::Relaxed);
        QUARANTINES.store(0, Ordering::Relaxed);
        COPIED.store(0, Ordering::Relaxed);
        assert_eq!(OUTPUTS.load(Ordering::Relaxed), 0);
        let table = &TABLE;
        let res = ResId::make(abi::proc::SPAWN_ENDPOINT_RESOURCE_TYPE, expected.full_pid());
        let mut assigned = InitialSpawnEndpointMemberV1::prepare_exact(table, expected).unwrap();
        let original = table.authority_snapshot_of(res).unwrap();
        let drops = [Rc::new(Cell::new([0; 5])), Rc::new(Cell::new([0; 5]))];
        let selector = reserve_execution_generation_selector_owner_exact(110).unwrap();
        let cohort = prepare(
            [
                staged(identities[0], &drops[0]),
                staged(expected, &drops[1]),
            ],
            identities,
            &selector,
        );
        let commit = cohort.commit_identity();
        let published = cohort
            .commit_with_materializer(commit, materialize_all)
            .unwrap_or_else(|_| panic!("commit"));
        let admission = published.commit_receipt_exact().unwrap().admissions()[1];
        assigned.enter_visible_infallible(admission);
        *AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1.lock() = vec![
            AarchInitialGenerationRuntimeCustodySlotV1::Resident(Resident {
                identity: identities[0],
                pair_member: Some(PairMember {
                    identities,
                    ordinal: 0,
                }),
                pair_publication: Some(AarchInitialGenerationRuntimePairPublicationV1 {
                    identities,
                    members: [
                        Member {
                            identity: identities[0],
                            spawn_endpoint: InitialSpawnEndpointMemberV1::unassigned(),
                        },
                        Member {
                            identity: expected,
                            spawn_endpoint: assigned,
                        },
                    ],
                    retirement_permits: None,
                }),
            }),
            AarchInitialGenerationRuntimeCustodySlotV1::Resident(Resident {
                identity: expected,
                pair_member: Some(PairMember {
                    identities,
                    ordinal: 1,
                }),
                pair_publication: None,
            }),
        ];
        // Reject a different actual caller and a stale output capture before take.
        CURRENT_PID.store(identities[0].full_pid(), Ordering::Relaxed);
        let mut wrong = Output::new(admission, 0);
        wrong.require_inflight_on_drop = false;
        let wrong = adapter::begin_current_initial_spawn_endpoint_bind_exact(wrong)
            .err()
            .expect("wrong caller");
        drop(wrong);
        CURRENT_PID.store(expected.full_pid(), Ordering::Relaxed);
        // Isolate the output fence: the caller remains the assigned member.
        let peer_admission = published.commit_receipt_exact().unwrap().admissions()[0];
        let mut stale_output = Output::new(peer_admission, 0);
        stale_output.require_inflight_on_drop = false;
        drop(
            adapter::begin_current_initial_spawn_endpoint_bind_exact(stale_output)
                .err()
                .expect("wrong output alone"),
        );
        assert_eq!(table.authority_snapshot_of(res), Some(original));
        assert_eq!(QUARANTINES.load(Ordering::Relaxed), 0);
        let mut binding =
            adapter::begin_current_initial_spawn_endpoint_bind_exact(Output::new(admission, fault))
                .unwrap_or_else(|_| panic!("actual bind"));
        let duplicate =
            adapter::begin_current_initial_spawn_endpoint_bind_exact(Output::new(admission, 0))
                .err()
                .expect("simultaneous bind rejected");
        drop(duplicate);
        AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1
            .lock()
            .insert(0, AarchInitialGenerationRuntimeCustodySlotV1::Other);
        if fault != 4 {
            let rotated = binding.rotate_exact().unwrap();
            assert_eq!(rotated.meta.generation, original.meta.generation + 1);
            assert!(table.authority_snapshot_of(res).is_none());
            assert!(
                table
                    .begin_group_exit_reservation(&[expected.full_pid()])
                    .is_err()
            );
            if fault != 5 {
                let copied = binding.copy_exact(&[0x3d; 32]);
                assert_eq!(copied.is_ok(), fault == 0);
                if copied.is_ok() {
                    binding.finish(true);
                } else {
                    drop(binding);
                }
            } else {
                drop(binding);
            }
        } else {
            drop(binding);
        }
        assert_eq!(OUTPUTS.load(Ordering::Relaxed), 0);
        assert_eq!(QUARANTINES.load(Ordering::Relaxed), usize::from(fault != 4));
        assert_eq!(
            COPIED.load(Ordering::Relaxed),
            match fault {
                0 | 3 => 32,
                2 => 1,
                _ => 0,
            }
        );
        assert_eq!(
            table.authority_snapshot_of(res).unwrap().meta.generation,
            original.meta.generation + u16::from(fault != 4)
        );
        if matches!(fault, 1 | 2 | 3 | 5) {
            let mut retry = Output::new(admission, 0);
            retry.require_inflight_on_drop = false;
            drop(
                adapter::begin_current_initial_spawn_endpoint_bind_exact(retry)
                    .err()
                    .expect("unknown cannot retry"),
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
                .unwrap_or_else(|_| panic!("retire"));
        {
            let mut slots = AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1.lock();
            let AarchInitialGenerationRuntimeCustodySlotV1::Resident(head) = &mut slots[1] else {
                panic!("head");
            };
            head.pair_publication.as_mut().unwrap().retirement_permits = Some(permits);
        }
        let mut slots = AARCH_INITIAL_GENERATION_RUNTIME_CUSTODY_V1.lock();
        let AarchInitialGenerationRuntimeCustodySlotV1::Resident(head) = &mut slots[1] else {
            panic!("head");
        };
        let permits = head
            .pair_publication
            .as_mut()
            .unwrap()
            .retirement_permits
            .take()
            .unwrap();
        core::mem::forget(core::mem::take(&mut *slots));
        drop(slots);
        drop(resources);
        drop(auxiliary);
        permits.retire_all_after_runtime_teardown_infallible();
        drop(selector);
        assert_eq!(drops[0].get(), [1; 5]);
        assert_eq!(drops[1].get(), [1; 5]);
    }
}
