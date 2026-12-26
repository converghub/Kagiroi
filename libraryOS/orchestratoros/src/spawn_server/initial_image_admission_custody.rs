//! Admission-bound Orchestrator custody for initial-image creation.
//!
//! The product policy chooses exactly one dynamic class before target creation:
//! Linux uses `EndpointBound`; every other dynamic runtime uses `LocalDirect`.
//! Bootstrap remains a disjoint typed chain. The selected owner is consumed
//! together with the matching admission-bound create result and is never
//! reconstructed from a runtime, image kind, PID, or copied binding at commit.

#![forbid(unsafe_code)]

use core::marker::PhantomData;

use abi::execution_creation::{
    EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1, EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1,
    ExecutionCreationBindingV1,
};
use abi::proc::BootstrapInitialImageAdmissionV1;
use abi::spawn::RuntimeId;

use super::SpawnInitialImageTargetCustodyV1;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum InitialImageAdmissionCustodyErrorV1 {
    MissingDynamicBinding,
    UnexpectedDynamicBinding,
    WrongDynamicAdmissionClass,
    InvalidDynamicBinding,
    TargetIdentityDrift,
    InvalidBootstrapAdmission,
}

pub(super) trait DynamicAdmissionClassV1 {
    const RESERVED_CLASS: u32;
}

pub(super) struct LocalDirectAdmissionV1;
pub(super) struct EndpointBoundAdmissionV1;

impl DynamicAdmissionClassV1 for LocalDirectAdmissionV1 {
    const RESERVED_CLASS: u32 = EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1;
}

impl DynamicAdmissionClassV1 for EndpointBoundAdmissionV1 {
    const RESERVED_CLASS: u32 = EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1;
}

/// Minimal read-only view of the existing linear creating owner.
///
/// The copyable binding is mechanism evidence only. The `Owner` field below
/// remains the sole cleanup/abort custody and is never reconstructed from PID
/// or binding scalars.
trait CreatingOwnerViewV1 {
    fn target_pid(&self) -> u32;
    fn creation_binding(&self) -> Option<ExecutionCreationBindingV1>;
}

impl CreatingOwnerViewV1 for SpawnInitialImageTargetCustodyV1 {
    fn target_pid(&self) -> u32 {
        self.target
            .as_ref()
            .expect("active tracked initial-image owner")
            .proc()
            .pid()
    }

    fn creation_binding(&self) -> Option<ExecutionCreationBindingV1> {
        self.target
            .as_ref()
            .expect("active tracked initial-image owner")
            .binding()
    }
}

/// Move-only product-policy choice created before the target exists.
#[must_use = "dropping the dynamic create intent loses the selected admission class"]
pub(super) struct DynamicCreateIntentV1<Class> {
    class: PhantomData<Class>,
}

type EndpointBoundCreateIntentV1 = DynamicCreateIntentV1<EndpointBoundAdmissionV1>;
type LocalDirectCreateIntentV1 = DynamicCreateIntentV1<LocalDirectAdmissionV1>;

/// Move-only dynamic creating custody whose admission class is a type, not a
/// mutable scalar or an inferred runtime/image policy.
#[must_use = "dropping creating custody invokes the tracked owner's fail-closed cleanup"]
pub(super) struct ClassPreservingCreatingCustodyV1<Class, Owner> {
    owner: Owner,
    binding: ExecutionCreationBindingV1,
    class: PhantomData<Class>,
}

type EndpointBoundSpawnCreatingCustodyV1 =
    ClassPreservingCreatingCustodyV1<EndpointBoundAdmissionV1, SpawnInitialImageTargetCustodyV1>;
type LocalDirectSpawnCreatingCustodyV1 =
    ClassPreservingCreatingCustodyV1<LocalDirectAdmissionV1, SpawnInitialImageTargetCustodyV1>;

/// Move-only bootstrap selection retained before reserved-target creation.
#[must_use = "dropping the bootstrap create intent loses exact admission custody"]
pub(super) struct BootstrapCreateIntentV1 {
    admission: BootstrapInitialImageAdmissionV1,
}

/// Bootstrap remains a disjoint owner chain. It cannot carry a dynamic
/// creation binding or be converted into either dynamic admission class.
#[must_use = "dropping bootstrap creating custody invokes the tracked owner's fail-closed cleanup"]
pub(super) struct BootstrapCreatingCustodyV1<Owner> {
    owner: Owner,
    admission: BootstrapInitialImageAdmissionV1,
}

