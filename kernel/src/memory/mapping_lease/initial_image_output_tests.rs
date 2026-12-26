#![cfg(test)]

//! Executes the production output compositor and production MappingLease
//! registry together. Paging, Proc pin, execution-reader and core observations
//! are host leaves. The child harness also executes the production creator;
//! neither harness is guest execution.

use super::super::types::MAPPING_LEASE_TRANSIENT_OUTPUT_MAX_PAGES_V1;
use super::super::{
    MappingLeaseExactOutputPageV1, MappingLeaseRegistry, MappingLeaseTransientOutputOwnerV1,
};
use crate::sync::{Mutex, MutexGuard};
use alloc::{boxed::Box, vec::Vec};
use core::ops::{Deref, DerefMut};
use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};

#[path = "initial_image_output.rs"]
mod output;
use output::{InitialImageOutputCaptureV1, InitialImageOutputMappingOwnerV1};

const PID: u32 = 0x0001_002a;
const ROOT: u64 = 0x4100_0000;
const START: u64 = 0x6000_0fff;
const REVISION: u64 = 9;
const PERMS: u32 =
    abi::mapping_lease::MAPPING_LEASE_PERM_READ | abi::mapping_lease::MAPPING_LEASE_PERM_WRITE;

#[repr(align(4096))]
struct Pages([u8; 8192]);

struct Hardware {
    lifecycle: &'static Mutex<()>,
    registry: &'static Mutex<MappingLeaseRegistry>,
    pages: Box<Pages>,
    incarnation: u64,
    pid: Option<u32>,
    core: usize,
    ttbr: u64,
    admission: Option<u64>,
    pin_valid: bool,
    pin_release_valid: bool,
    reader_valid: bool,
    lifecycle_held: bool,
    registry_held: bool,
    pins: usize,
    readers: usize,
    cap_held: bool,
    wrong_page: bool,
    wrong_perms: bool,
    fail_second_copy_page: bool,
    close_selector_on_last_copy_page: bool,
    events: Vec<&'static str>,
}

std::thread_local! {
    static HW: RefCell<Option<Hardware>> = const { RefCell::new(None) };
}

fn with_hw<T>(f: impl FnOnce(&Hardware) -> T) -> T {
    HW.with_borrow(|hw| f(hw.as_ref().unwrap()))
}
fn with_hw_mut<T>(f: impl FnOnce(&mut Hardware) -> T) -> T {
    HW.with_borrow_mut(|hw| f(hw.as_mut().unwrap()))
}

struct LifecycleSource;
struct RegistrySource;
static MAPPING_LEASE_LIFECYCLE: LifecycleSource = LifecycleSource;
static MAPPING_LEASE_REGISTRY: RegistrySource = RegistrySource;

struct LifecycleGuard {
    _inner: MutexGuard<'static, ()>,
}
struct RegistryGuard {
    inner: MutexGuard<'static, MappingLeaseRegistry>,
}

impl LifecycleSource {
    fn lock(&self) -> LifecycleGuard {
        let mutex = with_hw(|h| {
            assert!(!h.cap_held, "new mapping lock under CAP_TABLES");
            assert!(
                !h.lifecycle_held,
                "global lifecycle self-deadlock, including another root"
            );
            h.lifecycle
        });
        let inner = mutex
            .try_lock()
            .expect("host lifecycle cannot recursively lock");
        with_hw_mut(|h| {
            h.lifecycle_held = true;
            h.events.push("mapping_lock");
        });
        LifecycleGuard { _inner: inner }
    }
}
impl Drop for LifecycleGuard {
    fn drop(&mut self) {
        with_hw_mut(|h| {
            assert!(h.lifecycle_held);
            h.lifecycle_held = false;
        });
    }
}
impl RegistrySource {
    fn lock(&self) -> RegistryGuard {
        let mutex = with_hw(|h| {
            assert!(h.lifecycle_held);
            assert!(!h.registry_held, "global registry self-deadlock");
            h.registry
        });
        let inner = mutex
            .try_lock()
            .expect("host registry cannot recursively lock");
        with_hw_mut(|h| h.registry_held = true);
        RegistryGuard { inner }
    }
}
impl Deref for RegistryGuard {
    type Target = MappingLeaseRegistry;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}
