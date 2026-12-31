use core::ptr::{self, addr_of, addr_of_mut};
use core::slice;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering, fence};
use kagiroi_compat_rt::sys_munmap_observed;
use kagiroi_rt::wait;
use libos_common::bootinfo::BootInfo;
use libos_common::cap::{Perm, Rights};
use libos_common::dma::{DmaManager, GpuDmaBackingLayoutV1, lease_gpu_dma_backing};
use libos_common::task::WaitSet;
use sha2::{Digest, Sha256};
use spin::Mutex;

use super::transport::VirtioPciCommonCfg;

use crate::drivers::framebuffer::{self, ClipRect};
use crate::drivers::virtio::VirtioMmioRegs;
use crate::orchestrator;
use crate::ui::runtime as ui_runtime;

// --- PCI / virtio IDs ---------------------------------------------------------
const VIRTIO_VENDOR_ID: u16 = 0x1AF4;
const VIRTIO_DEVICE_ID_GPU: u16 = 0x1050; // virtio-gpu (modern). virtio-vga also uses this.

// --- Virtio features ----------------------------------------------------------
const VIRTIO_F_VERSION_1: u64 = 1u64 << 32;
const VIRTIO_F_ACCESS_PLATFORM: u64 = 1u64 << 33;
const VIRTIO_GPU_F_VIRGL: u64 = 1;
/// Offered by a display that changes mode while the guest runs (`edid=on`).
/// Read, never negotiated: the mode comes from GET_DISPLAY_INFO.
const VIRTIO_GPU_F_EDID: u64 = 1 << 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuRenderPathV1 {
    Cpu2d,
    VirglClearRequired,
    DawnBackdrop,
}

fn required_gpu_features_v1(
    device_features: u64,
    dma_authorized: bool,
    render_path: GpuRenderPathV1,
) -> Option<u64> {
    let required = VIRTIO_F_VERSION_1
        | VIRTIO_F_ACCESS_PLATFORM
        | match render_path {
            GpuRenderPathV1::Cpu2d => 0,
            GpuRenderPathV1::VirglClearRequired | GpuRenderPathV1::DawnBackdrop => {
                VIRTIO_GPU_F_VIRGL
            }
        };
    (dma_authorized && device_features & required == required).then_some(required)
}

// --- Virtio status bits -------------------------------------------------------
const VIRTIO_STATUS_ACKNOWLEDGE: u8 = 1;
const VIRTIO_STATUS_DRIVER: u8 = 2;
const VIRTIO_STATUS_DRIVER_OK: u8 = 4;
const VIRTIO_STATUS_FEATURES_OK: u8 = 8;
const VIRTIO_STATUS_FAILED: u8 = 128;

// --- virtio-gpu control types (virtio spec) ----------------------------------
const VIRTIO_GPU_CMD_GET_DISPLAY_INFO: u32 = 0x0100;
const VIRTIO_GPU_CMD_RESOURCE_CREATE_2D: u32 = 0x0101;
const VIRTIO_GPU_CMD_SET_SCANOUT: u32 = 0x0103;
const VIRTIO_GPU_CMD_RESOURCE_FLUSH: u32 = 0x0104;
const VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D: u32 = 0x0105;
const VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING: u32 = 0x0106;

const VIRTIO_GPU_RESP_OK_NODATA: u32 = 0x1100;
const VIRTIO_GPU_RESP_OK_DISPLAY_INFO: u32 = 0x1101;
const VIRTIO_GPU_RESP_ERR_UNSPEC: u32 = 0x1200;
const VIRTIO_GPU_RESP_ERR_OUT_OF_MEMORY: u32 = 0x1201;
const VIRTIO_GPU_RESP_ERR_INVALID_SCANOUT_ID: u32 = 0x1202;
const VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID: u32 = 0x1203;
const VIRTIO_GPU_RESP_ERR_INVALID_CONTEXT_ID: u32 = 0x1204;
const VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER: u32 = 0x1205;
const VIRTIO_GPU_FLAG_FENCE: u32 = 1 << 0;

// B8G8R8A8_UNORM (matches DisplayOS' 32bpp BGRA path)
const VIRTIO_GPU_FORMAT_B8G8R8A8_UNORM: u32 = 1;

// --- Memory layout ------------------------------------------------------------
const VRING_ALIGNMENT: u64 = 4096;
#[cfg(not(test))]
static COMPLETED_SCANOUT_FLUSHES: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
std::thread_local! {
    static FLUSHES_PER_TEST: AtomicU64 = const { AtomicU64::new(0) };
}
#[cfg(test)]
struct FlushCount;
#[cfg(test)]
impl FlushCount {
    fn load(&self, order: Ordering) -> u64 {
        FLUSHES_PER_TEST.with(|cell| cell.load(order))
    }
    fn fetch_add(&self, value: u64, order: Ordering) -> u64 {
        FLUSHES_PER_TEST.with(|cell| cell.fetch_add(value, order))
    }
}
#[cfg(test)]
static COMPLETED_SCANOUT_FLUSHES: FlushCount = FlushCount;

