#![cfg(test)]

//! Executes the actual bootstrap-create/V3 creator, output owner and MappingLease registry.
//! Proc, RES, CapTable, paging allocation and abort are fault-injection leaves;
//! their authority algorithms and privileged execution are not proved here.

use super::*;
use abi::namespace::{NamespaceConfig, NamespaceId};
use abi::proc::{
    BOOTSTRAP_INITIAL_IMAGE_ADMISSION_SIZE_V1, BOOTSTRAP_INITIAL_IMAGE_ADMISSION_VERSION_V1,
    BOOTSTRAP_INITIAL_IMAGE_DELIVERY_SIZE_V1, BootstrapInitialImageAdmissionV1,
    BootstrapInitialImageDeliveryV1, ENV_ABORT_RESOURCE_TYPE, ENV_CREATE_REQUEST_SIZE_V3,
    ENV_CREATE_REQUEST_VERSION_V3, ENV_CREATE_RESULT_SIZE_V3, ENV_CREATION_PHASE_CREATING,
    ENV_ROOT_RESOURCE_TYPE, EnvCreateRequestV3, EnvCreateResultV3,
    INITIAL_IMAGE_CREATION_INPUTS_SIZE_V2, InitialImageCreationInputsV2,
    SPAWN_ENDPOINT_LEASE_SIZE_V1, SPAWN_ENDPOINT_LEASE_VERSION_V1, SPAWN_ENDPOINT_RESOURCE_TYPE,
    SpawnEndpointLeaseV1, validate_bootstrap_initial_image_admission_v1,
    validate_bootstrap_initial_image_delivery_v1, validate_env_create_request_v3,
    validate_env_create_result_v3,
};
use alloc::collections::BTreeMap;
use core::marker::PhantomData;

const CHILD_ROOT: u64 = 0x5200_0000;
const CHILD: u32 = 0x0002_002b;
const REQUEST: u64 = 0x1000;
const NAMESPACE: u64 = 0x2000;
const BOOTINFO: u64 = 0x3000;
const MAC: u64 = 0x1234;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    None,
    InputCopy,
    NamespaceCopy,
    BootInfoCopy,
    DigestMismatch,
    Prepare,
    Tables,
    BootInfo,
    Registration,
    Digest,
    TablesBorrow,
    Seal,
    ReadonlyCommitment,
    RootClaim,
    OldRoot,
    AbortClaim,
    OldAbort,
    Bind,
    Install,
    IdentityMissing,
    IdentityRoot,
    IdentityZero,
    Namespace,
    Arm,
    Cap,
    InvalidResult,
    CopyBefore,
    CopyPrefix,
    CopyComplete,
    Pin,
    PinClosed,
    WrongPin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Meta {
    owner: u32,
    generation: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Authority {
    meta: Meta,
}
#[derive(Clone, Copy)]
struct Resource {
    authority: Authority,
    locked: bool,
}

struct State {
    fault: Fault,
    inputs: BTreeMap<u64, Vec<u8>>,
    copy_counts: BTreeMap<u64, usize>,
    mutate_inputs_on_prepare: bool,
    request_ptr: u64,
    namespace_ptr: u64,
    expected_bootinfo: Vec<u8>,
    resources: BTreeMap<u32, Resource>,
    endpoint_pins: usize,
    target: u32,
    tables_live: usize,
    storage_live: usize,
    tables_reclaimed: usize,
    storage_reclaimed: usize,
    retained: Option<Registration>,
    published: bool,
    incarnation: u64,
    namespace: Option<NamespaceConfig>,
    cap_slots: usize,
    cap_epoch: u64,
    aborts: usize,
}
std::thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}
fn state<T>(f: impl FnOnce(&State) -> T) -> T {
    STATE.with_borrow(|s| f(s.as_ref().unwrap()))
}
fn state_mut<T>(f: impl FnOnce(&mut State) -> T) -> T {
    STATE.with_borrow_mut(|s| f(s.as_mut().unwrap()))
}
fn fault(at: Fault) -> bool {
    state(|s| s.fault == at)
}
fn event(name: &'static str) {
    with_hw_mut(|h| h.events.push(name));
}
fn child_mapping_operation() {
    let guard = mapping_guard();
    assert!(
        guard
            .registry
            .mutation_allowed_for_root(CHILD_ROOT, 0, 4096)
    );
    assert!(
        !guard
            .registry
            .mutation_allowed_for_root(ROOT, START & !0xfff, 4096)
    );
}

// Move-only allocation leaves deliberately do not reclaim themselves on Drop.
// Registration, unlike a naked allocation owner, owns its rollback operation.
struct Storage {
    bytes: Option<Box<[u8]>>,
}
impl Storage {
    fn physical_start(&self) -> u64 {
        self.bytes.as_ref().unwrap().as_ptr() as u64
    }
    fn reclaim_exact(mut self) {
        assert!(self.bytes.take().is_some());
        state_mut(|s| {
            s.storage_live -= 1;
            s.storage_reclaimed += 1;
        });
        event("storage_reclaim");
    }
}
impl Drop for Storage {
    fn drop(&mut self) {
        assert!(self.bytes.is_none(), "unreclaimed naked BootInfo owner");
    }
}
#[derive(Clone, Copy)]
struct Tables {
    l0_phys: u64,
    l2_low_phys: u64,
    l2_userhi_phys: u64,
    l2_userhi13_phys: u64,
    l2_private_phys: abi::aarch64_private_memory::PrivateL2,
}
pub(crate) struct TablesOwner {
    live: bool,
    storage: Option<Storage>,
}
impl TablesOwner {
    fn tables(&self) -> Tables {
        Tables {
            l0_phys: CHILD_ROOT,
            l2_low_phys: CHILD_ROOT + 4096,
            l2_userhi_phys: CHILD_ROOT + 8192,
            l2_userhi13_phys: CHILD_ROOT + 12288,
            l2_private_phys: core::array::from_fn(|index| CHILD_ROOT + 16384 + index as u64 * 4096),
        }
    }
    fn reclaim_unpublished(mut self) -> Result<(), Self> {
        // This is the unpublished path. It does not take an execution writer.
        let guard = mapping_guard();
        assert!(
            guard
                .registry
                .mutation_allowed_for_root(CHILD_ROOT, 0, 4096)
        );
        drop(guard);
        if let Some(storage) = self.storage.take() {
            storage.reclaim_exact();
        }
        self.live = false;
        state_mut(|s| {
            s.tables_live -= 1;
            s.tables_reclaimed += 1;
        });
        event("tables_reclaim");
        Ok(())
    }
    fn seal_bootinfo_exact(
        &mut self,
        pid: u32,
        storage: Storage,
        len: usize,
        digest: abi::proof::Digest256,
    ) -> Result<
        (),
        (
            creator_platform::proc::bootinfo_seal::BootInfoSealRejectV1,
            Storage,
        ),
    > {
        assert_eq!(pid, state(|s| s.target));
        assert_eq!(len, state(|s| s.expected_bootinfo.len()));
        assert_eq!(
            digest,
            abi::bootinfo::bootinfo_content_digest_v1(&storage.bytes.as_ref().unwrap()[..len])
        );
        child_mapping_operation();
        event("seal");
        if fault(Fault::Seal)
            || abi::bootinfo::validate_bootinfo_blob_structure_v1(
                &storage.bytes.as_ref().unwrap()[..len],
            )
            .is_err()
        {
            return Err((
                creator_platform::proc::bootinfo_seal::BootInfoSealRejectV1::InvalidIdentity,
                storage,
            ));
        }
        assert!(self.storage.replace(storage).is_none());
        Ok(())
    }
}
impl Drop for TablesOwner {
    fn drop(&mut self) {
        assert!(!self.live, "unreclaimed naked tables owner");
    }
}
struct Registration {
    pid: u32,
    entry: creator_platform::proc::ProcEntry,
    tables: Option<TablesOwner>,
    bound: bool,
    readonly_committed: bool,
}
impl Registration {
    fn capture_readonly_cap_commitment(
        &mut self,
        input_digest: abi::proof::Digest256,
    ) -> Result<(), ()> {
        assert!(self.bound && !self.readonly_committed);
        let tables = self.tables.as_ref().unwrap();
        let storage = tables
            .storage
            .as_ref()
            .expect("actual seal precedes capture");
        let len = state(|s| s.expected_bootinfo.len());
        assert_eq!(
            input_digest,
            abi::bootinfo::bootinfo_content_digest_v1(&storage.bytes.as_ref().unwrap()[..len])
        );
        event("readonly_commitment");
        if fault(Fault::ReadonlyCommitment) {
            return Err(());
        }
        self.readonly_committed = true;
        Ok(())
    }
    fn prepare_initial_export(
        &mut self,
        creator: u32,
        _abort_claim: &creator_platform::cap::res_table::ResClaimPublicationCustodyV1<
            'static,
            { creator_platform::cap::res_table::RES_TABLE_SIZE },
        >,
        _request: &abi::initial_image_export::InitialImageExportRequestV1,
        _namespace: NamespaceId,
        _input_digest: abi::proof::Digest256,
        _base: &[u8],
    ) -> Result<Vec<u8>, ()> {
        // This harness executes the real syscall compositor, not the Kernel
        // allocator/event/CapSlot producer. Inject its pre-publication error.
        assert_eq!(creator, PID);
        assert!(self.bound);
        event("export_prepare_rejected");
        Err(())
    }

