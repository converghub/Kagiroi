use abi::bootchk::{BOOTCHK_MASK_RING, BootchkOk, BootchkRingError, BootchkRingMeta};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::iommu;

static RING_BIND_OK_LOGGED: AtomicBool = AtomicBool::new(false);
const BOOTCHK_FAIL_CLOSED_PANIC: bool = option_env!("KAGIROI_BOOTCHK_FAIL_CLOSED").is_some();

fn bootchk_fail_or_warn(reason: &'static str) {
    if BOOTCHK_FAIL_CLOSED_PANIC {
        panic!("{}", reason);
    }
    crate::serial_println!("[BOOTCHK][WARN] {}", reason);
}

pub fn log_ok(phase: &'static str, mask: u32) {
    crate::serial_println!("{}", BootchkOk { phase, mask });
}

pub fn log_ring_bind_ok_once() {
    if RING_BIND_OK_LOGGED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        log_ok("ring-bind", BOOTCHK_MASK_RING);
    }
}

pub fn ring_error(id: &'static str, reason: &'static str, meta: BootchkRingMeta) -> ! {
    crate::serial_println!("{}", BootchkRingError { id, reason, meta });
    panic!("bootchk ring error");
}

pub fn check_dma_ledger() {
    let regions = iommu::dma::snapshot_regions();
    if regions.is_empty() {
        crate::serial_println!(
            "[BOOTCHK][DIAG] kernel-dma active_regions=0 role=diagnostic_fallback acceptance_eligible=0 release_proof=0"
        );
        return;
    }
    // A PID is not an IOMMU domain, and a software range scan cannot prove
    // endpoint attachment or hardware isolation.  Until the digest-bound V2
    // activation receipt is connected, active DMA rows are a fail-closed
    // diagnostic condition and must never emit a BootchkOk marker.
    crate::serial_println!(
        "[BOOTCHK][DIAG] kernel-dma active_regions={} backend={} reason=iommu_activation_receipt_v2_unavailable role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
        regions.len(),
        iommu::backend_label()
    );
    bootchk_fail_or_warn("kernel-dma structured activation receipt unavailable");
}