type BootstrapSpawnCreatingCustodyV1 = BootstrapCreatingCustodyV1<SpawnInitialImageTargetCustodyV1>;

/// The only production pre-create choice. Variants are intentionally not
/// convertible: consuming the enum preserves the class selected before create.
#[must_use = "the selected admission intent must be consumed by the matching create"]
pub(super) enum InitialImageCreateIntentV1 {
    EndpointBound(EndpointBoundCreateIntentV1),
    LocalDirect(LocalDirectCreateIntentV1),
    Bootstrap(BootstrapCreateIntentV1),
}

/// The exact post-create custody. The copyable binding/admission fields are
/// correlation evidence; each variant still owns the sole tracked cleanup
/// authority through `SpawnInitialImageTargetCustodyV1`.
#[must_use = "dropping admission-bound target custody runs fail-closed cleanup"]
pub(super) enum InitialImageAdmissionBoundTargetV1 {
    EndpointBound(EndpointBoundSpawnCreatingCustodyV1),
    LocalDirect(LocalDirectSpawnCreatingCustodyV1),
    Bootstrap(BootstrapSpawnCreatingCustodyV1),
}

impl<Class> DynamicCreateIntentV1<Class>
where
    Class: DynamicAdmissionClassV1,
{
    fn new_exact() -> Self {
        Self { class: PhantomData }
    }

    fn bind_created_exact<Owner>(
        self,
        owner: Owner,
    ) -> Result<ClassPreservingCreatingCustodyV1<Class, Owner>, InitialImageAdmissionCustodyErrorV1>
    where
        Owner: CreatingOwnerViewV1,
    {
        let binding = owner
            .creation_binding()
            .ok_or(InitialImageAdmissionCustodyErrorV1::MissingDynamicBinding)?;
        if binding.flags != Class::RESERVED_CLASS {
            return Err(InitialImageAdmissionCustodyErrorV1::WrongDynamicAdmissionClass);
        }
        abi::execution_creation::validate_execution_creation_binding_v1(&binding)
            .map_err(|_| InitialImageAdmissionCustodyErrorV1::InvalidDynamicBinding)?;
        if owner.target_pid() != binding.target_pid {
            return Err(InitialImageAdmissionCustodyErrorV1::TargetIdentityDrift);
        }
        Ok(ClassPreservingCreatingCustodyV1 {
            owner,
            binding,
            class: PhantomData,
        })
    }
}

impl<Class, Owner> ClassPreservingCreatingCustodyV1<Class, Owner> {
    fn binding_exact(&self) -> ExecutionCreationBindingV1 {
        self.binding
    }

    fn into_owner(self) -> Owner {
        self.owner
    }
}

impl BootstrapCreateIntentV1 {
    fn new_exact(
        admission: BootstrapInitialImageAdmissionV1,
    ) -> Result<Self, InitialImageAdmissionCustodyErrorV1> {
        abi::proc::validate_bootstrap_initial_image_admission_v1(&admission)
            .map_err(|_| InitialImageAdmissionCustodyErrorV1::InvalidBootstrapAdmission)?;
        Ok(Self { admission })
    }

    fn bind_created_exact<Owner>(
        self,
        owner: Owner,
    ) -> Result<BootstrapCreatingCustodyV1<Owner>, InitialImageAdmissionCustodyErrorV1>
    where
        Owner: CreatingOwnerViewV1,
    {
        if owner.creation_binding().is_some() {
            return Err(InitialImageAdmissionCustodyErrorV1::UnexpectedDynamicBinding);
        }
        if owner.target_pid() != self.admission.expected_reserved_pid {
            return Err(InitialImageAdmissionCustodyErrorV1::TargetIdentityDrift);
        }
        Ok(BootstrapCreatingCustodyV1 {
            owner,
            admission: self.admission,
        })
    }
}

impl<Owner> BootstrapCreatingCustodyV1<Owner> {
    fn admission_exact(&self) -> BootstrapInitialImageAdmissionV1 {
        self.admission
    }

    fn into_owner(self) -> Owner {
        self.owner
    }
}

impl InitialImageCreateIntentV1 {
    pub(super) fn for_dynamic_runtime(runtime: RuntimeId) -> Self {
        if runtime == RuntimeId::LINUX {
            Self::EndpointBound(EndpointBoundCreateIntentV1::new_exact())
        } else {
            Self::LocalDirect(LocalDirectCreateIntentV1::new_exact())
        }
    }