impl DerefMut for RegistryGuard {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}
impl Drop for RegistryGuard {
    fn drop(&mut self) {
        with_hw_mut(|h| {
            assert!(h.registry_held);
            h.registry_held = false;
            h.events.push("mapping_unlock");
        });
    }
}
struct AddressSpaceMutationGuard {
    _lifecycle: LifecycleGuard,
    registry: RegistryGuard,
    root: u64,
}
fn mapping_guard() -> AddressSpaceMutationGuard {
    let lifecycle = MAPPING_LEASE_LIFECYCLE.lock();
    let registry = MAPPING_LEASE_REGISTRY.lock();
    AddressSpaceMutationGuard {
        _lifecycle: lifecycle,
        registry,
        root: ROOT,
    }
}
fn mapping_lease_terminal_fail_stop() -> ! {
    panic!("typed output owner fail-stop")
}
fn execution_address_identity_for_pid(pid: u32) -> Option<(u64, u64)> {
    with_hw(|h| {
        assert!(
            !h.cap_held,
            "fresh Mapping/cohort identity lookup under CAP_TABLES"
        );
        (h.pid == Some(pid)).then_some((ROOT, h.incarnation))
    })
}

mod initial_image_output_platform {
    use super::*;
    pub(super) struct ProcIdentity {
        pub pid: u32,
        pub root: u64,
        pub address_revision: u64,
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(super) struct ExecutionGenerationAdmissionBindingV1(u64);
    impl ExecutionGenerationAdmissionBindingV1 {
        pub(super) fn identity(self) -> u64 {
            self.0
        }
    }
    #[derive(Clone, Copy)]
    pub(super) struct ExecutionGenerationCohortRecordObservationV1(u64);
    impl ExecutionGenerationCohortRecordObservationV1 {
        pub(super) fn identity_for_pid_exact(self, pid: u32) -> Option<u64> {
            (pid == PID).then_some(self.0)
        }
        pub(super) fn selector_is_current_atomic(&self) -> bool {
            with_hw(|h| h.admission == Some(self.0))
        }
    }
    pub(super) fn current_execution_generation_record_observation_for_pid_exact(
        _: u32,
    ) -> Option<ExecutionGenerationCohortRecordObservationV1> {
        with_hw(|h| {
            assert!(!h.cap_held);
            h.admission
                .map(ExecutionGenerationCohortRecordObservationV1)
        })
    }
    pub(super) struct PinnedUserPageTablesV1;
    impl PinnedUserPageTablesV1 {
        pub(super) fn pid(&self) -> u32 {
            PID
        }
        pub(super) fn address_revision(&self) -> u64 {
            REVISION
        }
        pub(super) fn revalidate(&self) -> bool {
            with_hw(|h| h.pin_valid && h.pins == 1)
        }
        pub(super) fn release_exact(self) -> Result<(), Self> {
            if !with_hw(|h| h.pin_valid && h.pin_release_valid && h.pins == 1) {
                return Err(self);
            }
            with_hw_mut(|h| {
                assert!(h.lifecycle_held && h.registry_held);
                h.pins = 0;
                h.events.push("pin_release");
            });
            core::mem::forget(self);
            Ok(())
        }
    }
    impl Drop for PinnedUserPageTablesV1 {
        fn drop(&mut self) {
            with_hw_mut(|h| {
                assert_eq!(h.pins, 1);
                h.pins = 0;
                h.events.push("capture_pin_drop");
            });
        }
    }
    pub(super) struct PreparedExecutionUserAccessReaderV1;
    impl PreparedExecutionUserAccessReaderV1 {
        pub(super) fn matches_exact(
            &self,
            pid: u32,
            root: u64,
            incarnation: u64,
            revision: u64,
        ) -> bool {
            with_hw(|h| {
                h.reader_valid
                    && h.readers == 1
                    && pid == PID
                    && root == ROOT
                    && incarnation == h.incarnation
                    && revision == REVISION
            })
        }
    }
    impl Drop for PreparedExecutionUserAccessReaderV1 {
        fn drop(&mut self) {
            with_hw_mut(|h| {
                assert!(!h.lifecycle_held && !h.registry_held);
                assert_eq!(h.pins, 0);
                assert_eq!(h.readers, 1);
                h.readers = 0;
                h.events.push("reader_release");
            });
        }
    }
    pub(super) fn current_pid() -> Option<u32> {
        with_hw(|h| h.pid)
    }
    pub(super) fn current_core_id() -> usize {
        with_hw(|h| h.core)
    }
    pub(super) unsafe fn read_ttbr0() -> u64 {
        with_hw(|h| h.ttbr)
    }
    pub(super) fn ttbr_base(root: u64) -> u64 {
        root
    }
    pub(super) fn phys_to_virt(pa: u64) -> *mut u8 {
        pa as *mut u8
    }
    pub(super) fn published_execution_generation_admission_for_pid_exact(
        _: u32,
    ) -> Option<ExecutionGenerationAdmissionBindingV1> {
        with_hw(|h| {
            assert!(!h.cap_held, "fresh cohort RwLock lookup under CAP_TABLES");
            h.admission.map(ExecutionGenerationAdmissionBindingV1)
        })
    }
    pub(super) fn proc_execution_address_identity_for_pid(pid: u32) -> Option<ProcIdentity> {
        with_hw(|h| {
            assert!(
                !h.cap_held,
                "fresh Proc/cohort identity lookup under CAP_TABLES"
            );
            (h.pid == Some(pid)).then_some(ProcIdentity {
                pid,
                root: ROOT,
                address_revision: REVISION,
            })
        })
    }
    pub(super) fn observe_user_mapping_for_lease(root: u64, va: u64) -> Option<(u64, u32)> {
        with_hw_mut(|h| {
            assert!(h.lifecycle_held && h.registry_held);
            let offset = va.checked_sub(START & !0xfff)?;
            if root != ROOT
                || offset >= 8192
                || (h.cap_held && h.fail_second_copy_page && offset >= 4096)
            {
                return None;
            }
            let pa = h.pages.0.as_ptr() as u64 + offset + if h.wrong_page { 4096 } else { 0 };
            if h.cap_held && h.close_selector_on_last_copy_page && offset >= 4096 {
                h.admission = None;
            }
            Some((
                pa,
                if h.wrong_perms {
                    abi::mapping_lease::MAPPING_LEASE_PERM_READ
                } else {
                    PERMS
                },
            ))
        })
    }
}

fn capture(len: usize) -> InitialImageOutputCaptureV1 {
    let lifecycle = Box::leak(Box::new(Mutex::new(())));
    let mut registry = MappingLeaseRegistry::new();
    let incarnation = registry.attach_pid(PID, super::identity(ROOT)).unwrap();
    let registry = Box::leak(Box::new(Mutex::new(registry)));
    HW.with_borrow_mut(|slot| {
        *slot = Some(Hardware {
            lifecycle,
            registry,
            pages: Box::new(Pages([0xa5; 8192])),
            incarnation,
            pid: Some(PID),
            core: 0,
            ttbr: ROOT,
            admission: Some(101),
            pin_valid: true,
            pin_release_valid: true,
            reader_valid: true,
            lifecycle_held: false,
            registry_held: false,
            pins: 1,
            readers: 1,
            cap_held: false,
            wrong_page: false,
            wrong_perms: false,
            fail_second_copy_page: false,
            close_selector_on_last_copy_page: false,
            events: Vec::new(),
        })
    });
    let mapping = mapping_guard();
    InitialImageOutputCaptureV1 {
        pinned_tables: initial_image_output_platform::PinnedUserPageTablesV1,
        mapping,
        user_access: initial_image_output_platform::PreparedExecutionUserAccessReaderV1,
        pid: PID,
        root: ROOT,
        address_space_incarnation: incarnation,
        address_revision: REVISION,
        start: START,
        len,
    }
}
fn prepared(len: usize) -> InitialImageOutputMappingOwnerV1 {
    let output = InitialImageOutputMappingOwnerV1::prepare(capture(len))
        .ok()
        .unwrap();
    with_hw(|h| {
        assert!(!h.lifecycle_held && !h.registry_held);
        assert_eq!((h.pins, h.readers), (1, 1));
    });
    output
}
fn begin_cap() {
    with_hw_mut(|h| {
        assert!(h.lifecycle_held && h.registry_held && !h.cap_held);
        h.cap_held = true;
        h.events.push("cap_reserve");
    });
}
fn end_cap() {
    with_hw_mut(|h| {
        assert!(h.cap_held);
        h.cap_held = false;
        h.events.push("cap_release");
    });
}
fn assert_cleanup_can_take_child_writer() {
    with_hw_mut(|h| {
        assert_eq!((h.pins, h.readers), (0, 0));
        assert!(!h.cap_held && !h.lifecycle_held && !h.registry_held);
        h.events.push("child_writer");
    });
    let guard = mapping_guard();
    assert!(
        guard
            .registry
            .mutation_allowed_for_root(ROOT, START & !0xfff, 8192)
    );
}

#[test]
fn actual_abi_outputs_cross_last_byte_keep_suffix_and_release_before_child_cleanup() {
    for len in [
        core::mem::size_of::<abi::proc::BootstrapInitialImageDeliveryV1>(),
        core::mem::size_of::<abi::proc::EnvCreateResultV3>(),
        core::mem::size_of::<abi::proc::SpawnEndpointLeaseV1>(),
    ] {
        let mut output = prepared(len);
        let admission =
            initial_image_output_platform::published_execution_generation_admission_for_pid_exact(
                PID,
            )
            .unwrap();
        assert!(output.retains_admission_exact(admission));
        output.arm_commit().unwrap();
        assert!(output.arm_commit().is_err());
        begin_cap();
        output.copy_exact(&alloc::vec![0x3d; len]).unwrap();
        with_hw(|h| {
            assert!(h.pages.0[..4095].iter().all(|b| *b == 0xa5));
            assert!(h.pages.0[4095..4095 + len].iter().all(|b| *b == 0x3d));
            assert!(h.pages.0[4095 + len..].iter().all(|b| *b == 0xa5));
        });
        end_cap();
        drop(output);
        assert_cleanup_can_take_child_writer();
        with_hw(|h| {
            let index = |name| h.events.iter().position(|event| *event == name).unwrap();
            assert!(index("cap_release") < index("pin_release"));
            assert!(index("pin_release") < index("reader_release"));
            assert!(index("reader_release") < index("child_writer"));
        });
    }
}

#[test]
fn unsupported_capture_size_and_copy_before_arm_cannot_write() {
    assert!(InitialImageOutputMappingOwnerV1::prepare(capture(4096)).is_err());
    assert_cleanup_can_take_child_writer();
    let output = prepared(core::mem::size_of::<abi::proc::EnvCreateResultV3>());
    assert!(output.copy_exact(&[0; 184]).is_err());
    drop(output);
    assert_cleanup_can_take_child_writer();
}

#[test]
fn late_identity_page_permission_and_admission_drift_reject_copy_but_allow_exact_release() {
    for fault in 0..6 {
        let mut output = prepared(core::mem::size_of::<abi::proc::EnvCreateResultV3>());
        with_hw_mut(|h| match fault {
            0 => h.pid = Some(PID + 1),
            1 => h.ttbr = ROOT + 4096,
            2 => h.admission = None,
            3 => h.admission = Some(102),
            4 => h.wrong_page = true,
            _ => h.wrong_perms = true,
        });
        assert!(output.arm_commit().is_err());
        with_hw(|h| assert!(h.pages.0.iter().all(|b| *b == 0xa5)));
        drop(output);
        assert_cleanup_can_take_child_writer();
    }
}

#[test]
fn pin_or_reader_loss_fail_stops_without_unchecked_unpin_or_output_release() {
    for fault in 0..4 {
        let output = prepared(core::mem::size_of::<abi::proc::EnvCreateResultV3>());
        with_hw_mut(|h| match fault {
            0 => h.pin_valid = false,
            1 => h.pin_release_valid = false,
            2 => h.reader_valid = false,
            _ => h.core = 1,
        });
        assert!(catch_unwind(AssertUnwindSafe(|| drop(output))).is_err());
        with_hw(|h| {
            assert_eq!((h.pins, h.readers), (1, 1));
            assert!(h.lifecycle_held && h.registry_held);
            assert!(!h.events.contains(&"pin_release"));
        });
    }
}

#[path = "initial_image_create_tests.rs"]
mod creator_tests;