    fn pid(&self) -> u32 {
        self.pid
    }
    fn unpublished_user_tables_mut(&mut self) -> Result<&mut TablesOwner, ()> {
        if fault(Fault::TablesBorrow) {
            Err(())
        } else {
            Ok(self.tables.as_mut().unwrap())
        }
    }
    fn bind_creation_authority(
        &mut self,
        creator: u32,
        res: u32,
        generation: u32,
    ) -> Result<(), ()> {
        assert_eq!(creator, PID);
        assert_eq!(
            res,
            abi::capability::ResId::make(ENV_ABORT_RESOURCE_TYPE, self.pid).0
        );
        assert_eq!(generation, 9);
        event("bind_creation");
        if fault(Fault::Bind) {
            return Err(());
        }
        self.bound = true;
        Ok(())
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(tables) = self.tables.take() {
            event("registration_drop");
            assert!(tables.reclaim_unpublished().is_ok());
        }
    }
}

fn validate_user_range(ptr: u64, len: usize) -> bool {
    ptr != 0 && len != 0 && ptr.checked_add(len as u64).is_some()
}
/// The waiting input copy of the creator's request: the same lock-free prefix
/// (no pin, reader or registry held), so the same observed copy.
fn copy_unlocked_from_user(ptr: u64, out: &mut [u8]) -> Result<(), ()> {
    copy_bytes_from_user(ptr, out)
}
fn copy_bytes_from_user(ptr: u64, out: &mut [u8]) -> Result<(), ()> {
    // User input copy must precede the output reservation and all child effects.
    with_hw(|h| assert_eq!((h.pins, h.readers, h.registry_held), (0, 0, false)));
    let namespace = ptr == state(|s| s.namespace_ptr);
    event(if namespace {
        "namespace_copy"
    } else if ptr == BOOTINFO {
        "bootinfo_copy"
    } else {
        "request_copy"
    });
    if ptr == START {
        state_mut(|s| *s.copy_counts.entry(ptr).or_default() += 1);
        with_hw(|h| out.copy_from_slice(&h.pages.0[4095..4095 + out.len()]));
        return Ok(());
    }
    state_mut(|s| {
        *s.copy_counts.entry(ptr).or_default() += 1;
        if (namespace && s.fault == Fault::NamespaceCopy)
            || (!namespace && s.fault == Fault::InputCopy)
            || (ptr == BOOTINFO && s.fault == Fault::BootInfoCopy)
        {
            return Err(());
        }
        let bytes = s.inputs.get(&ptr).ok_or(())?;
        if bytes.len() != out.len() {
            return Err(());
        }
        out.copy_from_slice(bytes);
        Ok(())
    })
}
unsafe fn alloc_user_pagetables() -> Option<TablesOwner> {
    event("tables_alloc");
    child_mapping_operation();
    if fault(Fault::Tables) {
        return None;
    }
    state_mut(|s| s.tables_live += 1);
    Some(TablesOwner {
        live: true,
        storage: None,
    })
}

// This leaf checks the actual creator's cleanup frontier. The production abort
// / quarantine algorithm is intentionally not replaced by a second model here.
fn abort_or_quarantine_create_failure(
    target: u32,
    creator: u32,
    token: abi::capability::CapToken,
    root: u64,
) {
    assert_cleanup_can_take_child_writer();
    assert_eq!(
        (target, creator, root),
        (state(|s| s.target), PID, CHILD_ROOT)
    );
    assert_eq!(
        { token.res_id },
        abi::capability::ResId::make(ENV_ABORT_RESOURCE_TYPE, target).0
    );
    state(|s| {
        let root = s.resources[&abi::capability::ResId::make(ENV_ROOT_RESOURCE_TYPE, target).0];
        let abort = s.resources[&{ token.res_id }];
        assert_eq!(root.authority.meta.owner, 0);
        assert_eq!(abort.authority.meta.owner, PID);
        assert!(!root.locked && !abort.locked);
        assert!(s.published);
        assert_eq!((s.cap_slots, s.cap_epoch), (0, 40));
    });
    event("abort");
    let retained = state_mut(|s| {
        s.aborts += 1;
        s.published = false;
        s.retained.take().unwrap()
    });
    drop(retained);
    let mut guard = mapping_guard();
    guard
        .registry
        .detach_pid(
            target,
            abi::mapping_lease::MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN,
        )
        .unwrap();
    drop(guard);
    state_mut(|s| {
        let r = s.resources.get_mut(&{ token.res_id }).unwrap();
        r.authority.meta.owner = 0;
        r.authority.meta.generation += 1;
    });
}

