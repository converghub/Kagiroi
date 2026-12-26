#![cfg(test)]

//! Real registry publication + production sys605 output adapter + copy loop.
//! Address preparation, execution/page-table pins and physical translation are
//! fake host leaves. This does not claim guest execution or OS custody proof.
#![allow(dead_code, reason = "include complete prepared output adapters")]

use super::*;
use crate::sync::{Mutex, MutexGuard};
use abi::mapping_lease::{
    MappingLeasePhysicalSpanV1, MappingLeaseReceiptV1, validate_mapping_lease_receipt_v1,
};
use std::cell::RefCell;

const PID: u32 = 2;
const ROOT: u64 = 0x4400_0000;
const RECEIPT: u64 = 0x1000;
const SPANS: u64 = 0x9000;
const PAYLOAD: u64 = 0x20000;
static LIFECYCLE: Mutex<()> = Mutex::new(());
static REGISTRY: Mutex<MappingLeaseRegistry> = Mutex::new(MappingLeaseRegistry::new());

struct Hardware {
    receipt: [u8; 4096],
    spans: [u8; 8192],
    guards: usize,
    prepared: Vec<(u64, usize)>,
    fault_at: Option<u64>,
    publishing: bool,
    identity_valid: bool,
    prefaults: usize,
}
std::thread_local! {
    static HARDWARE: RefCell<Hardware> = const { RefCell::new(Hardware {
        receipt: [0xa5; 4096], spans: [0xa5; 8192], guards: 0,
        prepared: Vec::new(), fault_at: None, publishing: false,
        identity_valid: true, prefaults: 0,
    }) };
}

fn current_pid() -> Option<u32> {
    Some(PID)
}
fn untag_user_addr(address: u64) -> u64 {
    address & 0x00ff_ffff_ffff_ffff
}
unsafe fn read_ttbr0() -> u64 {
    ROOT
}
fn ttbr_base(root: u64) -> u64 {
    root
}
fn phys_to_virt(address: u64) -> *mut u8 {
    address as *mut u8
}

fn prefault_user_write_range(start: u64, len: usize) -> Result<(), ()> {
    HARDWARE.with_borrow_mut(|hw| {
        assert_eq!(hw.guards, 0, "prefault must precede the single acquisition");
        hw.prefaults += 1;
        if (start == RECEIPT && len <= hw.receipt.len())
            || (start == SPANS && len <= hw.spans.len())
        {
            Ok(())
        } else {
            Err(())
        }
    })
}
fn observe_user_mapping_for_lease(root: u64, address: u64) -> Option<(u64, u32)> {
    HARDWARE.with_borrow_mut(|hw| {
        assert_eq!(hw.guards, 1, "observation/copy must retain the one custody");
        assert!(LIFECYCLE.try_lock().is_none());
        assert!(REGISTRY.try_lock().is_none());
        if root != ROOT || (hw.publishing && hw.fault_at == Some(address)) {
            return None;
        }
        let pa = if address >= RECEIPT && address < RECEIPT + hw.receipt.len() as u64 {
            hw.receipt.as_mut_ptr() as u64 + address - RECEIPT
        } else if address >= SPANS && address < SPANS + hw.spans.len() as u64 {
            hw.spans.as_mut_ptr() as u64 + address - SPANS
        } else if address >= PAYLOAD && address < PAYLOAD + 0x4000 {
            // Non-contiguous physical pages require one span per page.
            0x8000_0000 + (address - PAYLOAD) * 2
        } else {
            return None;
        };
        Some((pa, MAPPING_LEASE_PERM_READ | MAPPING_LEASE_PERM_WRITE))
    })
}