    pub(super) fn for_bootstrap(
        admission: BootstrapInitialImageAdmissionV1,
    ) -> Result<Self, InitialImageAdmissionCustodyErrorV1> {
        BootstrapCreateIntentV1::new_exact(admission).map(Self::Bootstrap)
    }

    pub(super) fn dynamic_admission_class(&self) -> Option<u32> {
        match self {
            Self::EndpointBound(_) => Some(EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1),
            Self::LocalDirect(_) => Some(EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1),
            Self::Bootstrap(_) => None,
        }
    }

    pub(super) fn bind_created_exact(
        self,
        owner: SpawnInitialImageTargetCustodyV1,
    ) -> Result<InitialImageAdmissionBoundTargetV1, InitialImageAdmissionCustodyErrorV1> {
        match self {
            Self::EndpointBound(intent) => intent
                .bind_created_exact(owner)
                .map(InitialImageAdmissionBoundTargetV1::EndpointBound),
            Self::LocalDirect(intent) => intent
                .bind_created_exact(owner)
                .map(InitialImageAdmissionBoundTargetV1::LocalDirect),
            Self::Bootstrap(intent) => intent
                .bind_created_exact(owner)
                .map(InitialImageAdmissionBoundTargetV1::Bootstrap),
        }
    }
}

impl InitialImageAdmissionBoundTargetV1 {
    pub(super) fn target(&self) -> &SpawnInitialImageTargetCustodyV1 {
        match self {
            Self::EndpointBound(custody) => &custody.owner,
            Self::LocalDirect(custody) => &custody.owner,
            Self::Bootstrap(custody) => &custody.owner,
        }
    }