mod creator_platform {
    use super::*;
    pub(crate) mod cap {
        use super::*;
        pub(crate) use abi::capability::{CapToken as Capability, Rights};
        pub(crate) mod resid {
            pub(crate) use abi::capability::ResId;
        }
        pub(crate) fn make_mac(_: u32, _: u32) -> u64 {
            MAC
        }
        pub(crate) fn verify_with_authority(token: &Capability, authority: Authority) -> bool {
            token.mac == MAC && authority.meta.owner != 0
        }
        pub(crate) mod res_table {
            use super::*;
            pub(crate) const RES_TABLE_SIZE: usize = 16;
            pub(crate) struct ResClaimPublicationCustodyV1<'a, const N: usize> {
                res: u32,
                old: Resource,
                fresh: bool,
                live: bool,
                lifetime: PhantomData<&'a ()>,
            }
            impl<const N: usize> ResClaimPublicationCustodyV1<'_, N> {
                pub(crate) fn newly_acquired_authority_exact(
                    &self,
                    res: resid::ResId,
                    owner: u32,
                ) -> Option<Authority> {
                    assert_eq!(res.0, self.res);
                    let a = state(|s| s.resources[&self.res].authority);
                    assert_eq!(a.meta.owner, owner);
                    self.fresh.then_some(a)
                }
                pub(crate) fn rollback_capability_publication(self) {
                    drop(self);
                }
                pub(crate) fn complete_capability_publication(mut self) {
                    state_mut(|s| s.resources.get_mut(&self.res).unwrap().locked = false);
                    self.live = false;
                    event(
                        if resid::ResId::new(self.res).ty() == ENV_ROOT_RESOURCE_TYPE {
                            "root_publish"
                        } else {
                            "abort_publish"
                        },
                    );
                }
            }
            impl<const N: usize> Drop for ResClaimPublicationCustodyV1<'_, N> {
                fn drop(&mut self) {
                    if self.live {
                        state_mut(|s| {
                            let r = s.resources.get_mut(&self.res).unwrap();
                            assert!(r.locked);
                            if self.fresh {
                                r.authority.meta.owner = 0;
                                r.authority.meta.generation += 1;
                                r.locked = false;
                            } else {
                                *r = self.old;
                            }
                        });
                        event(
                            if resid::ResId::new(self.res).ty() == ENV_ROOT_RESOURCE_TYPE {
                                "root_rollback"
                            } else {
                                "abort_rollback"
                            },
                        );
                    }
                }
            }
            pub(crate) struct Table;
            pub(crate) struct Pin {
                res: u32,
                authority: Authority,
            }
            impl Pin {
                pub(crate) fn matches_authority_exact(
                    &self,
                    res: resid::ResId,
                    authority: Authority,
                ) -> bool {
                    self.res == res.0 && self.authority == authority
                }
            }
            impl Drop for Pin {
                fn drop(&mut self) {
                    state_mut(|s| s.endpoint_pins -= 1);
                    event("endpoint_unpin");
                }
            }
            impl Table {
                pub(crate) fn authority_snapshot_of(&self, res: resid::ResId) -> Option<Authority> {
                    state(|s| s.resources.get(&res.0).map(|r| r.authority))
                }
                pub(crate) fn pin_authority_unless_closed(
                    &self,
                    res: resid::ResId,
                    a: Authority,
                ) -> Result<Pin, bool> {
                    assert_eq!(res.ty(), SPAWN_ENDPOINT_RESOURCE_TYPE);
                    assert_eq!(a.meta.owner, PID);
                    if fault(Fault::Pin) || fault(Fault::PinClosed) {
                        return Err(fault(Fault::PinClosed));
                    }
                    state_mut(|s| s.endpoint_pins += 1);
                    event("endpoint_pin");
                    Ok(Pin {
                        res: if fault(Fault::WrongPin) {
                            res.0 ^ 1
                        } else {
                            res.0
                        },
                        authority: a,
                    })
                }
                pub(crate) fn claim_with_publication_custody(
                    &'static self,
                    res: resid::ResId,
                    owner: u32,
                ) -> Result<ResClaimPublicationCustodyV1<'static, RES_TABLE_SIZE>, ()>
                {
                    let root = res.ty() == ENV_ROOT_RESOURCE_TYPE;
                    event(if root { "root_claim" } else { "abort_claim" });
                    if fault(if root {
                        Fault::RootClaim
                    } else {
                        Fault::AbortClaim
                    }) {
                        return Err(());
                    }
                    let fresh = !fault(if root {
                        Fault::OldRoot
                    } else {
                        Fault::OldAbort
                    });
                    let old = Resource {
                        authority: Authority {
                            meta: Meta {
                                owner: if fresh { 0 } else { owner },
                                generation: 9,
                            },
                        },
                        locked: false,
                    };
                    state_mut(|s| {
                        assert!(
                            s.resources
                                .insert(
                                    res.0,
                                    Resource {
                                        authority: Authority {
                                            meta: Meta {
                                                owner,
                                                generation: 9
                                            }
                                        },
                                        locked: true
                                    }
                                )
                                .is_none()
                        );
                    });
                    Ok(ResClaimPublicationCustodyV1 {
                        res: res.0,
                        old,
                        fresh,
                        live: true,
                        lifetime: PhantomData,
                    })
                }
            }
        }
        pub(crate) mod table {
            use super::*;
            pub(crate) struct CapTableHiddenPublicationReservationV1 {
                live: bool,
            }
            pub(crate) fn reserve_hidden_publication(
                pid: u32,
                token: Capability,
                ns: NamespaceId,
                domain: abi::capability::CapabilityDomain,
                root: bool,
            ) -> Result<CapTableHiddenPublicationReservationV1, ()> {
                assert_eq!(pid, state(|s| s.target));
                assert_eq!(
                    { token.res_id },
                    resid::ResId::make(ENV_ROOT_RESOURCE_TYPE, pid).0
                );
                assert_eq!(ns, state(|s| s.namespace.unwrap().pid));
                assert_eq!(domain, abi::capability::CapabilityDomain::PID);
                assert!(root);
                begin_cap();
                if fault(Fault::Cap) {
                    end_cap();
                    return Err(());
                }
                if fault(Fault::CopyBefore) {
                    with_hw_mut(|h| h.admission = None);
                }
                if fault(Fault::CopyPrefix) {
                    with_hw_mut(|h| h.fail_second_copy_page = true);
                }
                if fault(Fault::CopyComplete) {
                    with_hw_mut(|h| h.close_selector_on_last_copy_page = true);
                }
                Ok(CapTableHiddenPublicationReservationV1 { live: true })
            }
            impl CapTableHiddenPublicationReservationV1 {
                pub(crate) fn commit_infallible_with_resource_claim(
                    mut self,
                    claim: res_table::ResClaimPublicationCustodyV1<
                        'static,
                        { res_table::RES_TABLE_SIZE },
                    >,
                ) {
                    with_hw(|h| {
                        assert!(h.cap_held);
                        assert_ne!(h.pages.0[4095], 0xa5);
                        assert_ne!(h.pages.0[4096], 0xa5);
                    });
                    state_mut(|s| {
                        assert_eq!((s.cap_slots, s.cap_epoch), (0, 40));
                        s.cap_slots = 1;
                        s.cap_epoch += 1;
                    });
                    event("cap_commit");
                    claim.complete_capability_publication();
                    self.live = false;
                    end_cap();
                }
            }
            impl Drop for CapTableHiddenPublicationReservationV1 {
                fn drop(&mut self) {
                    if self.live {
                        end_cap();
                    }
                }
            }
        }
    }
    pub(crate) static RES_TABLE: cap::res_table::Table = cap::res_table::Table;
    pub(crate) mod memory {
        pub(crate) mod mapping_lease {
            pub(crate) use super::super::super::super::output::InitialImageOutputMappingOwnerV1;
            use super::super::*;
            pub(crate) fn execution_address_identity_for_pid(pid: u32) -> Option<(u64, u64)> {
                assert_eq!(pid, state(|s| s.target));
                event("child_identity");
                if fault(Fault::IdentityMissing) {
                    return None;
                }
                Some((
                    if fault(Fault::IdentityRoot) {
                        CHILD_ROOT + 4096
                    } else {
                        CHILD_ROOT
                    },
                    if fault(Fault::IdentityZero) {
                        0
                    } else {
                        state(|s| s.incarnation)
                    },
                ))
            }
        }
    }
    pub(crate) mod arch {
        pub(crate) mod aarch64 {
            use super::super::*;
            pub(crate) fn phys_to_virt(pa: u64) -> *mut u8 {
                pa as *mut u8
            }
            pub(crate) mod paging {
                use super::*;
                pub(crate) fn alloc_user_bootinfo_block_2m_typed() -> Option<Storage> {
                    event("storage_alloc");
                    if fault(Fault::BootInfo) {
                        return None;
                    }
                    state_mut(|s| s.storage_live += 1);
                    Some(Storage {
                        bytes: Some(alloc::vec![0xa5; 0x20_0000].into_boxed_slice()),
                    })
                }
                pub(crate) fn unpublished_bootinfo_content_digest_v1(
                    storage: &Storage,
                    len: usize,
                ) -> Result<abi::proof::Digest256, ()> {
                    let bytes = storage.bytes.as_ref().unwrap();
                    assert_eq!(bytes[..len], state(|s| s.expected_bootinfo.clone()));
                    assert!(bytes[len..].iter().all(|b| *b == 0));
                    event("digest");
                    if fault(Fault::Digest) {
                        Err(())
                    } else if fault(Fault::DigestMismatch) {
                        Ok(abi::proof::Digest256::from_bytes([0x55; 32]))
                    } else {
                        Ok(abi::bootinfo::bootinfo_content_digest_v1(&bytes[..len]))
                    }
                }
            }
            pub(crate) mod usermode {
                pub(crate) mod copy {
                    use super::super::*;
                    pub(crate) fn prepare_initial_image_output(
                        ptr: u64,
                        len: usize,
                    ) -> Result<InitialImageOutputMappingOwnerV1, ()> {
                        assert_eq!(ptr, START);
                        event("output_prepare");
                        if fault(Fault::Prepare) {
                            return Err(());
                        }
                        state_mut(|s| {
                            if s.mutate_inputs_on_prepare {
                                for bytes in s.inputs.values_mut() {
                                    bytes.fill(0xff);
                                }
                            }
                        });
                        with_hw_mut(|h| {
                            assert_eq!((h.pins, h.readers), (0, 0));
                            h.pins = 1;
                            h.readers = 1;
                        });
                        let mapping = mapping_guard();
                        InitialImageOutputMappingOwnerV1::prepare(InitialImageOutputCaptureV1 {
                            pinned_tables: initial_image_output_platform::PinnedUserPageTablesV1,
                            mapping,
                            user_access:
                                initial_image_output_platform::PreparedExecutionUserAccessReaderV1,
                            pid: PID,
                            root: ROOT,
                            address_space_incarnation: with_hw(|h| h.incarnation),
                            address_revision: REVISION,
                            start: START,
                            len,
                        })
                    }
                }
            }
        }
    }
    pub(crate) mod proc {
        use super::*;
        #[derive(Clone, Copy)]
        pub(crate) struct ProcEntry {
            pub cr3_phys: u64,
            pub entry: u64,
            pub stack: u64,
            pub l2_low_phys: u64,
            pub l2_userhi_phys: u64,
            pub l2_userhi13_phys: u64,
            pub l2_private_phys: abi::aarch64_private_memory::PrivateL2,
            pub creation_phase: u8,
        }
        impl Default for ProcEntry {
            fn default() -> Self {
                Self {
                    cr3_phys: 0,
                    entry: 0,
                    stack: 0,
                    l2_low_phys: 0,
                    l2_userhi_phys: 0,
                    l2_userhi13_phys: 0,
                    l2_private_phys: [0; abi::aarch64_private_memory::PRIVATE_SLOTS],
                    creation_phase: 0,
                }
            }
        }
        impl ProcEntry {
            pub(crate) fn new() -> Self {
                Self::default()
            }
        }
        pub(crate) fn current_pid() -> Option<u32> {
            with_hw(|h| h.pid)
        }
        pub(crate) fn proc_group_exit_preclaimed_fail_stop() -> ! {
            panic!("creator invariant fail-stop")
        }
        pub(crate) fn is_reserved_pid(pid: u32) -> bool {
            pid < 32
        }
        fn reserve(pid: u32, entry: ProcEntry, tables: TablesOwner) -> Result<Registration, ()> {
            event("registration");
            child_mapping_operation();
            assert_eq!(pid, state(|s| s.target));
            assert_eq!(
                (entry.cr3_phys, entry.entry, entry.stack),
                (CHILD_ROOT, 0, 0)
            );
            assert_eq!(entry.creation_phase, ENV_CREATION_PHASE_CREATING);
            assert_eq!(
                (
                    entry.l2_low_phys,
                    entry.l2_userhi_phys,
                    entry.l2_userhi13_phys,
                    entry.l2_private_phys
                ),
                (
                    CHILD_ROOT + 4096,
                    CHILD_ROOT + 8192,
                    CHILD_ROOT + 12288,
                    core::array::from_fn(|index| CHILD_ROOT + 16384 + index as u64 * 4096)
                )
            );
            if fault(Fault::Registration) {
                assert!(tables.reclaim_unpublished().is_ok());
                return Err(());
            }
            Ok(Registration {
                pid,
                entry,
                tables: Some(tables),
                bound: false,
                readonly_committed: false,
            })
        }
        pub(crate) fn reserve_exact_initial_image_registration(
            pid: u32,
            entry: ProcEntry,
            tables: TablesOwner,
        ) -> Result<Registration, ()> {
            reserve(pid, entry, tables)
        }
        pub(crate) fn reserve_dynamic_initial_image_registration(
            entry: ProcEntry,
            tables: TablesOwner,
        ) -> Result<Registration, ()> {
            reserve(CHILD, entry, tables)
        }
        pub(crate) mod bootinfo_seal {
            pub(crate) enum BootInfoSealRejectV1 {
                InvalidIdentity,
            }
        }
        pub(crate) mod initial_image {
            use super::*;
            pub(crate) struct DynamicInitialImageIntentV1 {
                pub admission_class: u32,
                pub initiator_pid: u32,
                pub endpoint_pid: u32,
                pub endpoint_binding_generation: u64,
                pub registration_nonce: abi::proof::Correlation128,
                pub registration_digest: abi::proof::Digest256,
            }
            pub(crate) struct BootstrapBinding {
                pub seal_generation: u64,
            }
            fn install(registration: Registration) -> Result<(), ()> {
                event("install");
                child_mapping_operation();
                assert!(
                    registration.bound
                        && registration.readonly_committed
                        && registration.tables.as_ref().unwrap().storage.is_some()
                );
                if fault(Fault::Install) {
                    return Err(());
                } // Natural registration Drop runs here.
                let mut guard = mapping_guard();
                let incarnation = guard
                    .registry
                    .attach_pid(
                        registration.pid,
                        super::super::super::super::super::identity(CHILD_ROOT),
                    )
                    .unwrap();
                drop(guard);
                state_mut(|s| {
                    assert!(!s.published);
                    s.published = true;
                    s.incarnation = incarnation;
                    s.retained = Some(registration);
                });
                event("proc_publish_creating");
                Ok(())
            }
            pub(crate) fn install_delivered_bootstrap_initial_image(
                registration: Registration,
                creator: u32,
                abort: Authority,
                _: &cap::res_table::ResClaimPublicationCustodyV1<
                    'static,
                    { cap::res_table::RES_TABLE_SIZE },
                >,
            ) -> Result<BootstrapBinding, ()> {
                assert_eq!((creator, abort.meta.owner), (PID, PID));
                install(registration)?;
                Ok(BootstrapBinding { seal_generation: 7 })
            }
            pub(crate) fn install_dynamic_initial_image(
                registration: Registration,
                intent: DynamicInitialImageIntentV1,
            ) -> Result<abi::execution_creation::ExecutionCreationBindingV1, ()> {
                let pid = registration.pid;
                install(registration)?;
                Ok(abi::execution_creation::ExecutionCreationBindingV1 {
                    version: abi::execution_creation::EXECUTION_CREATION_ABI_VERSION_V1,
                    size: abi::execution_creation::EXECUTION_CREATION_BINDING_SIZE_V1,
                    flags: intent.admission_class,
                    transaction_generation: 7,
                    target_pid: pid,
                    initiator_pid: intent.initiator_pid,
                    target_root: CHILD_ROOT,
                    target_address_revision: 11,
                    endpoint_pid: intent.endpoint_pid,
                    endpoint_binding_generation: intent.endpoint_binding_generation,
                    registration_nonce: intent.registration_nonce,
                    registration_digest: if fault(Fault::InvalidResult) {
                        abi::proof::Digest256::from_bytes([0xee; 32])
                    } else {
                        intent.registration_digest
                    },
                    ..abi::execution_creation::ExecutionCreationBindingV1::default()
                })
            }
        }
    }
    pub(crate) mod namespace {
        use super::*;
        pub(crate) fn assign(pid: u32, cfg: NamespaceConfig) -> Result<(), ()> {
            assert_eq!(pid, state(|s| s.target));
            event("namespace_assign");
            if fault(Fault::Namespace) {
                return Err(());
            }
            state_mut(|s| s.namespace = Some(cfg));
            Ok(())
        }
        pub(crate) fn binding_or_unbound(pid: u32) -> NamespaceConfig {
            assert_eq!(pid, state(|s| s.target));
            event("namespace_binding");
            if fault(Fault::Arm) {
                with_hw_mut(|h| h.admission = None);
            }
            state(|s| s.namespace.unwrap())
        }
    }
    pub(crate) mod log {
        use super::*;
        pub(crate) fn inherit_route(creator: u32, pid: u32) {
            assert_eq!((creator, pid), (PID, state(|s| s.target)));
            event("inherit_route");
        }
    }
    pub(crate) mod sched {
        pub(crate) mod config {
            use super::super::*;
            pub(crate) fn init_pid(pid: u32) {
                assert_eq!(pid, state(|s| s.target));
                event("sched_init");
            }
        }
    }
}