static COMPLETED_VIRGL_FLUSHES: AtomicU64 = AtomicU64::new(0);

pub fn completed_scanout_flushes() -> (u64, u64) {
    (
        COMPLETED_SCANOUT_FLUSHES.load(Ordering::Acquire),
        COMPLETED_VIRGL_FLUSHES.load(Ordering::Acquire),
    )
}

const GPU_QUEUE_SIZE: u16 = if cfg!(feature = "dawn-virgl") { 16 } else { 8 };
const VRING_PAGES: usize = 2; // 8 KiB
#[cfg(target_arch = "aarch64")]
const SUBMIT_SPIN_LIMIT: u32 = 1_000_000;
#[cfg(not(target_arch = "aarch64"))]
const SUBMIT_SPIN_LIMIT: u32 = 2_000_000;
#[cfg(target_arch = "aarch64")]
const SUBMIT_SPIN_LIMIT_UNHEALTHY: u32 = 200_000;
#[cfg(not(target_arch = "aarch64"))]
const SUBMIT_SPIN_LIMIT_UNHEALTHY: u32 = 200_000;
#[cfg(target_arch = "aarch64")]
const SUBMIT_SPIN_BEFORE_WAIT: u32 = 4096;
#[cfg(not(target_arch = "aarch64"))]
const SUBMIT_SPIN_BEFORE_WAIT: u32 = 64;
#[cfg(target_arch = "aarch64")]
const RESP_SPIN_BEFORE_WAIT: u32 = 512;
#[cfg(not(target_arch = "aarch64"))]
const RESP_SPIN_BEFORE_WAIT: u32 = 64;
#[cfg(target_arch = "aarch64")]
const SUBMIT_TIME_BUDGET_MS: u64 = 1500;
#[cfg(not(target_arch = "aarch64"))]
const SUBMIT_TIME_BUDGET_MS: u64 = 8;
#[cfg(target_arch = "aarch64")]
const TRANSFER_TIME_BUDGET_MS: u64 = 40;
#[cfg(not(target_arch = "aarch64"))]
const TRANSFER_TIME_BUDGET_MS: u64 = 8;
#[cfg(target_arch = "aarch64")]
const TRANSFER_TIME_JITTER_MS: u64 = 1000;
#[cfg(not(target_arch = "aarch64"))]
const TRANSFER_TIME_JITTER_MS: u64 = 0;
const RESP_POLL_LIMIT: u32 = 128;
const GPU_STAGE_STALL_MS: u64 = 12;
const PRESENT_FLUSH_ONLY: bool = option_env!("KAGIROI_VIRTIO_GPU_PRESENT_FLUSH_ONLY").is_some();
// 既定は async flush を有効化して、present 提出での待ち詰まりを抑える。
// 明示的に KAGIROI_VIRTIO_GPU_PRESENT_SYNC を指定した場合のみ無効化する。
const PRESENT_ASYNC: bool = option_env!("KAGIROI_VIRTIO_GPU_PRESENT_SYNC").is_none();

static GPU_STALL_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
#[cfg(not(test))]
static PRESENT_ASYNC_COMPLETION_POLLS: AtomicU32 = AtomicU32::new(0);
#[cfg(test)]
std::thread_local! {
    static PRESENT_ASYNC_COMPLETION_POLLS_PER_TEST: AtomicU32 = const { AtomicU32::new(0) };
}
#[cfg(test)]
static PRESENT_ASYNC_COMPLETION_POLLS: PerTestAtomicU32 =
    PerTestAtomicU32(&PRESENT_ASYNC_COMPLETION_POLLS_PER_TEST);