struct Pin;
impl Pin {
    fn revalidate(&self) -> bool {
        HARDWARE.with_borrow(|hw| hw.identity_valid)
    }
}
struct Reader;
impl Reader {
    fn matches_exact(&self, pid: u32, root: u64, incarnation: u64, revision: u64) -> bool {
        HARDWARE.with_borrow(|hw| {
            hw.identity_valid && pid == PID && root == ROOT && incarnation != 0 && revision == 1
        })
    }
}
struct Guard {
    registry: MutexGuard<'static, MappingLeaseRegistry>,
    _lifecycle: MutexGuard<'static, ()>,
}
impl Guard {
    fn bind_and_publish<F, P>(
        &mut self,
        pid: u32,
        request: MappingLeaseBindRequestV1,
        ranges: &[MappingLeaseRangeV1],
        capacity: usize,
        observe: F,
        mut publish: P,
    ) -> Result<(), MappingLeaseKernelError>
    where
        F: FnMut(u64, u64) -> Option<MappingLeasePageObservation>,
        P: FnMut(&MappingLeaseReceiptV1, &[MappingLeasePhysicalSpanV1]) -> Result<(), ()>,
    {
        let result = crate::bind_publication::bind_and_publish(
            &mut self.registry,
            ROOT,
            pid,
            request,
            ranges,
            capacity,
            observe,
            |receipt, spans| {
                HARDWARE.with_borrow_mut(|hw| hw.publishing = true);
                let result = publish(receipt, spans);
                HARDWARE.with_borrow_mut(|hw| hw.publishing = false);
                result
            },
        );
        HARDWARE.with_borrow_mut(|hw| hw.publishing = true);
        result
    }
}
struct UserCopyAddressCustodyV1 {
    pinned_tables: Pin,
    _mapping: Guard,
    _user_access: Reader,
    pid: u32,
    root: u64,
    address_space_incarnation: u64,
    address_revision: u64,
    start: u64,
    len: usize,
    write: bool,
}
impl UserCopyAddressCustodyV1 {
    fn capture(pid: u32, ranges: &[(u64, usize)], write: bool) -> Result<Self, ()> {
        HARDWARE.with_borrow_mut(|hw| {
            assert_eq!(
                hw.guards, 0,
                "recursive acquisition is a test failure, not a hang"
            );
            hw.guards = 1;
            hw.prepared = ranges.to_vec();
        });
        let lifecycle = LIFECYCLE.try_lock().expect("one lifecycle acquisition");
        let registry = REGISTRY.try_lock().expect("one registry acquisition");
        let incarnation = registry.incarnation_for_pid(pid).unwrap();
        Ok(Self {
            pinned_tables: Pin,
            _mapping: Guard {
                registry,
                _lifecycle: lifecycle,
            },
            _user_access: Reader,
            pid,
            root: ROOT,
            address_space_incarnation: incarnation,
            address_revision: 1,
            start: ranges[0].0,
            len: ranges[0].1,
            write,
        })
    }
    fn revalidate(&self) -> bool {
        self.pinned_tables.revalidate()
            && self._user_access.matches_exact(
                self.pid,
                self.root,
                self.address_space_incarnation,
                self.address_revision,
            )
    }
}
impl Drop for UserCopyAddressCustodyV1 {
    fn drop(&mut self) {
        HARDWARE.with_borrow_mut(|hw| {
            assert_eq!(hw.guards, 1);
            hw.guards = 0;
            hw.publishing = false;
        });
    }
}
#[path = "../../arch/aarch64/usermode/copy/mapping_lease_output.rs"]
mod mapping_lease_output;
#[path = "../../arch/aarch64/usermode/copy/output.rs"]
mod output;

fn reset() -> u64 {
    assert!(LIFECYCLE.try_lock().is_some());
    let mut registry = REGISTRY.lock();
    *registry = MappingLeaseRegistry::new();
    let incarnation = registry.attach_pid(PID, identity(ROOT)).unwrap();
    HARDWARE.with_borrow_mut(|hw| {
        assert_eq!(hw.guards, 0);
        hw.receipt.fill(0xa5);
        hw.spans.fill(0xa5);
        hw.prepared.clear();
        hw.fault_at = None;
        hw.publishing = false;
        hw.identity_valid = true;
        hw.prefaults = 0;
    });
    incarnation
}
fn receipt() -> MappingLeaseReceiptV1 {
    HARDWARE.with_borrow(|hw| unsafe { core::ptr::read_unaligned(hw.receipt.as_ptr().cast()) })
}
fn bind(id: u64, capacity: usize) -> Result<(), MappingLeaseKernelError> {
    let mut output = mapping_lease_output::prepare_mapping_lease_output(RECEIPT, SPANS, capacity)?;
    output.bind_and_publish(request(id, 0), &[range(PAYLOAD, 2)])
}