mod creator {
    use super::creator_platform as kernel;
    use super::*;
    include!("../../arch/aarch64/syscall/initial_image_create.rs");
    pub(super) fn run(bootstrap: bool) -> isize {
        run_with_input_len(bootstrap, INITIAL_IMAGE_CREATION_INPUTS_SIZE_V2 as u64)
    }

    pub(super) fn run_with_input_len(bootstrap: bool, input_len: u64) -> isize {
        let (request_ptr, ns_ptr) = state(|s| (s.request_ptr, s.namespace_ptr));
        let ns_len = if ns_ptr == 0 { 0 } else { input_len };
        if bootstrap {
            sys_exo_create_bootstrap_initial_image(
                START,
                BOOTSTRAP_INITIAL_IMAGE_DELIVERY_SIZE_V1 as u64,
                1,
                ns_ptr,
                ns_len,
                request_ptr,
            )
        } else {
            sys_exo_create_env_v3(
                START,
                ENV_CREATE_RESULT_SIZE_V3 as u64,
                request_ptr,
                ENV_CREATE_REQUEST_SIZE_V3 as u64,
                ns_ptr,
                ns_len,
            )
        }
    }
}

fn bytes<T: Copy>(value: &T) -> Vec<u8> {
    unsafe {
        core::slice::from_raw_parts((value as *const T).cast::<u8>(), core::mem::size_of::<T>())
            .to_vec()
    }
}
fn request() -> EnvCreateRequestV3 {
    EnvCreateRequestV3 {
        version: ENV_CREATE_REQUEST_VERSION_V3,
        size: ENV_CREATE_REQUEST_SIZE_V3,
        flags: abi::execution_creation::EXECUTION_CREATION_ADMISSION_ENDPOINT_BOUND_V1,
        initiator_pid: PID,
        endpoint_lease: SpawnEndpointLeaseV1 {
            version: SPAWN_ENDPOINT_LEASE_VERSION_V1,
            size: SPAWN_ENDPOINT_LEASE_SIZE_V1,
            endpoint_pid: PID,
            generation: 9,
            token: abi::capability::CapToken {
                res_id: abi::capability::ResId::make(SPAWN_ENDPOINT_RESOURCE_TYPE, PID).0,
                rights: abi::capability::Rights::S.bits(),
                mac: MAC,
            },
        },
        registration_nonce: abi::proof::Correlation128::from_bytes([0x5a; 16]),
        registration_digest: abi::proof::Digest256::from_bytes([0xa5; 32]),
        ..EnvCreateRequestV3::default()
    }
}
// Explicit test-only wire fixture; no runtime evidence is synthesized.
fn valid_bootinfo() -> Vec<u8> {
    bootinfo_with_caps(300)
}
fn bootinfo_with_caps(count: usize) -> Vec<u8> {
    use abi::bootinfo::{BOOTREC_CAP_ARRAY, BOOTREC_END, BOOTREC_VERSION_V1};
    use abi::version::{
        EXO_ABI_ARCH_AARCH64, EXO_ABI_CALLCONV_AAPCS64, EXO_ABI_ENDIAN_LE,
        EXO_ABI_FEATURES_AARCH64_V1, EXO_ABI_MAGIC, EXO_ABI_MAJOR, EXO_ABI_MINOR,
        EXO_ABI_PTR_WIDTH_64,
    };
    // 300 capability records exercise a real page crossing and a short last page.
    let len = 32 + 8 + count * 16 + 8;
    let mut blob = alloc::vec![0; len];
    blob[0..4].copy_from_slice(&EXO_ABI_MAGIC.to_le_bytes());
    blob[4..6].copy_from_slice(&EXO_ABI_MAJOR.to_le_bytes());
    blob[6..8].copy_from_slice(&EXO_ABI_MINOR.to_le_bytes());
    blob[8..10].copy_from_slice(&32u16.to_le_bytes());
    blob[10..14].copy_from_slice(&[
        EXO_ABI_ARCH_AARCH64,
        EXO_ABI_ENDIAN_LE,
        EXO_ABI_PTR_WIDTH_64,
        EXO_ABI_CALLCONV_AAPCS64,
    ]);
    blob[14..16].copy_from_slice(&1u16.to_le_bytes());
    blob[20..24].copy_from_slice(&(len as u32).to_le_bytes());
    blob[24..32].copy_from_slice(&EXO_ABI_FEATURES_AARCH64_V1.to_le_bytes());
    blob[32..34].copy_from_slice(&BOOTREC_CAP_ARRAY.to_le_bytes());
    blob[34..36].copy_from_slice(&BOOTREC_VERSION_V1.to_le_bytes());
    blob[36..40].copy_from_slice(&((count as u32) * 16).to_le_bytes());
    blob[len - 8..len - 6].copy_from_slice(&BOOTREC_END.to_le_bytes());
    blob[len - 6..len - 4].copy_from_slice(&BOOTREC_VERSION_V1.to_le_bytes());
    abi::bootinfo::validate_bootinfo_blob_structure_v1(&blob).unwrap();
    blob
}