/// Host tests only: a device-wide atomic held per libtest thread. Each test
/// drives its own fake device on its own thread, so device-wide counters and
/// health must not be shared with (or reset by) tests running in parallel.
/// Only the operations the driver uses are provided.
#[cfg(test)]
struct PerTestAtomicU32(&'static std::thread::LocalKey<AtomicU32>);
#[cfg(test)]
impl PerTestAtomicU32 {
    fn load(&self, order: Ordering) -> u32 {
        self.0.with(|cell| cell.load(order))
    }
    fn store(&self, value: u32, order: Ordering) {
        self.0.with(|cell| cell.store(value, order));
    }
    fn fetch_add(&self, value: u32, order: Ordering) -> u32 {
        self.0.with(|cell| cell.fetch_add(value, order))
    }
}
#[cfg(test)]
struct PerTestAtomicBool(&'static std::thread::LocalKey<AtomicBool>);
#[cfg(test)]
impl PerTestAtomicBool {
    fn load(&self, order: Ordering) -> bool {
        self.0.with(|cell| cell.load(order))
    }
    fn store(&self, value: bool, order: Ordering) {
        self.0.with(|cell| cell.store(value, order));
    }
}

#[inline(always)]
fn tsc_delta_ms(delta: u64, tsc_hz: u64) -> u64 {
    if tsc_hz == 0 {
        0
    } else {
        ((delta as u128)
            .saturating_mul(1000u128)
            .saturating_div(tsc_hz as u128)) as u64
    }
}

fn log_gpu_stage(stage: &'static str, ms: u64, bytes: u64, r: VirtioGpuRect) {
    if ms < GPU_STAGE_STALL_MS {
        return;
    }
    let n = GPU_STALL_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
    if n < 8 || n.is_power_of_two() {
        crate::serial_println!(
            "[GUI][GPU] stall stage={} ms={} bytes={} rect={} {} {} {}",
            stage,
            ms,
            bytes,
            r.x,
            r.y,
            r.width,
            r.height
        );
    }
}

#[inline(always)]
fn submit_wait() {
    // Yield to host/device processing. On aarch64, use nohang wait (self-pid)
    // to avoid handing off to a different task while still crossing the kernel boundary.
    if cfg!(target_arch = "aarch64") {
        wait::wait_nohang(WaitSet::IRQ_OTHER | WaitSet::TIMER0);
        return;
    }
    wait::wait(WaitSet::IRQ_OTHER | WaitSet::TIMER0);
}

#[inline(always)]
fn transfer_time_budget_ms(bytes: u64) -> u64 {
    if cfg!(target_arch = "aarch64") {
        // Scale budget with transfer size to avoid false timeouts on HVF.
        let mib = bytes.saturating_add((1u64 << 20) - 1) >> 20;
        let extra = mib.saturating_mul(120);
        let budget = TRANSFER_TIME_BUDGET_MS
            .saturating_add(extra)
            .saturating_add(TRANSFER_TIME_JITTER_MS);
        budget.min(SUBMIT_TIME_BUDGET_MS)
    } else {
        TRANSFER_TIME_BUDGET_MS
    }
}

fn negotiate_features_pci(
    common: *mut VirtioPciCommonCfg,
    allow_access_platform: bool,
    render_path: GpuRenderPathV1,
) -> Option<u64> {
    if common.is_null() {
        return None;
    }
    unsafe {
        ptr::write_volatile(addr_of_mut!((*common).device_status), 0);
        fence(Ordering::SeqCst);
        if ptr::read_volatile(addr_of!((*common).device_status)) != 0 {
            return None;
        }
    }
    negotiate_after_pci_reset(common, allow_access_platform, render_path)
}

// Both initial activation and a new queue after reset use the same PCI
// negotiation. Never perform an unobserved second reset during recovery.
fn negotiate_after_pci_reset(
    common: *mut VirtioPciCommonCfg,
    allow_access_platform: bool,
    render_path: GpuRenderPathV1,
) -> Option<u64> {
    if common.is_null() {
        return None;
    }
    unsafe {
        if ptr::read_volatile(addr_of!((*common).device_status)) != 0 {
            return None;
        }
        set_status(common, VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER);
        let dev_features = read_device_features(common);
        DISPLAY_MODE_FOLLOWS.store(dev_features & VIRTIO_GPU_F_EDID != 0, Ordering::Release);
        let Some(drv_features) =
            required_gpu_features_v1(dev_features, allow_access_platform, render_path)
        else {
            if render_path != GpuRenderPathV1::Cpu2d && dev_features & VIRTIO_GPU_F_VIRGL == 0 {
                DAWN_INIT_REASON.store(5, Ordering::Release);
            }
            set_status(common, VIRTIO_STATUS_FAILED);
            return None;
        };
        write_driver_features(common, drv_features);
        set_status(common, VIRTIO_STATUS_FEATURES_OK);
        let st = ptr::read_volatile(addr_of!((*common).device_status));
        if (st & VIRTIO_STATUS_FEATURES_OK) == 0 {
            ptr::write_volatile(
                addr_of_mut!((*common).device_status),
                st | VIRTIO_STATUS_FAILED,
            );
            return None;
        }
        return Some(drv_features);
    }
}

// The whole GPU DMA region maps here: the scanout staging, the draw buffers,
// the textures and the control ring. DisplayOS uses nothing else in this
// user slot but its heap, which starts where the largest region one
// allocation can be (128 MiB) ends.
#[cfg(target_arch = "aarch64")]
const VRING_UVA_BASE: usize = kagiroi_rt::service_heap::DISPLAY_DMA_BASE;
#[cfg(target_arch = "aarch64")]
const _: () = assert!(
    VRING_UVA_BASE + abi::syscall::EXO_ALLOC_UNMAPPED_RAM_MAX_PAGES_V1 * 4096
        <= kagiroi_rt::service_heap::DISPLAY_SERVICE_HEAP_BASE
);
#[cfg(not(target_arch = "aarch64"))]
const VRING_UVA_BASE: usize = 0x0000_0003_7800_0000;
#[cfg(target_arch = "aarch64")]
const PCI_MMIO_BASE: usize = 0x0000_0003_2c00_0000;
#[cfg(not(target_arch = "aarch64"))]
const PCI_MMIO_BASE: usize = 0x0000_0003_6200_0000;
const PCI_MMIO_STRIDE: usize = 0x0000_0000_0000_1000;
const PCI_MMIO_SLOTS_PER_DEVICE: usize = 8;
const MMIO_UVA_BASE: usize = 0x0000_0003_1500_0000;
const VIRTIO_MMIO_MAGIC: u32 = 0x7472_6976;
const VIRTIO_MMIO_VERSION_MODERN: u32 = 2;
const VIRTIO_MMIO_STRIDE: usize = 0x200;
const VIRTIO_MMIO_SLOTS: usize = 4096 / VIRTIO_MMIO_STRIDE;
const MAX_MMIO_MAP_PAGES: usize = 16;
const MMIO_UVA_STRIDE: usize = MAX_MMIO_MAP_PAGES * 4096;
#[cfg(target_arch = "aarch64")]
const AARCH64_VIRTIO_MMIO_BASE_PFN: u32 = (0x0A00_0000u64 >> 12) as u32;

#[repr(C, packed)]
#[derive(Default, Clone, Copy)]
struct VirtqDesc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}

const VIRTQ_DESC_F_NEXT: u16 = 1;
const VIRTQ_DESC_F_WRITE: u16 = 2;

#[repr(C, packed)]
#[derive(Default, Clone, Copy)]
struct VirtqAvail {
    flags: u16,
    idx: u16,
    ring: [u16; GPU_QUEUE_SIZE as usize],
    used_event: u16,
}

#[repr(C, packed)]
#[derive(Default, Clone, Copy)]
struct VirtqUsedElem {
    id: u32,
    len: u32,
}

#[repr(C, packed)]
#[derive(Default, Clone, Copy)]
struct VirtqUsed {
    flags: u16,
    idx: u16,
    ring: [VirtqUsedElem; GPU_QUEUE_SIZE as usize],
    avail_event: u16,
}

// --- virtio-gpu structures ----------------------------------------------------
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct VirtioGpuCtrlHdr {
    type_: u32,
    flags: u32,
    fence_id: u64,
    ctx_id: u32,
    padding: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct VirtioGpuRect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

#[derive(Debug, PartialEq, Eq)]
struct GuestFrameDigestPending {
    win_id: u16,
    frame_id: u64,
    width: u32,
    height: u32,
    stride_bytes: u32,
    damage_rect_count: u32,
    damage_bytes: u64,
    source: u32,
    digest: [u8; 32],
}

#[derive(Debug, PartialEq, Eq)]
struct AsyncPresentFrameDigestPendingV1 {
    present_count: u64,
    frame: GuestFrameDigestPending,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct VirtioGpuDisplayOne {
    r: VirtioGpuRect,
    enabled: u32,
    flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct VirtioGpuRespDisplayInfo {
    hdr: VirtioGpuCtrlHdr,
    pmodes: [VirtioGpuDisplayOne; 16],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct VirtioGpuCmdResourceCreate2d {
    hdr: VirtioGpuCtrlHdr,
    resource_id: u32,
    format: u32,
    width: u32,
    height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct VirtioGpuMemEntry {
    addr: u64,
    length: u32,
    padding: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct VirtioGpuCmdResourceAttachBacking1 {
    hdr: VirtioGpuCtrlHdr,
    resource_id: u32,
    nr_entries: u32,
    entry: VirtioGpuMemEntry,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct VirtioGpuCmdSetScanout {
    hdr: VirtioGpuCtrlHdr,
    r: VirtioGpuRect,
    scanout_id: u32,
    resource_id: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct VirtioGpuCmdResourceFlush {
    hdr: VirtioGpuCtrlHdr,
    r: VirtioGpuRect,
    resource_id: u32,
    padding: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct VirtioGpuCmdTransferToHost2d {
    hdr: VirtioGpuCtrlHdr,
    r: VirtioGpuRect,
    offset: u64,
    resource_id: u32,
    padding: u32,
}

// --- Runtime -----------------------------------------------------------------
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PresentAsyncStateV1 {
    Idle,
    InFlight,
    Completed,
    Invalidated(GpuControlqFailureV1),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GpuControlqCompletionModeV1 {
    Synchronous,
    AsyncPresent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GpuControlqResponseClassV1 {
    NoData,
    DisplayInfo,
    VirglCapsetInfo,
    VirglCapset,
}

impl GpuControlqResponseClassV1 {
    const fn success_type(self) -> u32 {
        match self {
            Self::NoData => VIRTIO_GPU_RESP_OK_NODATA,
            Self::DisplayInfo => VIRTIO_GPU_RESP_OK_DISPLAY_INFO,
            Self::VirglCapsetInfo => 0x1102,
            Self::VirglCapset => 0x1103,
        }
    }

    const fn exact_used_len(self, response_type: u32) -> Option<u32> {
        if response_type == self.success_type() {
            return Some(match self {
                Self::NoData => core::mem::size_of::<VirtioGpuCtrlHdr>() as u32,
                Self::DisplayInfo => core::mem::size_of::<VirtioGpuRespDisplayInfo>() as u32,
                Self::VirglCapsetInfo => 40,
                Self::VirglCapset => (24 + virgl::CAPSET_BYTES) as u32,
            });
        }
        if matches!(
            response_type,
            VIRTIO_GPU_RESP_ERR_UNSPEC
                | VIRTIO_GPU_RESP_ERR_OUT_OF_MEMORY
                | VIRTIO_GPU_RESP_ERR_INVALID_SCANOUT_ID
                | VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID
                | VIRTIO_GPU_RESP_ERR_INVALID_CONTEXT_ID
                | VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER
        ) {
            return Some(core::mem::size_of::<VirtioGpuCtrlHdr>() as u32);
        }
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GpuQueueNotifyTransportV1 {
    PciModern,
    MmioModern,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GpuQueueNotifyReceiptV1 {
    transport: GpuQueueNotifyTransportV1,
    queue_index: u16,
    byte_offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GpuQueueNotifyErrorV1 {
    MmioRegistersUnavailable,
    PciCommonUnavailable,
    PciNotifyUnavailable,
    PciAddress(super::transport::PciNotifyAddressErrorV1),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GpuControlqFailureV1 {
    CompletedResponseBindingLost,
    QueueSizeZero,
    UnownedUsedEntryBeforeSubmit,
    UnknownRequestType,
    FenceIdentityExhausted,
    LifecycleGenerationUnavailable,
    DriverAvailIndexTampered,
    PreparedTransitionRejected,
    AvailTransitionRejected,
    AvailPublicationReadbackMismatch,
    NotifyTransitionRejected,
    PostPublishNotifyFailed(GpuQueueNotifyErrorV1),
    AvailPublicationIdentityLost,
    UsedGenerationMismatch,
    UsedSequenceGap,
    UsedSequenceReordered,
    WrongDescriptorHead,
    WrongUsedLength,
    UsedTransitionRejected,
    RequestBindingLostBeforeTerminal,
    TerminalResponseMissing,
    TerminalResponseMissingFence,
    TerminalResponseWrongFence,
    TerminalResponseClassRejected,
    TerminalResponseBindingMismatch,
    SubmissionLost,
    TerminalCompletionUnconfirmed,
    AsyncBoundedCompletionUnconfirmed,
    AsyncExplicitErrorResponse,
    AsyncControlqOwnerMismatch,
    DeviceResetReceipt,
    ReturnedToInitCustody,
    HandedToCloseCustody,
    RetainedWithoutLifecycleCustody,
}

impl GpuControlqFailureV1 {
    const fn as_str(self) -> &'static str {
        match self {
            Self::CompletedResponseBindingLost => "controlq_completed_response_binding_lost",
            Self::QueueSizeZero => "controlq_queue_size_zero",
            Self::UnownedUsedEntryBeforeSubmit => "controlq_unowned_used_entry_before_submit",
            Self::UnknownRequestType => "controlq_unknown_request_type",
            Self::FenceIdentityExhausted => "controlq_fence_identity_exhausted",
            Self::LifecycleGenerationUnavailable => "controlq_lifecycle_generation_unavailable",
            Self::DriverAvailIndexTampered => "controlq_driver_avail_index_tampered",
            Self::PreparedTransitionRejected => "controlq_prepared_transition_rejected",
            Self::AvailTransitionRejected => "controlq_avail_transition_rejected",
            Self::AvailPublicationReadbackMismatch => {
                "controlq_avail_publication_readback_mismatch"
            }
            Self::NotifyTransitionRejected => "controlq_notify_transition_rejected",
            Self::PostPublishNotifyFailed(_) => "controlq_post_publish_notify_failed",
            Self::AvailPublicationIdentityLost => "controlq_avail_publication_identity_lost",
            Self::UsedGenerationMismatch => "controlq_used_generation_mismatch",
            Self::UsedSequenceGap => "controlq_used_sequence_gap",
            Self::UsedSequenceReordered => "controlq_used_sequence_reordered",
            Self::WrongDescriptorHead => "controlq_wrong_descriptor_head",
            Self::WrongUsedLength => "controlq_wrong_used_length",
            Self::UsedTransitionRejected => "controlq_used_transition_rejected",
            Self::RequestBindingLostBeforeTerminal => {
                "controlq_request_binding_lost_before_terminal"
            }
            Self::TerminalResponseMissing => "controlq_terminal_response_missing",
            Self::TerminalResponseMissingFence => "controlq_terminal_response_missing_fence",
            Self::TerminalResponseWrongFence => "controlq_terminal_response_wrong_fence",
            Self::TerminalResponseClassRejected => "controlq_terminal_response_class_rejected",
            Self::TerminalResponseBindingMismatch => "controlq_terminal_response_binding_mismatch",
            Self::SubmissionLost => "controlq_submission_lost",
            Self::TerminalCompletionUnconfirmed => "controlq_terminal_completion_unconfirmed",
            Self::AsyncBoundedCompletionUnconfirmed => {
                "present_async_bounded_completion_unconfirmed"
            }
            Self::AsyncExplicitErrorResponse => "present_async_explicit_error_response",
            Self::AsyncControlqOwnerMismatch => "present_async_controlq_owner_mismatch",
            Self::DeviceResetReceipt => "controlq_device_reset_receipt",
            Self::ReturnedToInitCustody => "controlq_returned_to_init_custody",
            Self::HandedToCloseCustody => "controlq_handed_to_close_custody",
            Self::RetainedWithoutLifecycleCustody => "controlq_retained_without_lifecycle_custody",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct GpuControlqSubmissionV1 {
    request_type: u32,
    expected_response_type: u32,
    response_class: GpuControlqResponseClassV1,
    fence_id: u64,
    avail_idx: u16,
    expected_used_idx: u16,
    expected_head_id: u32,
    lifecycle_generation: u64,
    completion_mode: GpuControlqCompletionModeV1,
}

#[derive(Debug, PartialEq, Eq)]
struct GpuControlqUsedReceiptV1 {
    lifecycle_generation: u64,
    used_idx: u16,
    head_id: u32,
    len: u32,
    fence_id: u64,
    response_type: u32,
}

#[derive(Debug, PartialEq, Eq)]
struct GpuControlqTransactionV1 {
    submission: GpuControlqSubmissionV1,
    notify_receipt: Option<GpuQueueNotifyReceiptV1>,
    used_receipt: Option<GpuControlqUsedReceiptV1>,
    async_frame_digest: Option<AsyncPresentFrameDigestPendingV1>,
}

impl GpuControlqTransactionV1 {
    fn new(
        submission: GpuControlqSubmissionV1,
        async_frame_digest: Option<AsyncPresentFrameDigestPendingV1>,
    ) -> Self {
        Self {
            submission,
            notify_receipt: None,
            used_receipt: None,
            async_frame_digest,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GpuControlqObservationV1 {
    Idle,
    Prepared(GpuControlqCompletionModeV1),
    AvailPublished(GpuControlqCompletionModeV1),
    NotifySubmitted(GpuControlqCompletionModeV1),
    UsedObservedAwaitingTerminal(GpuControlqCompletionModeV1),
    Completed {
        completion_mode: GpuControlqCompletionModeV1,
        expected_response_type: u32,
        response_type: u32,
    },
    Indeterminate(GpuControlqFailureV1),
    Invalidated(GpuControlqFailureV1),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GpuUsedIndexObservationV1 {
    Pending,
    Next,
    Gap,
    Reordered,
}

#[derive(Debug, PartialEq, Eq)]
enum GpuControlqStateV1 {
    Idle,
    Prepared(GpuControlqTransactionV1),
    AvailPublished(GpuControlqTransactionV1),
    NotifySubmitted(GpuControlqTransactionV1),
    UsedObservedAwaitingTerminal(GpuControlqTransactionV1),
    Completed {
        transaction: GpuControlqTransactionV1,
        response_type: u32,
    },
    Indeterminate {
        transaction: Option<GpuControlqTransactionV1>,
        reason: GpuControlqFailureV1,
    },
    Invalidated {
        transaction: Option<GpuControlqTransactionV1>,
        reason: GpuControlqFailureV1,
    },
}

impl GpuControlqStateV1 {
    const fn transaction(&self) -> Option<&GpuControlqTransactionV1> {
        match self {
            Self::Idle => None,
            Self::Prepared(transaction)
            | Self::AvailPublished(transaction)
            | Self::NotifySubmitted(transaction)
            | Self::UsedObservedAwaitingTerminal(transaction)
            | Self::Completed { transaction, .. } => Some(transaction),
            Self::Indeterminate { transaction, .. } | Self::Invalidated { transaction, .. } => {
                transaction.as_ref()
            }
        }
    }

    const fn submission(&self) -> Option<&GpuControlqSubmissionV1> {
        match self.transaction() {
            Some(transaction) => Some(&transaction.submission),
            None => None,
        }
    }

    const fn observation(&self) -> GpuControlqObservationV1 {
        match self {
            Self::Idle => GpuControlqObservationV1::Idle,
            Self::Prepared(transaction) => {
                GpuControlqObservationV1::Prepared(transaction.submission.completion_mode)
            }
            Self::AvailPublished(transaction) => {
                GpuControlqObservationV1::AvailPublished(transaction.submission.completion_mode)
            }
            Self::NotifySubmitted(transaction) => {
                GpuControlqObservationV1::NotifySubmitted(transaction.submission.completion_mode)
            }
            Self::UsedObservedAwaitingTerminal(transaction) => {
                GpuControlqObservationV1::UsedObservedAwaitingTerminal(
                    transaction.submission.completion_mode,
                )
            }
            Self::Completed {
                transaction,
                response_type,
            } => GpuControlqObservationV1::Completed {
                completion_mode: transaction.submission.completion_mode,
                expected_response_type: transaction.submission.expected_response_type,
                response_type: *response_type,
            },
            Self::Indeterminate { reason, .. } => GpuControlqObservationV1::Indeterminate(*reason),
            Self::Invalidated { reason, .. } => GpuControlqObservationV1::Invalidated(*reason),
        }
    }

    const fn descriptor_reuse_permitted(&self) -> bool {
        matches!(
            self,
            Self::Idle
                | Self::Completed {
                    transaction: GpuControlqTransactionV1 {
                        submission: GpuControlqSubmissionV1 {
                            completion_mode: GpuControlqCompletionModeV1::Synchronous,
                            ..
                        },
                        ..
                    },
                    ..
                }
        )
    }

    fn begin_owned(
        &mut self,
        submission: GpuControlqSubmissionV1,
        async_frame_digest: Option<AsyncPresentFrameDigestPendingV1>,
    ) -> bool {
        if async_frame_digest.is_some()
            && submission.completion_mode != GpuControlqCompletionModeV1::AsyncPresent
        {
            return false;
        }
        if matches!(
            self,
            Self::Completed {
                transaction: GpuControlqTransactionV1 {
                    submission: GpuControlqSubmissionV1 {
                        completion_mode: GpuControlqCompletionModeV1::Synchronous,
                        ..
                    },
                    ..
                },
                ..
            }
        ) {
            *self = Self::Idle;
        }
        if !matches!(self, Self::Idle) {
            return false;
        }
        *self = Self::Prepared(GpuControlqTransactionV1::new(
            submission,
            async_frame_digest,
        ));
        true
    }

    #[cfg(test)]
    fn begin(&mut self, submission: GpuControlqSubmissionV1) -> bool {
        self.begin_owned(submission, None)
    }

    fn take_completed_async_frame_digest(&mut self) -> Option<AsyncPresentFrameDigestPendingV1> {
        match self {
            Self::Completed {
                transaction,
                response_type,
            } if transaction.submission.completion_mode
                == GpuControlqCompletionModeV1::AsyncPresent
                && *response_type == transaction.submission.expected_response_type =>
            {
                transaction.async_frame_digest.take()
            }
            _ => None,
        }
    }

    fn mark_avail_published(&mut self) -> bool {
        let previous = core::mem::replace(self, Self::Idle);
        match previous {
            Self::Prepared(transaction) => {
                *self = Self::AvailPublished(transaction);
                true
            }
            other => {
                *self = other;
                false
            }
        }
    }

    fn mark_notify_submitted(&mut self, receipt: GpuQueueNotifyReceiptV1) -> bool {
        let previous = core::mem::replace(self, Self::Idle);
        match previous {
            Self::AvailPublished(mut transaction) => {
                transaction.notify_receipt = Some(receipt);
                *self = Self::NotifySubmitted(transaction);
                true
            }
            other => {
                *self = other;
                false
            }
        }
    }

    fn observe_used(&mut self, receipt: GpuControlqUsedReceiptV1) -> bool {
        let previous = core::mem::replace(self, Self::Idle);
        match previous {
            Self::NotifySubmitted(mut transaction) if transaction.notify_receipt.is_some() => {
                transaction.used_receipt = Some(receipt);
                *self = Self::UsedObservedAwaitingTerminal(transaction);
                true
            }
            other => {
                *self = other;
                false
            }
        }
    }

    fn complete_bound(&mut self, response_type: u32) -> bool {
        let previous = core::mem::replace(self, Self::Idle);
        match previous {
            Self::UsedObservedAwaitingTerminal(transaction)
                if transaction.notify_receipt.is_some() && transaction.used_receipt.is_some() =>
            {
                *self = Self::Completed {
                    transaction,
                    response_type,
                };
                true
            }
            other => {
                *self = other;
                false
            }
        }
    }

    fn take_transaction(state: Self) -> Option<GpuControlqTransactionV1> {
        match state {
            Self::Idle => None,
            Self::Prepared(transaction)
            | Self::AvailPublished(transaction)
            | Self::NotifySubmitted(transaction)
            | Self::UsedObservedAwaitingTerminal(transaction)
            | Self::Completed { transaction, .. } => Some(transaction),
            Self::Indeterminate { transaction, .. } | Self::Invalidated { transaction, .. } => {
                transaction
            }
        }
    }

    fn make_indeterminate(&mut self, reason: GpuControlqFailureV1) -> bool {
        let previous = core::mem::replace(self, Self::Idle);
        let transaction = Self::take_transaction(previous);
        let retained = transaction.is_some();
        *self = Self::Indeterminate {
            transaction,
            reason,
        };
        retained
    }

    fn invalidate(&mut self, reason: GpuControlqFailureV1) {
        let previous = core::mem::replace(self, Self::Idle);
        let transaction = Self::take_transaction(previous);
        *self = Self::Invalidated {
            transaction,
            reason,
        };
    }
}

#[derive(Debug, PartialEq, Eq)]
struct GpuMappingCustodyV1 {
    base_uva: usize,
    len: usize,
    borrowed: bool,
    confirmed: bool,
}

impl GpuMappingCustodyV1 {
    const fn new(base_uva: usize, len: usize) -> Self {
        Self {
            base_uva,
            len,
            borrowed: false,
            confirmed: true,
        }
    }
}

// The participant is retained separately from control-queue completion.
#[derive(Debug, PartialEq, Eq)]
enum GpuInterruptCustodyV1 {
    Unbound,
    BorrowAttempted,
    Bound { entry: abi::pci_irq::Entry },
    Released,
}

struct GpuRuntime {
    common: *mut VirtioPciCommonCfg,
    notify_base: *mut u8,
    notify_mult: u32,
    notify_len: u32,
    mmio_regs: *mut VirtioMmioRegs,
    use_mmio_notify: bool,
    desc_uva: *mut VirtqDesc,
    avail_uva: *mut VirtqAvail,
    used_uva: *mut VirtqUsed,
    base_uva: usize,
    base_phys: u64,
    queue_size: u16,
    driver_avail_idx: u16,
    last_used_idx: u16,
    req_uva: *mut u8,
    resp_uva: *mut u8,
    req_phys: u64,
    resp_phys: u64,
    backing: Option<GpuBackingViewV1>,
    fb_base_uva: usize,
    fb_base_phys: u64,
    fb_bytes: u32,
    fb_w: u32,
    fb_h: u32,
    fb_pitch: u32,
    fb_bpp: u32,
    resource_id: u32,
    scanout_resource_id: u32,
    scanout_w: u32,
    scanout_h: u32,
    scanout_win: u16,
    scanout_set: bool,
    stage_transfer_submit_ms: u64,
    stage_transfer_resp_ms: u64,
    stage_transfer_bytes: u64,
    stage_flush_submit_ms: u64,
    stage_flush_resp_ms: u64,
    stage_flush_bytes: u64,
    controlq_state: GpuControlqStateV1,
    controlq_next_fence_id: u64,
    controlq_last_owned_fence_id: u64,
    present_async_pending: Option<VirtioGpuRect>,
    lifecycle_generation: u64,
    lifecycle_custody: Option<GpuLifecycleCustodyV1>,
    render_path: GpuRenderPathV1,
    negotiated_features: u64,
    virgl_clear: Option<virgl::ClearReadback>,
    virgl_clear_receipt: Option<VirglClearReceiptV1>,
    dawn_backdrop: Option<alloc::sync::Arc<DawnBackdrop>>,
    dawn_ui_pixels: alloc::vec::Vec<u8>,
    dawn_flight: Option<DesktopFlight>,
    dawn_boot_resident: Option<alloc::sync::Arc<alloc::vec::Vec<u32>>>,
    dawn_resident_grains: Option<alloc::sync::Arc<alloc::vec::Vec<u8>>>,
    /// The brushes that lie over everything in the frame on its way.
    dawn_trail: alloc::vec::Vec<u8>,
    dawn_pending_damage: Option<VirtioGpuRect>,
    // Retained only after the actual capset command's bound terminal validates.
    virgl_caps_v1: Option<[u8; virgl::CAPSET_BYTES]>,
    virgl_composition: Option<GpuCompositionSessionV1>,
}

// Every pointer is covered by the move-only lifecycle custody stored in the
// same value, and all runtime access is serialized by GPU_LIFECYCLE. Moving the
// value between executors is therefore permitted; shared unsynchronized access
// is deliberately not asserted.
unsafe impl Send for GpuRuntime {}

fn union_rect(a: VirtioGpuRect, b: VirtioGpuRect) -> VirtioGpuRect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = a.x.saturating_add(a.width).max(b.x.saturating_add(b.width));
    let y1 =
        a.y.saturating_add(a.height)
            .max(b.y.saturating_add(b.height));
    VirtioGpuRect {
        x: x0,
        y: y0,
        width: x1.saturating_sub(x0),
        height: y1.saturating_sub(y0),
    }
}

#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
mod repaint_barrier {
    include!("repaint/barrier.rs");
}

#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
mod repaint_replicas {
    include!("repaint/replicas.rs");
}