#[test]
fn mapping_lease_copyout_real_registry_and_adapter() {
    let incarnation = reset();
    assert_eq!(bind(1, 4), Ok(()));
    let first = receipt();
    assert_ne!(first.lease_id, 0);
    assert_eq!(first.address_space_incarnation, incarnation);
    assert_eq!(first.span_count, 2);
    HARDWARE.with_borrow(|hw| {
        assert_eq!(
            hw.prepared,
            [
                (RECEIPT, size_of::<MappingLeaseReceiptV1>()),
                (SPANS, 4 * size_of::<MappingLeasePhysicalSpanV1>())
            ]
        );
        let spans = [
            unsafe {
                core::ptr::read_unaligned(hw.spans.as_ptr().cast::<MappingLeasePhysicalSpanV1>())
            },
            unsafe {
                core::ptr::read_unaligned(
                    hw.spans
                        .as_ptr()
                        .add(size_of::<MappingLeasePhysicalSpanV1>())
                        .cast::<MappingLeasePhysicalSpanV1>(),
                )
            },
        ];
        assert_eq!(spans[0].physical_base, 0x8000_0000);
        assert_eq!(spans[1].physical_base, 0x8000_2000);
        assert_eq!(spans[1].first_page_index, 1);
        validate_mapping_lease_receipt_v1(&request(1, 0), &[range(PAYLOAD, 2)], &first, &spans)
            .unwrap();
        assert!(
            hw.spans[2 * size_of::<MappingLeasePhysicalSpanV1>()..]
                .iter()
                .all(|byte| *byte == 0xa5)
        );
    });
    assert_eq!(bind(1, 4), Ok(()));
    assert_eq!(receipt(), first, "exact replay preserves id and epoch");
    HARDWARE.with_borrow_mut(|hw| hw.fault_at = Some(RECEIPT));
    assert_eq!(bind(1, 4), Err(MappingLeaseKernelError::Fault));
    assert!(
        !REGISTRY
            .lock()
            .mutation_allowed_for_root(ROOT, PAYLOAD, 4096),
        "failed replay must retain original lease"
    );
    HARDWARE.with_borrow_mut(|hw| hw.fault_at = None);
    assert_eq!(bind(1, 4), Ok(()));
    assert_eq!(receipt(), first);

    for capacity in [0, 1] {
        let incarnation = reset();
        assert_eq!(
            bind(2, capacity),
            Err(MappingLeaseKernelError::SpanCapacity(2))
        );
        let short = receipt();
        assert_eq!(
            (
                short.lease_id,
                short.mapping_epoch,
                short.span_count,
                short.required_span_count
            ),
            (0, 0, 0, 2)
        );
        assert_eq!(short.address_space_incarnation, incarnation);
        assert!(
            REGISTRY
                .lock()
                .mutation_allowed_for_root(ROOT, PAYLOAD, 4096)
        );
        HARDWARE.with_borrow(|hw| {
            assert!(hw.spans.iter().all(|byte| *byte == 0xa5));
            assert_eq!(hw.prepared.len(), if capacity == 0 { 1 } else { 2 });
        });
    }
    reset();
    HARDWARE.with_borrow_mut(|hw| hw.fault_at = Some(RECEIPT));
    assert_eq!(bind(2, 0), Err(MappingLeaseKernelError::Fault));
    assert!(
        REGISTRY
            .lock()
            .mutation_allowed_for_root(ROOT, PAYLOAD, 4096)
    );
    for fault_at in [SPANS, RECEIPT] {
        reset();
        HARDWARE.with_borrow_mut(|hw| hw.fault_at = Some(fault_at));
        assert_eq!(bind(3, 4), Err(MappingLeaseKernelError::Fault));
        assert!(
            REGISTRY
                .lock()
                .mutation_allowed_for_root(ROOT, PAYLOAD, 4096),
            "new lease must rollback even after spans copied"
        );
        HARDWARE.with_borrow(|hw| assert!(hw.receipt.iter().all(|byte| *byte == 0xa5)));
        HARDWARE.with_borrow_mut(|hw| hw.fault_at = None);
        assert_eq!(bind(3, 4), Ok(()));
    }
    reset();
    let tagged = RECEIPT | 0xab00_0000_0000_0000;
    assert!(matches!(
        mapping_lease_output::prepare_mapping_lease_output(RECEIPT, tagged, 1),
        Err(MappingLeaseKernelError::Invalid)
    ));
    HARDWARE.with_borrow(|hw| assert_eq!(hw.prefaults, 0));
    assert!(matches!(
        mapping_lease_output::prepare_mapping_lease_output(RECEIPT, u64::MAX, 1),
        Err(MappingLeaseKernelError::Fault)
    ));
    reset();
    HARDWARE.with_borrow_mut(|hw| hw.identity_valid = false);
    assert_eq!(bind(4, 4), Err(MappingLeaseKernelError::Fault));
    assert!(
        REGISTRY
            .lock()
            .mutation_allowed_for_root(ROOT, PAYLOAD, 4096)
    );
}

#[test]
fn mapping_lease_publication_wrong_root_and_observation_fault_are_mutation_zero() {
    let mut registry = MappingLeaseRegistry::new();
    let incarnation = registry.attach_pid(PID, identity(ROOT)).unwrap();
    let ranges = [range(PAYLOAD, 2)];
    assert_eq!(
        crate::bind_publication::bind_and_publish(
            &mut registry,
            ROOT + 4096,
            PID,
            request(1, incarnation),
            &ranges,
            4,
            |_, _| panic!("wrong root cannot observe"),
            |_, _| panic!("wrong root cannot publish")
        ),
        Err(MappingLeaseKernelError::Fault)
    );
    assert_eq!(
        crate::bind_publication::bind_and_publish(
            &mut registry,
            ROOT,
            PID,
            request(1, incarnation),
            &ranges,
            4,
            |_, _| None,
            |_, _| panic!("failed observation cannot publish")
        ),
        Err(MappingLeaseKernelError::Fault)
    );
    assert!(registry.mutation_allowed_for_root(ROOT, PAYLOAD, 4096));
}