fn creation_inputs(namespace: NamespaceConfig, blob: &[u8]) -> InitialImageCreationInputsV2 {
    let mut inputs = InitialImageCreationInputsV2::from_bootinfo(namespace, blob, None).unwrap();
    inputs.bootinfo_ptr = BOOTINFO;
    inputs
}

fn setup(bootstrap: bool, fault: Fault) {
    // Drop only the capture, without preparing an output, to initialize the
    // shared real registry and the fake physical pages. Input copy sees no owner.
    drop(capture(if bootstrap { 80 } else { 184 }));
    with_hw_mut(|h| h.events.clear());
    let req = request();
    assert!(validate_env_create_request_v3(&req).is_ok());
    let admission = BootstrapInitialImageAdmissionV1 {
        version: BOOTSTRAP_INITIAL_IMAGE_ADMISSION_VERSION_V1,
        size: BOOTSTRAP_INITIAL_IMAGE_ADMISSION_SIZE_V1,
        holder_pid: PID,
        expected_reserved_pid: 1,
        endpoint_lease: req.endpoint_lease,
        ..BootstrapInitialImageAdmissionV1::default()
    };
    assert!(validate_bootstrap_initial_image_admission_v1(&admission).is_ok());
    let expected_bootinfo = valid_bootinfo();
    let inputs = BTreeMap::from([
        (
            REQUEST,
            if bootstrap {
                bytes(&admission)
            } else {
                bytes(&req)
            },
        ),
        (
            NAMESPACE,
            bytes(&creation_inputs(
                NamespaceConfig::new(NamespaceId(11), NamespaceId(12), NamespaceId(13)),
                &expected_bootinfo,
            )),
        ),
        (BOOTINFO, expected_bootinfo.clone()),
    ]);
    let resources = BTreeMap::from([(
        req.endpoint_lease.token.res_id,
        Resource {
            authority: Authority {
                meta: Meta {
                    owner: PID,
                    generation: 9,
                },
            },
            locked: false,
        },
    )]);
    STATE.with_borrow_mut(|slot| {
        assert!(slot.as_ref().is_none_or(|s| s.retained.is_none()));
        *slot = Some(State {
            fault,
            inputs,
            copy_counts: BTreeMap::new(),
            mutate_inputs_on_prepare: false,
            request_ptr: REQUEST,
            namespace_ptr: NAMESPACE,
            expected_bootinfo,
            resources,
            endpoint_pins: 0,
            target: if bootstrap { 1 } else { CHILD },
            tables_live: 0,
            storage_live: 0,
            tables_reclaimed: 0,
            storage_reclaimed: 0,
            retained: None,
            published: false,
            incarnation: 0,
            namespace: None,
            cap_slots: 0,
            cap_epoch: 40,
            aborts: 0,
        });
    });
}