    pub(super) fn into_parts(
        self,
    ) -> (
        SpawnInitialImageTargetCustodyV1,
        InitialImageAdmissionSelectionV1,
    ) {
        match self {
            Self::EndpointBound(custody) => {
                let binding = custody.binding_exact();
                (
                    custody.into_owner(),
                    InitialImageAdmissionSelectionV1::EndpointBound(binding),
                )
            }
            Self::LocalDirect(custody) => {
                let binding = custody.binding_exact();
                (
                    custody.into_owner(),
                    InitialImageAdmissionSelectionV1::LocalDirect(binding),
                )
            }
            Self::Bootstrap(custody) => {
                let admission = custody.admission_exact();
                (
                    custody.into_owner(),
                    InitialImageAdmissionSelectionV1::Bootstrap(admission),
                )
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InitialImageAdmissionSelectionV1 {
    EndpointBound(ExecutionCreationBindingV1),
    LocalDirect(ExecutionCreationBindingV1),
    Bootstrap(BootstrapInitialImageAdmissionV1),
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::capability::{CapToken, ResId, Rights};
    use abi::execution_creation::{
        EXECUTION_CREATION_ABI_VERSION_V1, EXECUTION_CREATION_BINDING_SIZE_V1,
    };
    use abi::proc::{
        BOOTSTRAP_INITIAL_IMAGE_ADMISSION_SIZE_V1, BOOTSTRAP_INITIAL_IMAGE_ADMISSION_VERSION_V1,
        PID_INDEX_BITS_V1, SPAWN_ENDPOINT_LEASE_SIZE_V1, SPAWN_ENDPOINT_LEASE_VERSION_V1,
        SPAWN_ENDPOINT_RESOURCE_TYPE, SpawnEndpointLeaseV1,
    };
    use abi::proof::{Correlation128, Digest256};
    use core::cell::Cell;
    use std::rc::Rc;

    const TARGET_PID: u32 = (4 << PID_INDEX_BITS_V1) | 9;

    struct TestCreatingOwnerV1 {
        target_pid: u32,
        binding: Option<ExecutionCreationBindingV1>,
        drop_count: Rc<Cell<usize>>,
    }

    impl CreatingOwnerViewV1 for TestCreatingOwnerV1 {
        fn target_pid(&self) -> u32 {
            self.target_pid
        }

        fn creation_binding(&self) -> Option<ExecutionCreationBindingV1> {
            self.binding
        }
    }

    impl Drop for TestCreatingOwnerV1 {
        fn drop(&mut self) {
            self.drop_count.set(self.drop_count.get() + 1);
        }
    }

    fn binding() -> ExecutionCreationBindingV1 {
        ExecutionCreationBindingV1 {
            version: EXECUTION_CREATION_ABI_VERSION_V1,
            size: EXECUTION_CREATION_BINDING_SIZE_V1,
            flags: EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1,
            transaction_generation: 7,
            target_pid: TARGET_PID,
            initiator_pid: 1,
            target_root: 0x4000,
            target_address_revision: 11,
            endpoint_pid: 2,
            endpoint_binding_generation: 13,
            registration_nonce: Correlation128::from_bytes([0x5a; 16]),
            registration_digest: Digest256::from_bytes([0xa5; 32]),
            ..ExecutionCreationBindingV1::default()
        }
    }

    fn dynamic_owner(
        binding: Option<ExecutionCreationBindingV1>,
        target_pid: u32,
        drop_count: Rc<Cell<usize>>,
    ) -> TestCreatingOwnerV1 {
        TestCreatingOwnerV1 {
            target_pid,
            binding,
            drop_count,
        }
    }

    fn bootstrap_admission() -> BootstrapInitialImageAdmissionV1 {
        let holder_pid = 1;
        BootstrapInitialImageAdmissionV1 {
            version: BOOTSTRAP_INITIAL_IMAGE_ADMISSION_VERSION_V1,
            size: BOOTSTRAP_INITIAL_IMAGE_ADMISSION_SIZE_V1,
            holder_pid,
            expected_reserved_pid: 2,
            endpoint_lease: SpawnEndpointLeaseV1 {
                version: SPAWN_ENDPOINT_LEASE_VERSION_V1,
                size: SPAWN_ENDPOINT_LEASE_SIZE_V1,
                endpoint_pid: holder_pid,
                generation: 9,
                token: CapToken {
                    res_id: ResId::make(SPAWN_ENDPOINT_RESOURCE_TYPE, holder_pid).0,
                    rights: Rights::S.bits(),
                    mac: 0x9876,
                },
            },
            ..BootstrapInitialImageAdmissionV1::default()
        }
    }

    #[test]
    fn three_owner_classes_remain_disjoint_and_move_once() {
        let endpoint_intent = EndpointBoundCreateIntentV1::new_exact();
        let endpoint_drops = Rc::new(Cell::new(0));
        let endpoint = endpoint_intent
            .bind_created_exact(dynamic_owner(
                Some(binding()),
                TARGET_PID,
                endpoint_drops.clone(),
            ))
            .expect("endpoint-bound custody");
        assert_eq!(endpoint.binding_exact(), binding());
        assert_eq!(endpoint_drops.get(), 0);
        drop(endpoint);
        assert_eq!(endpoint_drops.get(), 1);

        let local_intent = LocalDirectCreateIntentV1::new_exact();
        let local_drops = Rc::new(Cell::new(0));
        let local = local_intent
            .bind_created_exact(dynamic_owner(
                Some(ExecutionCreationBindingV1 {
                    flags: EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1,
                    ..binding()
                }),
                TARGET_PID,
                local_drops.clone(),
            ))
            .expect("local-direct custody");
        assert_eq!(
            local.binding_exact(),
            ExecutionCreationBindingV1 {
                flags: EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1,
                ..binding()
            }
        );
        assert_eq!(local_drops.get(), 0);
        drop(local);
        assert_eq!(local_drops.get(), 1);

        let bootstrap_intent =
            BootstrapCreateIntentV1::new_exact(bootstrap_admission()).expect("bootstrap intent");
        let bootstrap_drops = Rc::new(Cell::new(0));
        let bootstrap = bootstrap_intent
            .bind_created_exact(dynamic_owner(None, 2, bootstrap_drops.clone()))
            .expect("bootstrap custody");
        assert_eq!(bootstrap.admission_exact(), bootstrap_admission());
        assert_eq!(bootstrap_drops.get(), 0);
        drop(bootstrap);
        assert_eq!(bootstrap_drops.get(), 1);
    }

    #[test]
    fn typed_intents_precede_create_and_dynamic_bootstrap_crossover_drops_owner() {
        assert_eq!(
            EndpointBoundAdmissionV1::RESERVED_CLASS,
            EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1
        );
        assert_eq!(
            LocalDirectAdmissionV1::RESERVED_CLASS,
            EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1
        );

        let dynamic_intent = LocalDirectCreateIntentV1::new_exact();
        let dynamic_without_binding_drops = Rc::new(Cell::new(0));
        let result = dynamic_intent.bind_created_exact(dynamic_owner(
            None,
            TARGET_PID,
            dynamic_without_binding_drops.clone(),
        ));
        assert_eq!(
            result.err(),
            Some(InitialImageAdmissionCustodyErrorV1::MissingDynamicBinding)
        );
        assert_eq!(dynamic_without_binding_drops.get(), 1);

        let bootstrap_intent =
            BootstrapCreateIntentV1::new_exact(bootstrap_admission()).expect("bootstrap intent");
        let bootstrap_with_binding_drops = Rc::new(Cell::new(0));
        let result = bootstrap_intent.bind_created_exact(dynamic_owner(
            Some(binding()),
            2,
            bootstrap_with_binding_drops.clone(),
        ));
        assert_eq!(
            result.err(),
            Some(InitialImageAdmissionCustodyErrorV1::UnexpectedDynamicBinding)
        );
        assert_eq!(bootstrap_with_binding_drops.get(), 1);
    }

    #[test]
    fn wrong_wire_class_and_identity_drift_are_rejected() {
        for flags in [
            0,
            EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1,
            EXECUTION_CREATION_ADMISSION_LOCAL_DIRECT_V1
                | EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1,
            1 << 31,
        ] {
            let intent = LocalDirectCreateIntentV1::new_exact();
            let drops = Rc::new(Cell::new(0));
            let result = intent.bind_created_exact(dynamic_owner(
                Some(ExecutionCreationBindingV1 { flags, ..binding() }),
                TARGET_PID,
                drops.clone(),
            ));
            assert_eq!(
                result.err(),
                Some(InitialImageAdmissionCustodyErrorV1::WrongDynamicAdmissionClass)
            );
            assert_eq!(drops.get(), 1);
        }

        for invalid_binding in [
            ExecutionCreationBindingV1 {
                transaction_generation: 0,
                ..binding()
            },
            ExecutionCreationBindingV1 {
                initiator_pid: 1 << PID_INDEX_BITS_V1,
                ..binding()
            },
            ExecutionCreationBindingV1 {
                endpoint_pid: 1 << PID_INDEX_BITS_V1,
                ..binding()
            },
            ExecutionCreationBindingV1 {
                endpoint_binding_generation: 0,
                ..binding()
            },
            ExecutionCreationBindingV1 {
                registration_digest: Digest256::zero(),
                ..binding()
            },
        ] {
            let intent = EndpointBoundCreateIntentV1::new_exact();
            let drops = Rc::new(Cell::new(0));
            let result = intent.bind_created_exact(dynamic_owner(
                Some(invalid_binding),
                TARGET_PID,
                drops.clone(),
            ));
            assert_eq!(
                result.err(),
                Some(InitialImageAdmissionCustodyErrorV1::InvalidDynamicBinding)
            );
            assert_eq!(drops.get(), 1);
        }

        let intent = EndpointBoundCreateIntentV1::new_exact();
        let drops = Rc::new(Cell::new(0));
        let result = intent.bind_created_exact(dynamic_owner(
            Some(binding()),
            TARGET_PID + 1,
            drops.clone(),
        ));
        assert_eq!(
            result.err(),
            Some(InitialImageAdmissionCustodyErrorV1::TargetIdentityDrift)
        );
        assert_eq!(drops.get(), 1);
    }

    #[test]
    fn bootstrap_requires_exact_admission_and_target_without_dynamic_binding() {
        let invalid_admission = BootstrapInitialImageAdmissionV1 {
            reserved0: 1,
            ..bootstrap_admission()
        };
        let result = BootstrapCreateIntentV1::new_exact(invalid_admission);
        assert_eq!(
            result.err(),
            Some(InitialImageAdmissionCustodyErrorV1::InvalidBootstrapAdmission)
        );

        let intent =
            BootstrapCreateIntentV1::new_exact(bootstrap_admission()).expect("bootstrap intent");
        let drops = Rc::new(Cell::new(0));
        let result = intent.bind_created_exact(dynamic_owner(None, 3, drops.clone()));
        assert_eq!(
            result.err(),
            Some(InitialImageAdmissionCustodyErrorV1::TargetIdentityDrift)
        );
        assert_eq!(drops.get(), 1);
    }
}