fn assert_no_output_custody() {
    with_hw(|h| {
        assert_eq!((h.pins, h.readers), (0, 0));
        assert!(!h.cap_held && !h.lifecycle_held && !h.registry_held);
    });
    assert_eq!(state(|s| s.endpoint_pins), 0);
}
fn assert_order(names: &[&str]) {
    with_hw(|h| {
        let mut next = 0;
        for name in names {
            next += h.events[next..]
                .iter()
                .position(|e| e == name)
                .unwrap_or_else(|| panic!("missing ordered {name} in {:?}", h.events))
                + 1;
        }
    });
}
fn finish_success() {
    let registration = state_mut(|s| {
        s.published = false;
        s.retained.take().unwrap()
    });
    drop(registration);
    let mut guard = mapping_guard();
    guard
        .registry
        .detach_pid(
            state(|s| s.target),
            abi::mapping_lease::MAPPING_LEASE_INVALIDATION_OWNER_TEARDOWN,
        )
        .unwrap();
}

#[test]
fn actual_creator_both_abis_publish_once_from_owned_input_snapshots() {
    for bootstrap in [true, false] {
        setup(bootstrap, Fault::None);
        state_mut(|s| s.mutate_inputs_on_prepare = true);
        let returned = creator::run(bootstrap);
        assert_eq!(returned, if bootstrap { 7 } else { CHILD as isize });
        assert_no_output_custody();
        with_hw(|h| {
            if bootstrap {
                let result = unsafe {
                    core::ptr::read_unaligned(
                        h.pages.0[4095..]
                            .as_ptr()
                            .cast::<BootstrapInitialImageDeliveryV1>(),
                    )
                };
                assert!(
                    validate_bootstrap_initial_image_delivery_v1(&result, returned as u64, PID, 1)
                        .is_ok()
                );
            } else {
                let result = unsafe {
                    core::ptr::read_unaligned(
                        h.pages.0[4095..].as_ptr().cast::<EnvCreateResultV3>(),
                    )
                };
                assert!(validate_env_create_result_v3(&request(), &result).is_ok());
                assert_eq!(result.address_space_incarnation, state(|s| s.incarnation));
            }
            let len = if bootstrap { 80 } else { 184 };
            assert!(h.pages.0[..4095].iter().all(|b| *b == 0xa5));
            assert!(h.pages.0[4095 + len..].iter().all(|b| *b == 0xa5));
        });
        state(|s| {
            assert!(s.published);
            assert_eq!(
                s.retained.as_ref().unwrap().entry.creation_phase,
                ENV_CREATION_PHASE_CREATING
            );
            assert_eq!(
                (
                    s.cap_slots,
                    s.cap_epoch,
                    s.tables_live,
                    s.storage_live,
                    s.aborts
                ),
                (1, 41, 1, 1, 0)
            );
            assert_eq!((s.tables_reclaimed, s.storage_reclaimed), (0, 0));
            assert_eq!(s.namespace.unwrap().pid, NamespaceId(13));
            assert_eq!(
                s.copy_counts,
                BTreeMap::from([(REQUEST, 1), (NAMESPACE, 1), (BOOTINFO, 1)])
            );
            for (ty, owner) in [
                (ENV_ROOT_RESOURCE_TYPE, s.target),
                (ENV_ABORT_RESOURCE_TYPE, PID),
            ] {
                let resource = s.resources[&abi::capability::ResId::make(ty, s.target).0];
                assert_eq!(resource.authority.meta.owner, owner);
                assert!(!resource.locked);
            }
        });
        assert_order(&[
            "request_copy",
            "namespace_copy",
            "bootinfo_copy",
            "output_prepare",
            "tables_alloc",
            "digest",
            "seal",
            "readonly_commitment",
            "install",
            "proc_publish_creating",
            "namespace_assign",
            "sched_init",
            "namespace_binding",
            "cap_reserve",
            "cap_commit",
            "root_publish",
            "cap_release",
            "abort_publish",
            "pin_release",
            "reader_release",
            "endpoint_unpin",
        ]);
        finish_success();
    }
}

#[test]
fn actual_creator_prepublication_failures_consume_each_owner_once() {
    for bootstrap in [true, false] {
        for at in [
            Fault::InputCopy,
            Fault::NamespaceCopy,
            Fault::BootInfoCopy,
            Fault::DigestMismatch,
            Fault::Pin,
            Fault::PinClosed,
            Fault::WrongPin,
            Fault::Prepare,
            Fault::Tables,
            Fault::BootInfo,
            Fault::Registration,
            Fault::Digest,
            Fault::TablesBorrow,
            Fault::Seal,
            Fault::ReadonlyCommitment,
            Fault::RootClaim,
            Fault::OldRoot,
            Fault::AbortClaim,
            Fault::OldAbort,
            Fault::Bind,
            Fault::Install,
        ] {
            setup(bootstrap, at);
            let result = creator::run(bootstrap);
            let expected = match at {
                Fault::InputCopy if bootstrap => -abi::errno::EFAULT,
                Fault::InputCopy | Fault::NamespaceCopy => -abi::errno::EINVAL,
                Fault::Prepare | Fault::BootInfoCopy => -abi::errno::EFAULT,
                Fault::DigestMismatch => -abi::errno::EINVAL,
                Fault::PinClosed => -abi::errno::EAGAIN,
                _ => -abi::errno::EBUSY,
            };
            assert_eq!(result, expected, "{bootstrap} {at:?}");
            assert_no_output_custody();
            state(|s| {
                assert!(!s.published && s.retained.is_none());
                assert_eq!(
                    (
                        s.tables_live,
                        s.storage_live,
                        s.cap_slots,
                        s.cap_epoch,
                        s.aborts
                    ),
                    (0, 0, 0, 40, 0)
                );
                assert!(s.resources.values().all(|r| !r.locked));
                for (res, r) in &s.resources {
                    let ty = abi::capability::ResId::new(*res).ty();
                    if ty == SPAWN_ENDPOINT_RESOURCE_TYPE {
                        continue;
                    }
                    let old = (at == Fault::OldRoot && ty == ENV_ROOT_RESOURCE_TYPE)
                        || (at == Fault::OldAbort && ty == ENV_ABORT_RESOURCE_TYPE);
                    assert_eq!(
                        r.authority.meta,
                        if old {
                            Meta {
                                owner: if ty == ENV_ROOT_RESOURCE_TYPE {
                                    s.target
                                } else {
                                    PID
                                },
                                generation: 9,
                            }
                        } else {
                            Meta {
                                owner: 0,
                                generation: 10,
                            }
                        }
                    );
                }
            });
            if at == Fault::Install {
                assert_order(&[
                    "install",
                    "registration_drop",
                    "tables_reclaim",
                    "pin_release",
                    "reader_release",
                ]);
            }
        }
    }
}

#[test]
fn actual_creator_postpublication_faults_drop_output_before_child_writer() {
    for bootstrap in [true, false] {
        for at in [
            Fault::IdentityMissing,
            Fault::IdentityRoot,
            Fault::IdentityZero,
            Fault::Namespace,
            Fault::Arm,
            Fault::Cap,
            Fault::InvalidResult,
            Fault::CopyBefore,
            Fault::CopyPrefix,
            Fault::CopyComplete,
        ] {
            if bootstrap
                && matches!(
                    at,
                    Fault::IdentityMissing
                        | Fault::IdentityRoot
                        | Fault::IdentityZero
                        | Fault::InvalidResult
                )
            {
                continue;
            }
            setup(bootstrap, at);
            let result = creator::run(bootstrap);
            assert_eq!(
                result,
                if matches!(
                    at,
                    Fault::Arm | Fault::CopyBefore | Fault::CopyPrefix | Fault::CopyComplete
                ) {
                    -abi::errno::EINVAL
                } else {
                    -abi::errno::EBUSY
                },
                "{bootstrap} {at:?}"
            );
            assert_no_output_custody();
            state(|s| {
                assert_eq!(
                    (
                        s.tables_live,
                        s.storage_live,
                        s.cap_slots,
                        s.cap_epoch,
                        s.aborts
                    ),
                    (0, 0, 0, 40, 1)
                );
                assert!(!s.published && s.retained.is_none());
                assert_eq!((s.tables_reclaimed, s.storage_reclaimed), (1, 1));
            });
            assert_order(&[
                "proc_publish_creating",
                "pin_release",
                "reader_release",
                "root_rollback",
                "abort_publish",
                "child_writer",
                "abort",
            ]);
            if matches!(
                at,
                Fault::Cap
                    | Fault::InvalidResult
                    | Fault::CopyBefore
                    | Fault::CopyPrefix
                    | Fault::CopyComplete
            ) {
                assert_order(&["cap_release", "pin_release"]);
            }
            with_hw(|h| {
                assert_eq!(
                    h.pages.0[4095] != 0xa5,
                    matches!(at, Fault::CopyPrefix | Fault::CopyComplete)
                );
                if at == Fault::CopyComplete {
                    if bootstrap {
                        let delivered = unsafe {
                            core::ptr::read_unaligned(
                                h.pages.0[4095..]
                                    .as_ptr()
                                    .cast::<BootstrapInitialImageDeliveryV1>(),
                            )
                        };
                        assert!(
                            validate_bootstrap_initial_image_delivery_v1(&delivered, 7, PID, 1)
                                .is_ok()
                        );
                    } else {
                        let delivered = unsafe {
                            core::ptr::read_unaligned(
                                h.pages.0[4095..].as_ptr().cast::<EnvCreateResultV3>(),
                            )
                        };
                        assert!(validate_env_create_result_v3(&request(), &delivered).is_ok());
                    }
                } else {
                    assert!(h.pages.0[4096..].iter().all(|b| *b == 0xa5));
                }
                assert!(!h.events.contains(&"cap_commit"));
            });
        }
    }
}

#[test]
fn actual_creator_invalid_public_inputs_have_no_output_or_child_effect() {
    for bootstrap in [true, false] {
        for variant in 0..5 {
            setup(bootstrap, Fault::None);
            match variant {
                0 => with_hw_mut(|h| h.pid = None),
                1 => state_mut(|s| s.inputs.get_mut(&REQUEST).unwrap()[0] = 0),
                2 => state_mut(|s| s.inputs.get_mut(&NAMESPACE).unwrap()[2] = 1),
                3 => state_mut(|s| {
                    s.resources
                        .get_mut(&{ request().endpoint_lease.token.res_id })
                        .unwrap()
                        .authority
                        .meta
                        .generation += 1
                }),
                4 => with_hw_mut(|h| h.pid = Some(CHILD)),
                _ => unreachable!(),
            }
            assert_eq!(
                creator::run(bootstrap),
                if matches!(variant, 1 | 2) {
                    -abi::errno::EINVAL
                } else {
                    -abi::errno::EPERM
                }
            );
            assert_no_output_custody();
            state(|s| {
                assert_eq!(
                    (
                        s.tables_live,
                        s.storage_live,
                        s.cap_slots,
                        s.cap_epoch,
                        s.aborts
                    ),
                    (0, 0, 0, 40, 0)
                )
            });
            with_hw(|h| {
                assert!(!h.events.contains(&"output_prepare"));
                assert!(!h.events.contains(&"tables_alloc"));
            });
        }
    }
}

#[test]
fn actual_creator_rejects_untrusted_creation_inputs_before_output_or_target_mutation() {
    for bootstrap in [true, false] {
        for variant in 0..21 {
            setup(bootstrap, Fault::None);
            state_mut(|s| {
                let mut input = creation_inputs(NamespaceConfig::unbound(), &s.expected_bootinfo);
                match variant {
                    0 => input.version += 1,
                    1 => input.size -= 1,
                    2 => input.reserved0 = 1,
                    3 => input.namespace.reserved0 = 1,
                    4 => input.namespace.version += 1,
                    5 => input.bootinfo_ptr = 0,
                    6 => input.bootinfo_ptr = u64::MAX - 4,
                    7 => input.bootinfo_len = 0,
                    8 => input.bootinfo_len = abi::bootinfo::BOOTINFO_MAX_BYTES_V1 as u64 + 1,
                    9 => input.bootinfo_digest = abi::proof::Digest256::zero(),
                    10 => s.inputs.get_mut(&BOOTINFO).unwrap()[0] = 0,
                    11 => s.inputs.get_mut(&BOOTINFO).unwrap()[20] ^= 1,
                    12 => {
                        let b = s.inputs.get_mut(&BOOTINFO).unwrap();
                        let n = b.len();
                        b[n - 8] = 0x7f;
                    }
                    13 => {
                        let b = s.inputs.get_mut(&BOOTINFO).unwrap();
                        b[10] = abi::version::EXO_ABI_ARCH_X86_64;
                        b[13] = abi::version::EXO_ABI_CALLCONV_SYSV64;
                        input.bootinfo_digest = abi::bootinfo::bootinfo_content_digest_v1(b);
                    }
                    14 => {
                        s.inputs
                            .insert(NAMESPACE, bytes(&NamespaceConfig::unbound()));
                        return;
                    }
                    15 => {
                        s.namespace_ptr = 0;
                        return;
                    }
                    16 => input.version = 1,
                    17 => input.export_kind = u16::MAX,
                    18 => input.reserved1 = 1,
                    19 => input.reserved2 = 1,
                    20 => input.initial_export.regions[0].start_va = 0x6000_0000,
                    _ => unreachable!(),
                }
                // An attacker controls both bytes and the declared digest.
                // Structural rejection must survive a coherent rehash.
                if matches!(variant, 10..=12) {
                    input.bootinfo_digest =
                        abi::bootinfo::bootinfo_content_digest_v1(&s.inputs[&BOOTINFO]);
                }
                s.inputs.insert(NAMESPACE, bytes(&input));
            });
            assert_eq!(
                creator::run(bootstrap),
                -abi::errno::EINVAL,
                "{bootstrap} variant {variant}"
            );
            assert_no_output_custody();
            state(|s| {
                assert_eq!(
                    (s.tables_live, s.storage_live, s.cap_slots, s.aborts),
                    (0, 0, 0, 0)
                )
            });
            with_hw(|h| {
                assert!(
                    !h.events.contains(&"output_prepare") && !h.events.contains(&"tables_alloc")
                );
                assert!(h.pages.0.iter().all(|byte| *byte == 0xa5));
            });
        }
    }
}

#[test]
fn actual_creator_v2_rejects_legacy_and_rolls_back_failed_bootstrap_export() {
    use abi::initial_image_export::{
        INITIAL_IMAGE_EXPORT_REQUEST_SIZE_V1, INITIAL_IMAGE_EXPORT_VERSION_V1,
        INITIAL_IMAGE_EXPORT_WRITER_EXTERNAL_V1, INITIAL_IMAGE_EXPORT_WRITER_KERNEL_V1,
        InitialImageExportEventRequestV1, InitialImageExportRegionRequestV1,
        InitialImageExportRequestV1,
    };
    for bootstrap in [true, false] {
        setup(bootstrap, Fault::None);
        assert_eq!(
            creator::run_with_input_len(bootstrap, 72),
            -abi::errno::EINVAL
        );
        assert_no_output_custody();
        with_hw(|h| assert!(!h.events.contains(&"output_prepare")));

        setup(bootstrap, Fault::None);
        let request = InitialImageExportRequestV1 {
            version: INITIAL_IMAGE_EXPORT_VERSION_V1,
            size: INITIAL_IMAGE_EXPORT_REQUEST_SIZE_V1,
            region_count: 7,
            event_count: 2,
            bundle_count: 1,
            regions: core::array::from_fn(|index| InitialImageExportRegionRequestV1 {
                start_va: 0x6000_0000 + index as u64 * 4096,
                byte_len: 4096,
                guest_perms: abi::mapping_lease::MAPPING_LEASE_PERM_READ,
                writer_domain: if index == 6 {
                    INITIAL_IMAGE_EXPORT_WRITER_KERNEL_V1
                } else {
                    INITIAL_IMAGE_EXPORT_WRITER_EXTERNAL_V1
                },
                ..Default::default()
            }),
            events: [InitialImageExportEventRequestV1 { rate: 1, burst: 1 }; 2],
            ..Default::default()
        };
        state_mut(|s| {
            let mut input = InitialImageCreationInputsV2::from_bootinfo(
                NamespaceConfig::unbound(),
                &s.expected_bootinfo,
                Some(&request),
            )
            .unwrap();
            input.bootinfo_ptr = BOOTINFO;
            s.inputs.insert(NAMESPACE, bytes(&input));
        });
        assert_eq!(
            creator::run(bootstrap),
            if bootstrap {
                -abi::errno::EBUSY
            } else {
                -abi::errno::EOPNOTSUPP
            }
        );
        assert_no_output_custody();
        state(|s| {
            assert_eq!(
                (s.tables_live, s.storage_live, s.cap_slots, s.aborts),
                (0, 0, 0, 0)
            );
            assert!(!s.published && s.retained.is_none());
        });
        with_hw(|h| {
            assert_eq!(h.events.contains(&"export_prepare_rejected"), bootstrap);
            assert_eq!(h.events.contains(&"output_prepare"), bootstrap);
            assert_eq!(h.events.contains(&"tables_alloc"), bootstrap);
            assert!(!h.events.contains(&"seal"));
            assert!(h.pages.0.iter().all(|byte| *byte == 0xa5));
        });
    }
}

#[test]
fn actual_creator_snapshots_bootinfo_that_aliases_its_delivery_output() {
    for bootstrap in [true, false] {
        setup(bootstrap, Fault::None);
        let blob = bootinfo_with_caps(1);
        with_hw_mut(|h| h.pages.0[4095..4095 + blob.len()].copy_from_slice(&blob));
        state_mut(|s| {
            s.expected_bootinfo = blob;
            let mut inputs = creation_inputs(NamespaceConfig::unbound(), &s.expected_bootinfo);
            inputs.bootinfo_ptr = START;
            s.inputs.insert(NAMESPACE, bytes(&inputs));
        });
        assert_eq!(
            creator::run(bootstrap),
            if bootstrap { 7 } else { CHILD as isize }
        );
        assert_eq!(state(|s| s.copy_counts[&START]), 1);
        assert_no_output_custody();
        finish_success();
    }
}
