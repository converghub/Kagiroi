// Minimal virtio-input (keyboard/mouse) driver for DisplayOS.
// Modern PCI (virtio 1.0) only: poll + WaitSet hybrid event collection.

#[cfg(target_arch = "aarch64")]
use abi::cache::{CACHE_MAINT_FLUSH_INVALIDATE, CACHE_MAINT_INVALIDATE};
use abi::virtio::{BootVirtioDevice, BootVirtioPciConfig};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
#[cfg(target_arch = "aarch64")]
use core::arch::asm;
use core::ptr::{self, addr_of, addr_of_mut};
use core::sync::atomic::{
    AtomicBool, AtomicU8, AtomicU16, AtomicU32, AtomicU64, AtomicUsize, Ordering,
};
#[cfg(target_arch = "aarch64")]
use kagiroi_compat_rt as virtio_input_host;
use kagiroi_rt::wait;
use libos_common::bootinfo::BootInfo;
use libos_common::cap::{Capability, Perm, Rights};
use libos_common::dma::{DmaCapabilityRoleV1, DmaManager, lease_boot_dma_role};
use libos_common::resid::ResId;
use libos_common::task::WaitSet;
use crate::util::sync::Mutex;

use super::keymap::{ScancodeSeq, keycode_to_scancode_seq, msc_scan_to_scancode_seq};
use super::{keyboard, mouse};
use crate::drivers::ram_caps;
use crate::drivers::virtio::VirtioMmioRegs;

// --- Constants ----------------------------------------------------------------
const VIRTIO_VENDOR_ID: u16 = 0x1AF4;
const VIRTIO_DEVICE_ID_INPUT: u16 = 0x1052; // virtio input device
const VIRTIO_MMIO_DEVICE_ID_INPUT: u32 = 18; // virtio input (MMIO ID)
const INPUT_QUEUE_SIZE: u16 = 256;
const VRING_ALIGNMENT: u32 = 4096;
// desc+avail の後に used ring が 4KiB アラインで配置されるため、qsz=256 では 4 ページ必要。
const VRING_PAGES: usize = 4; // 16 KiB (desc + avail + used + event buffers)
const INPUT_DMA_ROLE_PAGES: usize = VRING_PAGES * 2;
#[cfg(target_arch = "aarch64")]
const VRING_UVA_BASE: usize = 0x0000_0003_2600_0000;
#[cfg(not(target_arch = "aarch64"))]
const VRING_UVA_BASE: usize = 0x0000_0003_7000_0000;
const VRING_UVA_STRIDE: usize = VRING_PAGES * 4096;
#[cfg(target_arch = "aarch64")]
const PCI_MMIO_BASE: usize = 0x0000_0003_2a00_0000;
#[cfg(not(target_arch = "aarch64"))]
const PCI_MMIO_BASE: usize = 0x0000_0003_6000_0000;
const PCI_MMIO_STRIDE: usize = 0x0000_0000_0000_1000;
const PCI_MMIO_SLOTS_PER_DEVICE: usize = 32;
const MMIO_UVA_BASE: usize = 0x0000_0003_1400_0000;
const VIRTIO_MMIO_MAGIC: u32 = 0x7472_6976;
const VIRTIO_MMIO_VERSION_MODERN: u32 = 2;
const VIRTIO_MMIO_STRIDE: usize = 0x200;
const VIRTIO_MMIO_SLOTS: usize = 4096 / VIRTIO_MMIO_STRIDE;
const VIRTIO_MMIO_CFG_OFFSET: usize = 0x100;

#[inline(always)]
fn backoff_wait() {
    static BACKOFF_COUNT: AtomicU32 = AtomicU32::new(0);
    let n = BACKOFF_COUNT.fetch_add(1, Ordering::Relaxed);
    if cfg!(target_arch = "aarch64") {
        // aarch64/HVF では初期化中の IRQ 待ちで停止しやすいため、nohang で境界のみ踏む。
        wait::wait_nohang(WaitSet::TIMER0);
        return;
    }
    if n < 8 || (n & 0x3) != 0 {
        wait::wait_nohang(WaitSet::TIMER0);
        return;
    }
    wait::wait(WaitSet::IRQ_KBD | WaitSet::IRQ_MOUSE | WaitSet::IRQ_OTHER | WaitSet::TIMER0);
}

// event types / codes (evdev)
const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;
const EV_MSC: u16 = 0x04;

const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
const REL_WHEEL: u16 = 0x08;

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;

const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const BTN_TOOL_PEN: u16 = 0x140;
const BTN_TOOL_FINGER: u16 = 0x145;
const BTN_TOOL_MOUSE: u16 = 0x146;
const BTN_TOUCH: u16 = 0x14a;

const MSC_SCAN: u16 = 0x04;

// Virtio feature bits
const VIRTIO_F_VERSION_1: u64 = 1 << 32;
const VIRTIO_F_ACCESS_PLATFORM: u64 = 1 << 33;

// virtio-input config selectors
const VIRTIO_INPUT_CFG_ID_NAME: u8 = 0x01;
const VIRTIO_INPUT_CFG_ID_EV_BITS: u8 = 0x11;
const VIRTIO_INPUT_CFG_ID_ABS_INFO: u8 = 0x12;
// select/subsel/size + reserved[5] (virtio-input config header)
const VIRTIO_INPUT_CFG_DATA_OFFSET: usize = 8;

const MAX_PCI_REGION_PAGES: usize = PCI_MMIO_SLOTS_PER_DEVICE;
const MAX_MMIO_MAP_PAGES: usize = 16;
const MMIO_UVA_STRIDE: usize = MAX_MMIO_MAP_PAGES * 4096;
#[cfg(target_arch = "aarch64")]
const AARCH64_VIRTIO_MMIO_BASE_PFN: u32 = (0x0A00_0000u64 >> 12) as u32;

#[inline(always)]
fn boot_mmio_device_limit() -> usize {
    // aarch64 + verify-net-namespace では過去に 2 台目 MMIO 入力初期化で停滞する事例があった。
    // ただし 1 台制限だと keyboard のみ初期化され、mouse/tablet が無効化されるため、
    // 最低 2 台（keyboard + pointer）は初期化する。
    if cfg!(all(
        target_arch = "aarch64",
        feature = "verify-net-namespace"
    )) {
        2
    } else {
        usize::MAX
    }
}

// --- Virtio common structures (packed, LE fields) ----------------------------
#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioPciCommonCfg {
    device_feature_select: u32,
    device_feature: u32,
    driver_feature_select: u32,
    driver_feature: u32,
    msix_config: u16,
    num_queues: u16,
    device_status: u8,
    config_generation: u8,
    queue_select: u16,
    queue_size: u16,
    queue_msix_vector: u16,
    queue_enable: u16,
    queue_notify_off: u16,
    queue_desc_lo: u32,
    queue_desc_hi: u32,
    queue_avail_lo: u32,
    queue_avail_hi: u32,
    queue_used_lo: u32,
    queue_used_hi: u32,
}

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
#[derive(Clone, Copy)]
struct VirtqAvail {
    flags: u16,
    idx: u16,
    ring: [u16; INPUT_QUEUE_SIZE as usize],
    used_event: u16,
}

#[repr(C, packed)]
#[derive(Default, Clone, Copy)]
struct VirtqUsedElem {
    id: u32,
    len: u32,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct VirtqUsed {
    flags: u16,
    idx: u16,
    ring: [VirtqUsedElem; INPUT_QUEUE_SIZE as usize],
    avail_event: u16,
}

impl Default for VirtqAvail {
    fn default() -> Self {
        Self {
            flags: 0,
            idx: 0,
            ring: [0; INPUT_QUEUE_SIZE as usize],
            used_event: 0,
        }
    }
}

impl Default for VirtqUsed {
    fn default() -> Self {
        Self {
            flags: 0,
            idx: 0,
            ring: [VirtqUsedElem { id: 0, len: 0 }; INPUT_QUEUE_SIZE as usize],
            avail_event: 0,
        }
    }
}

#[repr(C, packed)]
#[derive(Default, Clone, Copy)]
struct VirtioInputEvent {
    type_: u16,
    code: u16,
    value: i32,
}

#[repr(C, packed)]
#[derive(Default, Clone, Copy)]
struct VirtioInputConfigHdr {
    select: u8,
    subsel: u8,
    size: u8,
    reserved: u8,
}

#[repr(C, packed)]
#[derive(Default, Clone, Copy)]
struct VirtioInputAbsInfo {
    min: i32,
    max: i32,
    fuzz: i32,
    flat: i32,
    res: i32,
}

#[derive(Default, Clone, Copy)]
struct AbsState {
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
    x: i32,
    y: i32,
    have_x: bool,
    have_y: bool,
    dirty: bool,
}

#[derive(Default, Clone, Copy)]
struct InputCfgProbe {
    score: u8,
    key_any: bool,
    rel_any: bool,
    abs_any: bool,
    name_present: bool,
    unavailable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PointerMode {
    Abs,
    Rel,
}

impl PointerMode {
    fn as_str(self) -> &'static str {
        match self {
            PointerMode::Abs => "abs",
            PointerMode::Rel => "rel",
        }
    }
}

const POINTER_FALLBACK_IDLE_MS: u64 = 200;
const KEY_PRIMARY_STEAL_MS: u64 = 1500;
const CFG_SIZE_RETRY: usize = 4;
const REENABLE_INITIAL_DELAY_MS: u64 = 800;
const REENABLE_MAX_DELAY_MS: u64 = 8000;
static VINPUT_DIAG_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static INPUT_DMA_MANAGER: Mutex<Option<DmaManager>> = Mutex::new(None);

// --- Runtime -----------------------------------------------------------------
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InputDeviceLifecycleV1 {
    Running,
    StopIndeterminate,
    Quiesced,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InputUsedReceiptErrorV1 {
    DescriptorOutOfRange,
    WrongLength,
    DuplicateDescriptor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InputNotifyErrorV1 {
    MmioTransportMissing,
    PciNotifyWindowMissing,
    InvalidMultiplier,
    OffsetOverflow,
    OutOfBounds,
    Misaligned,
}

fn pci_notify_byte_offset_v1(
    queue_notify_off: u16,
    notify_multiplier: u32,
    notify_len: u32,
) -> Result<usize, InputNotifyErrorV1> {
    if notify_len == 0 {
        return Err(InputNotifyErrorV1::PciNotifyWindowMissing);
    }
    // Virtio 1.2 section 4.1.4.4 permits zero (all queues share one
    // notification address); every non-zero multiplier for the 16-bit
    // notification layout must be an even power of two.
    if notify_multiplier != 0
        && (!notify_multiplier.is_power_of_two() || notify_multiplier & 1 != 0)
    {
        return Err(InputNotifyErrorV1::InvalidMultiplier);
    }
    let byte_off = (queue_notify_off as u32)
        .checked_mul(notify_multiplier)
        .ok_or(InputNotifyErrorV1::OffsetOverflow)?;
    let write_end = byte_off
        .checked_add(core::mem::size_of::<u16>() as u32)
        .ok_or(InputNotifyErrorV1::OffsetOverflow)?;
    if write_end > notify_len {
        return Err(InputNotifyErrorV1::OutOfBounds);
    }
    Ok(byte_off as usize)
}

fn validate_input_used_receipt_v1(
    descriptor_id: u32,
    len: u32,
    queue_size: u16,
    seen: &mut [bool; INPUT_QUEUE_SIZE as usize],
) -> Result<u16, InputUsedReceiptErrorV1> {
    if descriptor_id >= queue_size as u32 {
        return Err(InputUsedReceiptErrorV1::DescriptorOutOfRange);
    }
    if len != core::mem::size_of::<VirtioInputEvent>() as u32 {
        return Err(InputUsedReceiptErrorV1::WrongLength);
    }
    let descriptor_id = descriptor_id as u16;
    if seen[descriptor_id as usize] {
        return Err(InputUsedReceiptErrorV1::DuplicateDescriptor);
    }
    seen[descriptor_id as usize] = true;
    Ok(descriptor_id)
}

struct InputRuntime {
    dev_idx: usize,
    common: *mut VirtioPciCommonCfg,
    bound_irq: Option<BoundInputIrqDeviceV1>,
    notify_base: *mut u8,
    notify_mult: u32,
    notify_off: u16,
    notify_len: u32,
    last_msc_scan: Option<u32>,
    mmio_regs: *mut VirtioMmioRegs,
    use_mmio_notify: bool,
    desc_uva: *mut VirtqDesc,
    avail_uva: *mut VirtqAvail,
    used_uva: *mut VirtqUsed,
    event_uva: *mut VirtioInputEvent,
    base_phys: u64,
    queue_size: u16,
    last_used_idx: u16,
    dma_cap: Option<Capability>,
    abs: AbsState,
    probe: InputCfgProbe,
    cfg_ptr: Option<*mut u8>,
    cfg_probe_disabled: bool,
    cfg_reprobe_attempted: bool,
    has_key: bool,
    has_abs: bool,
    has_rel: bool,
    pointer_primary: bool,
    keyboard_primary: bool,
    pointer_mode: Option<PointerMode>,
    anomaly_count: u32,
    lifecycle: InputDeviceLifecycleV1,
    stop_receipt: InputDeviceStopReceiptV1,
    disabled_reason: &'static str,
    disabled_ms: u64,
    disabled_attempts: u32,
    disabled_until_ms: u64,
    dma_page_caps: [Capability; VRING_PAGES],
}

// Runtime custody is moved only into the global mutex and every dereference
// happens while that mutex is held. It is not independently shareable.
unsafe impl Send for InputRuntime {}

impl InputRuntime {
    fn queue_notify(&self) -> Result<(), InputNotifyErrorV1> {
        if self.use_mmio_notify {
            if self.mmio_regs.is_null() {
                return Err(InputNotifyErrorV1::MmioTransportMissing);
            }
            unsafe {
                device_wmb();
                ptr::write_volatile(addr_of_mut!((*self.mmio_regs).queue_notify), 0);
                core::sync::atomic::fence(Ordering::SeqCst);
            }
        } else {
            if self.notify_base.is_null() {
                return Err(InputNotifyErrorV1::PciNotifyWindowMissing);
            }
            let byte_off =
                pci_notify_byte_offset_v1(self.notify_off, self.notify_mult, self.notify_len)?;
            let notify_addr = (self.notify_base as usize)
                .checked_add(byte_off)
                .ok_or(InputNotifyErrorV1::OffsetOverflow)?;
            if notify_addr % core::mem::align_of::<u16>() != 0 {
                return Err(InputNotifyErrorV1::Misaligned);
            }
            unsafe {
                // virtio-pci modern notify: notify_base + queue_notify_off * notify_mult
                let ptr = self.notify_base.add(byte_off).cast::<u16>();
                device_wmb();
                ptr::write_volatile(ptr, 0);
                core::sync::atomic::fence(Ordering::SeqCst);
            }
        }
        Ok(())
    }
}

static INIT_DONE: AtomicBool = AtomicBool::new(false);
static INIT_RETRY_AT_MS: AtomicU64 = AtomicU64::new(0);
static INIT_RETRY_COUNT: AtomicU32 = AtomicU32::new(0);
static INIT_BOOTINFO_PTR: AtomicUsize = AtomicUsize::new(0);
static RUNTIME: Mutex<Vec<InputRuntime>> = Mutex::new(Vec::new());
static INIT_LOGGED: AtomicBool = AtomicBool::new(false);
static INIT_FAIL_LOGGED: AtomicBool = AtomicBool::new(false);
static INIT_DETAIL_LOGGED: AtomicBool = AtomicBool::new(false);
static USED_WARN: AtomicU16 = AtomicU16::new(0);
static REL_LOG_CNT: AtomicU8 = AtomicU8::new(0);
static BTN_LOG_CNT: AtomicU8 = AtomicU8::new(0);
static EV_LOG_CNT: AtomicU8 = AtomicU8::new(0);
static MSC_LOG_CNT: AtomicU8 = AtomicU8::new(0);
static AVAIL_LOG_CNT: AtomicU8 = AtomicU8::new(0);
#[cfg(target_arch = "aarch64")]
static CACHE_MAINT_FAIL_LOGGED: AtomicBool = AtomicBool::new(false);
#[cfg(target_arch = "aarch64")]
static CACHE_MAINT_FALLBACK_LOGGED: AtomicBool = AtomicBool::new(false);
static INPUT_DEV_COUNT: AtomicU32 = AtomicU32::new(0);
static INPUT_EVENT_TOTAL: AtomicU64 = AtomicU64::new(0);
static INPUT_USED_ADV_TOTAL: AtomicU64 = AtomicU64::new(0);
static INPUT_LAST_EVENT_MS: AtomicU64 = AtomicU64::new(0);
static INPUT_LAST_USED_IDX: AtomicU32 = AtomicU32::new(0);
static INPUT_LAST_EVENT_TYPE: AtomicU32 = AtomicU32::new(0);
static INPUT_LAST_DEV_IDX: AtomicU32 = AtomicU32::new(0);
static INPUT_LAST_KEY_MS: AtomicU64 = AtomicU64::new(0);
static INPUT_LAST_POINTER_MS: AtomicU64 = AtomicU64::new(0);
static PRIMARY_POINTER_DEV_IDX: AtomicU32 = AtomicU32::new(u32::MAX);
static PRIMARY_POINTER_MODE: AtomicU8 = AtomicU8::new(0);
static PRIMARY_POINTER_LAST_ABS_MS: AtomicU64 = AtomicU64::new(0);
static PRIMARY_KEYBOARD_DEV_IDX: AtomicU32 = AtomicU32::new(u32::MAX);
static PRIMARY_KEYBOARD_LAST_MS: AtomicU64 = AtomicU64::new(0);
static MMIO_MAPPED: AtomicBool = AtomicBool::new(false);
static MMIO_PTR: AtomicUsize = AtomicUsize::new(0);
static MMIO_PAGES: AtomicUsize = AtomicUsize::new(0);
static ABS_FALLBACK_LOGGED: AtomicBool = AtomicBool::new(false);

#[inline(always)]
fn device_rmb() {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        asm!("dsb oshld", options(nostack));
    }
    #[cfg(not(target_arch = "aarch64"))]
    core::sync::atomic::fence(Ordering::Acquire);
}

#[inline(always)]
fn device_wmb() {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        asm!("dsb oshst", options(nostack));
    }
    #[cfg(not(target_arch = "aarch64"))]
    core::sync::atomic::fence(Ordering::SeqCst);
}

#[cfg(target_arch = "aarch64")]
fn cache_maint_vring_range(rt: &InputRuntime, ptr: *const u8, len: usize, op: u32) {
    if len == 0 {
        return;
    }
    let base = rt.desc_uva as usize;
    let limit = base + VRING_PAGES * 4096;
    let start = ptr as usize;
    let end = start.saturating_add(len);
    if start < base || end > limit {
        return;
    }
    let start_page = (start - base) / 4096;
    let end_page = (end.saturating_sub(1) - base) / 4096;
    for page_idx in start_page..=end_page {
        let cap = &rt.dma_page_caps[page_idx];
        let page_uva = base + page_idx * 4096;
        // Both selectors operate on the same verified physical page through
        // the kernel alias. One successful operation covers the full page.
        let res_uva =
            virtio_input_host::sys_exo_cache_maint(cap as *const _, page_uva as u64, 4096, op);
        if res_uva.is_ok() {
            continue;
        }
        let res_phys = virtio_input_host::sys_exo_cache_maint(cap as *const _, 0, 4096, op);
        if res_phys.is_ok() {
            if !CACHE_MAINT_FALLBACK_LOGGED.swap(true, Ordering::AcqRel) {
                let res_id = unsafe { core::ptr::read_unaligned(addr_of!(cap.res_id)) };
                crate::serial_println!(
                    "[VINPUT] cache_maint fallback dev={} res=0x{:08x} uva=0x{:x} op=0x{:x}",
                    rt.dev_idx, res_id, page_uva, op
                );
            }
            continue;
        }
        if !CACHE_MAINT_FAIL_LOGGED.swap(true, Ordering::AcqRel) {
            let res_id = unsafe { core::ptr::read_unaligned(addr_of!(cap.res_id)) };
            crate::serial_println!(
                "[VINPUT] cache_maint failed dev={} res=0x{:08x} uva=0x{:x} op=0x{:x} err_uva={:?} err_phys={:?}",
                rt.dev_idx,
                res_id,
                page_uva,
                op,
                res_uva.err(),
                res_phys.err()
            );
        }
        break;
    }
}

#[cfg(not(target_arch = "aarch64"))]
fn cache_maint_vring_range(_rt: &InputRuntime, _ptr: *const u8, _len: usize, _op: u32) {}

#[inline(always)]
fn invalidate_used_header(rt: &InputRuntime) {
    #[cfg(target_arch = "aarch64")]
    cache_maint_vring_range(rt, rt.used_uva as *const u8, 8, CACHE_MAINT_INVALIDATE);
}

#[inline(always)]
fn invalidate_event_slot(rt: &InputRuntime, buf_idx: u16) {
    #[cfg(target_arch = "aarch64")]
    {
        let ptr = unsafe { rt.event_uva.add(buf_idx as usize) } as *const u8;
        cache_maint_vring_range(
            rt,
            ptr,
            core::mem::size_of::<VirtioInputEvent>(),
            CACHE_MAINT_INVALIDATE,
        );
    }
}

#[inline(always)]
fn flush_requeue_head(rt: &InputRuntime) {
    #[cfg(target_arch = "aarch64")]
    cache_maint_vring_range(
        rt,
        rt.avail_uva as *const u8,
        16,
        CACHE_MAINT_FLUSH_INVALIDATE,
    );
}

#[inline(always)]
fn flush_initial_queue_state(rt: &InputRuntime) {
    #[cfg(target_arch = "aarch64")]
    cache_maint_vring_range(
        rt,
        rt.desc_uva as *const u8,
        VRING_PAGES * 4096,
        CACHE_MAINT_FLUSH_INVALIDATE,
    );
}

// --- Public API --------------------------------------------------------------
fn input_dma_inventory(boot: &BootInfo) -> Option<(Vec<Capability>, Capability)> {
    let existing = INPUT_DMA_MANAGER.lock();
    if let Some(manager) = existing.as_ref() {
        let region = manager.regions().first()?;
        let registered_caps = manager.registration_page_caps(region.id())?;
        if registered_caps.len() != INPUT_DMA_ROLE_PAGES {
            return None;
        }
        let mut page_caps = Vec::new();
        page_caps.try_reserve_exact(INPUT_DMA_ROLE_PAGES).ok()?;
        page_caps.extend_from_slice(registered_caps);
        return Some((page_caps, *region.capability()));
    }
    drop(existing);

    let lease = unsafe { lease_boot_dma_role(boot, DmaCapabilityRoleV1::InputVring) }.ok()?;
    let lease_caps = lease.page_caps().ok()?;
    if lease_caps.len() != INPUT_DMA_ROLE_PAGES {
        return None;
    }
    // Allocate/copy before the syscall so registration has no fallible suffix.
    let mut page_caps = Vec::new();
    page_caps.try_reserve_exact(INPUT_DMA_ROLE_PAGES).ok()?;
    page_caps.extend_from_slice(lease_caps);
    let mut manager = DmaManager::new();
    let region = manager.register_region(lease).ok()?;
    let capability = *region.capability();
    *INPUT_DMA_MANAGER.lock() = Some(manager);
    Some((page_caps, capability))
}

pub fn init(bi: *const BootInfo) {
    let Some(boot) = (unsafe { BootInfo::from_ptr(bi.cast::<u8>()) }) else {
        log_once_fail("bootinfo_null");
        return;
    };
    INIT_BOOTINFO_PTR.store(bi as usize, Ordering::Release);
    if INIT_DONE.load(Ordering::Acquire) {
        return;
    }
    match init_bound_input(boot) {
        Ok(true) => return,
        Ok(false) => {} // no canonical input record/Binding: existing diagnostic caller
        Err(reason) => {
            log_once_fail(reason);
            return;
        }
    }
    let caps = unsafe { boot.cap_array() };
    let fb = unsafe { boot.fb_info() };
    let fb_bytes = fb.pitch.saturating_mul(fb.height) as u64;
    let fb_pages = ((fb_bytes + 0xFFF) >> 12) as u32;
    let fb_base_pfn = ResId(fb.fb_range_cap.res_id).payload();
    let devices = unsafe { boot.virtio_devices() };
    let configs = unsafe { boot.virtio_pci_configs() };

    let input_devices: Vec<BootVirtioDevice> = devices
        .iter()
        .filter(|d| d.vendor_id == VIRTIO_VENDOR_ID && d.device_id == VIRTIO_DEVICE_ID_INPUT)
        .copied()
        .collect();

    let mut runtimes: Vec<InputRuntime> = Vec::new();
    let mut used_ranges: Vec<(u32, u32)> = ram_caps::snapshot_reserved_ranges();
    let mut found_any = false;

    let mut mmio_inputs: Vec<(usize, *mut VirtioMmioRegs)> = Vec::new();
    for (mmio_base, mmio_pages) in map_mmio_ranges(caps) {
        let mut scanned = scan_mmio_inputs(mmio_base, mmio_pages);
        if !scanned.is_empty() {
            found_any = true;
            mmio_inputs.append(&mut scanned);
        }
    }

    let total_inputs = input_devices.len().saturating_add(mmio_inputs.len());
    if total_inputs == 0 {
        log_once_fail("device_missing");
        return;
    }
    let Some((dma_caps, input_dma_cap)) = input_dma_inventory(boot) else {
        log_once_fail("input_dma_role_unavailable");
        return;
    };
    let required_pages = VRING_PAGES.saturating_mul(total_inputs);
    if dma_caps.len() < required_pages {
        crate::serial_println!(
            "[VINPUT] input DMA role insufficient caps={} need={} devices={}",
            dma_caps.len(),
            required_pages,
            total_inputs,
        );
        return;
    }
    let dma_caps = dma_caps.as_slice();
    let prefer_pool = true;

    for (dev_idx, dev) in input_devices.iter().enumerate() {
        found_any = true;
        let cfg_slice = device_configs(dev, configs);
        let slot_base = dev_idx.saturating_mul(PCI_MMIO_SLOTS_PER_DEVICE);
        let cap_mode = cap_index_mode(cfg_slice, caps);
        let map_result = match cap_mode {
            CapIndexMode::Includes => map_pci_regions(cfg_slice, caps, slot_base, Some(true)),
            CapIndexMode::Excludes => map_pci_regions(cfg_slice, caps, slot_base, Some(false)),
            CapIndexMode::Ambiguous => {
                let first = map_pci_regions(cfg_slice, caps, slot_base, Some(false));
                let first_probe = first
                    .as_ref()
                    .map(|v| probe_device_cfg(v.5))
                    .unwrap_or_default();
                let second = map_pci_regions(cfg_slice, caps, slot_base, Some(true));
                let second_probe = second
                    .as_ref()
                    .map(|v| probe_device_cfg(v.5))
                    .unwrap_or_default();
                match (first, second) {
                    (Some(a), Some(b)) => {
                        crate::serial_println!(
                            "[VINPUT] cap_index ambiguous; probe dev={} include_score={} exclude_score={}",
                            dev_idx,
                            second_probe.score,
                            first_probe.score
                        );
                        if second_probe.score > first_probe.score {
                            Some(b)
                        } else {
                            Some(a)
                        }
                    }
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                }
            }
        };
        let (common, notify_base, notify_mult, notify_len, _isr, device_cfg) = match map_result {
            Some(v) => v,
            None => {
                crate::serial_println!("[VINPUT] init dev{} failed tag=map_regions", dev_idx);
                continue;
            }
        };
        let probe = probe_device_cfg(device_cfg);
        if probe.score == 0 {
            crate::serial_println!(
                "[VINPUT] init dev{} failed tag=cfg_probe key={} rel={} abs={} name={}",
                dev_idx,
                probe.key_any as u8,
                probe.rel_any as u8,
                probe.abs_any as u8,
                probe.name_present as u8
            );
            continue;
        }
        let abs = read_abs_state(device_cfg, dev_idx);
        if let Some(name) = read_device_name(device_cfg) {
            crate::serial_println!("[VINPUT] dev{} name={}", dev_idx, name);
        }
        log_ev_bits_summary(device_cfg, dev_idx);

        // Allocate vring (per-device) with DMA-capable pages first.
        let mut selected: Option<(usize, u32, Capability, bool)> = None;
        let use_pool = prefer_pool;
        loop {
            let (search_caps, fb_base, fb_len) = if use_pool {
                (dma_caps, 0u32, 0u32)
            } else {
                (caps, fb_base_pfn, fb_pages)
            };
            let Some((start_idx, base_pfn)) = find_contiguous_ram_caps_excluding_fb(
                search_caps,
                VRING_PAGES,
                fb_base,
                fb_len,
                &used_ranges,
                true,
            ) else {
                crate::serial_println!("[VINPUT] exact input DMA role exhausted");
                break;
            };
            let Some(end_idx) = start_idx.checked_add(VRING_PAGES) else {
                crate::serial_println!("[VINPUT] dma slice overflow dev={}", dev_idx);
                break;
            };
            let Some(page_caps) = search_caps.get(start_idx..end_idx) else {
                crate::serial_println!("[VINPUT] dma slice out of bounds dev={}", dev_idx);
                break;
            };
            let required = Rights::R | Rights::W | Rights::M | Rights::D;
            let exact = page_caps.iter().copied().enumerate().all(|(offset, cap)| {
                let Ok(offset) = u32::try_from(offset) else {
                    return false;
                };
                let Some(expected_pfn) = base_pfn.checked_add(offset) else {
                    return false;
                };
                let res = ResId(cap.res_id);
                res.ty() == 0
                    && res.payload() == expected_pfn
                    && Rights::from_bits_truncate(cap.rights).contains(required)
            });
            if !exact {
                crate::serial_println!("[VINPUT] dma slice invalid dev={}", dev_idx);
                used_ranges.push((base_pfn, VRING_PAGES as u32));
                continue;
            }
            selected = Some((start_idx, base_pfn, input_dma_cap, use_pool));
            break;
        }
        let Some((start_idx, base_pfn, dma_cap_raw, used_pool)) = selected else {
            crate::serial_println!("[VINPUT] init dev{} failed tag=ram_caps", dev_idx);
            continue;
        };
        used_ranges.push((base_pfn, VRING_PAGES as u32));
        let res_id = unsafe { core::ptr::read_unaligned(addr_of!(dma_cap_raw.res_id)) };
        let rights = unsafe { core::ptr::read_unaligned(addr_of!(dma_cap_raw.rights)) };
        let allow_access_platform = Rights::from_bits_truncate(rights).contains(Rights::D);
        crate::serial_println!(
            "[VINPUT] dma_cap ok dev={} res=0x{:08x} rights=0x{:x} pool={} base_pfn=0x{:x}",
            dev_idx,
            res_id,
            rights,
            if used_pool { 1 } else { 0 },
            base_pfn
        );
        let dma_cap = Some(dma_cap_raw);

        let Some(base_uva) = dev_idx
            .checked_mul(VRING_UVA_STRIDE)
            .and_then(|offset| VRING_UVA_BASE.checked_add(offset))
        else {
            crate::serial_println!("[VINPUT] init dev{} failed tag=vring_uva", dev_idx);
            continue;
        };
        let source_caps = if used_pool { dma_caps } else { caps };
        let Some(end_idx) = start_idx.checked_add(VRING_PAGES) else {
            crate::serial_println!("[VINPUT] init dev{} failed tag=dma_slice", dev_idx);
            continue;
        };
        let Some(segment) = source_caps.get(start_idx..end_idx) else {
            crate::serial_println!("[VINPUT] init dev{} failed tag=dma_slice", dev_idx);
            continue;
        };
        // DMA ring mapping: aarch64 は UC を優先（DMA キャッシュ整合が未実装）。
        let perm = Perm::R | Perm::W | Perm::UC;
        let rc = crate::syscall::sys_exo_map_caps(
            segment.as_ptr() as usize,
            VRING_PAGES,
            base_uva,
            perm,
        );
        if rc != 0 {
            crate::serial_println!("[VINPUT] init dev{} failed tag=map_caps rc={}", dev_idx, rc);
            continue;
        }
        unsafe {
            core::ptr::write_bytes(base_uva as *mut u8, 0, VRING_PAGES.saturating_mul(4096));
        }

        let base_phys = (base_pfn as u64) << 12;

        let qsz = setup_queue(common, base_phys, allow_access_platform);
        if qsz == 0 {
            crate::serial_println!("[VINPUT] init dev{} failed tag=queue_setup", dev_idx);
            continue;
        }
        let (desc_uva, avail_uva, used_uva, event_uva) = layout_vring(base_uva, qsz);

        // Fill descriptors and avail ring before enabling the queue
        unsafe {
            for i in 0..qsz {
                let desc = desc_uva.add(i as usize);
                let buf_phys = event_uva as u64 - base_uva as u64
                    + base_phys
                    + (i as u64) * core::mem::size_of::<VirtioInputEvent>() as u64;
                ptr::write_volatile(
                    desc,
                    VirtqDesc {
                        addr: buf_phys,
                        len: core::mem::size_of::<VirtioInputEvent>() as u32,
                        flags: VIRTQ_DESC_F_WRITE,
                        next: 0,
                    },
                );
            }
            let avail = &mut *avail_uva;
            ptr::write_volatile(addr_of_mut!(avail.flags), 0);
            for i in 0..qsz {
                ptr::write_volatile(addr_of_mut!(avail.ring[i as usize]), i);
            }
            core::sync::atomic::fence(Ordering::SeqCst);
            ptr::write_volatile(addr_of_mut!(avail.idx), qsz);
            core::sync::atomic::fence(Ordering::SeqCst);
        }
        device_wmb();

        let notify_off = unsafe {
            ptr::write_volatile(addr_of_mut!((*common).queue_select), 0);
            ptr::read_volatile(addr_of!((*common).queue_notify_off))
        };
        let notify_byte_offset = pci_notify_byte_offset_v1(notify_off, notify_mult, notify_len);
        if notify_byte_offset.is_err() {
            crate::serial_println!(
                "[VINPUT] notify window invalid dev={} len={} off={} mult={} error={:?}",
                dev_idx,
                notify_len,
                notify_off,
                notify_mult,
                notify_byte_offset.err()
            );
            crate::serial_println!("[VINPUT] init dev{} failed tag=notify_window", dev_idx);
            set_status(common, VIRTIO_STATUS_FAILED);
            continue;
        }
        // Enable queue after descriptors are visible and notify_len is sane.
        if !enable_queue_exact(common) {
            crate::serial_println!("[VINPUT] init dev{} failed tag=queue_enable", dev_idx);
            set_status(common, VIRTIO_STATUS_FAILED);
            continue;
        }
        if dev_idx == 0 {
            unsafe {
                let d0_ptr = desc_uva as *const VirtqDesc;
                let d0_addr = ptr::read_unaligned(addr_of!((*d0_ptr).addr));
                let d0_len = ptr::read_unaligned(addr_of!((*d0_ptr).len));
                let d0_flags = ptr::read_unaligned(addr_of!((*d0_ptr).flags));
                let avail_idx = ptr::read_volatile(addr_of!((*avail_uva).idx));
                crate::serial_println!(
                    "[VINPUT] qcfg dev={} qsz={} desc=0x{:x} avail=0x{:x} used=0x{:x} notify_off={} mult={}",
                    dev_idx,
                    qsz,
                    base_phys,
                    base_phys + align_up(core::mem::size_of::<VirtqDesc>() as u64 * qsz as u64, 2),
                    base_phys
                        + align_up(
                            align_up(core::mem::size_of::<VirtqDesc>() as u64 * qsz as u64, 2)
                                + vring_avail_len(qsz),
                            VRING_ALIGNMENT as u64
                        ),
                    notify_off,
                    notify_mult
                );
                crate::serial_println!(
                    "[VINPUT] desc0 addr=0x{:x} len={} flags=0x{:x} avail_idx={}",
                    d0_addr,
                    d0_len,
                    d0_flags,
                    avail_idx
                );
            }
        }

        let init_used_idx = unsafe {
            let idx = ptr::read_volatile(addr_of!((*used_uva).idx));
            u16::from_le(idx)
        };
        let runtime = InputRuntime {
            dev_idx,
            common,
            bound_irq: None,
            notify_base,
            notify_mult,
            notify_off,
            notify_len,
            last_msc_scan: None,
            mmio_regs: core::ptr::null_mut(),
            use_mmio_notify: false,
            desc_uva,
            avail_uva,
            used_uva,
            event_uva,
            base_phys,
            queue_size: qsz,
            last_used_idx: init_used_idx,
            dma_cap,
            abs,
            probe,
            cfg_ptr: device_cfg,
            cfg_probe_disabled: false,
            cfg_reprobe_attempted: false,
            has_key: probe.key_any,
            has_abs: probe.abs_any,
            has_rel: probe.rel_any,
            pointer_primary: false,
            keyboard_primary: false,
            pointer_mode: None,
            anomaly_count: 0,
            lifecycle: InputDeviceLifecycleV1::Running,
            stop_receipt: InputDeviceStopReceiptV1::default(),
            disabled_reason: "",
            disabled_ms: 0,
            disabled_attempts: 0,
            disabled_until_ms: 0,
            dma_page_caps: [segment[0], segment[1], segment[2], segment[3]],
        };
        if init_used_idx > qsz {
            let warn = USED_WARN.fetch_add(1, Ordering::Relaxed);
            if warn < 4 {
                crate::serial_println!(
                    "[VINPUT] init used_idx suspicious dev={} used_idx={} qsz={}",
                    dev_idx,
                    init_used_idx,
                    qsz
                );
            }
        }
        flush_initial_queue_state(&runtime);
        if let Err(error) = runtime.queue_notify() {
            let reset_receipt = reset_pci_device_exact(common);
            crate::serial_println!(
                "[VINPUT] init dev{} failed tag=notify error={:?} reset_complete={}",
                dev_idx,
                error,
                reset_receipt.complete() as u8
            );
            continue;
        }
        runtimes.push(runtime);
    }

    let mmio_limit = boot_mmio_device_limit();
    if mmio_limit < mmio_inputs.len() {
        crate::serial_println!(
            "[VINPUT] boot mmio clamp max={} found={} (verify-net-namespace)",
            mmio_limit,
            mmio_inputs.len()
        );
    }
    for (mmio_idx, (slot, regs)) in mmio_inputs.into_iter().enumerate() {
        if mmio_idx >= mmio_limit {
            break;
        }
        let dev_idx = runtimes.len();
        if let Some(runtime) = init_mmio_device(
            MmioDeviceInit {
                regs,
                slot,
                dev_idx,
            },
            MmioDmaInputs {
                prefer_pool,
                caps,
                dma_caps,
                dma_cap: input_dma_cap,
                fb_base_pfn,
                fb_pages,
                used_ranges: &mut used_ranges,
            },
        ) {
            runtimes.push(runtime);
        }
    }

    if runtimes.is_empty() {
        if found_any {
            log_once_fail("init_all_failed");
        } else {
            log_once_fail("device_missing");
        }
        schedule_retry("init_all_failed");
        return;
    }
    assign_primary_devices(&mut runtimes);
    let virtio_kbd_present = runtimes.iter().any(|rt| rt.keyboard_primary);
    keyboard::set_virtio_keyboard_present(virtio_kbd_present);
    log_init_details(&runtimes);
    {
        let mut guard = RUNTIME.lock();
        *guard = runtimes;
    }
    INPUT_DEV_COUNT.store(RUNTIME.lock().len() as u32, Ordering::Release);
    INIT_DONE.store(true, Ordering::Release);
    INIT_RETRY_AT_MS.store(0, Ordering::Release);
    INIT_RETRY_COUNT.store(0, Ordering::Release);
    log_once_init("ok");
}

#[derive(Clone, Copy, Debug, Default)]
pub struct InputDebugSnapshot {
    pub dev_count: u32,
    pub event_total: u64,
    pub used_adv_total: u64,
    pub last_event_ms: u64,
    pub last_used_idx: u32,
    pub last_event_type: u32,
    pub last_dev_idx: u32,
}

pub fn debug_snapshot() -> InputDebugSnapshot {
    InputDebugSnapshot {
        dev_count: INPUT_DEV_COUNT.load(Ordering::Relaxed),
        event_total: INPUT_EVENT_TOTAL.load(Ordering::Relaxed),
        used_adv_total: INPUT_USED_ADV_TOTAL.load(Ordering::Relaxed),
        last_event_ms: INPUT_LAST_EVENT_MS.load(Ordering::Relaxed),
        last_used_idx: INPUT_LAST_USED_IDX.load(Ordering::Relaxed),
        last_event_type: INPUT_LAST_EVENT_TYPE.load(Ordering::Relaxed),
        last_dev_idx: INPUT_LAST_DEV_IDX.load(Ordering::Relaxed),
    }
}

pub fn last_event_ms() -> u64 {
    INPUT_LAST_EVENT_MS.load(Ordering::Relaxed)
}

pub fn last_pointer_ms() -> u64 {
    INPUT_LAST_POINTER_MS.load(Ordering::Relaxed)
}

pub fn last_key_event_ms() -> u64 {
    INPUT_LAST_KEY_MS.load(Ordering::Relaxed)
}

fn log_vring_snapshot(rt: &InputRuntime, reason: &'static str) {
    let ticket = VINPUT_DIAG_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
    if !(ticket < 8 || ticket.is_power_of_two()) {
        return;
    }
    if rt.desc_uva.is_null() || rt.avail_uva.is_null() || rt.used_uva.is_null() {
        crate::serial_println!(
            "[VINPUT][diag] reason={} dev={} ring_ptr=null",
            reason,
            rt.dev_idx
        );
        return;
    }
    let used_idx = unsafe { u16::from_le(ptr::read_volatile(addr_of!((*rt.used_uva).idx))) };
    let avail_idx = unsafe { u16::from_le(ptr::read_volatile(addr_of!((*rt.avail_uva).idx))) };
    crate::serial_println!(
        "[VINPUT][diag] reason={} dev={} qsz={} used_idx={} last_used={} avail_idx={} anomalies={} base_phys=0x{:x}",
        reason,
        rt.dev_idx,
        rt.queue_size,
        used_idx,
        rt.last_used_idx,
        avail_idx,
        rt.anomaly_count,
        rt.base_phys
    );
    if let Some(cap) = rt.dma_cap {
        let res_id = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.res_id)) };
        let rights = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.rights)) };
        crate::serial_println!(
            "[VINPUT][diag] dma_cap res=0x{:08x} rights=0x{:08x}",
            res_id,
            rights
        );
    }
    let max = core::cmp::min(4, rt.queue_size as usize);
    for i in 0..max {
        let desc = unsafe { ptr::read_volatile(rt.desc_uva.add(i)) };
        let desc_addr = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(desc.addr)) };
        let desc_len = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(desc.len)) };
        let desc_flags = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(desc.flags)) };
        let desc_next = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(desc.next)) };
        crate::serial_println!(
            "[VINPUT][diag] desc{} addr=0x{:x} len={} flags=0x{:x} next={}",
            i,
            desc_addr,
            desc_len,
            desc_flags,
            desc_next
        );
    }
    let avail = unsafe { &*rt.avail_uva };
    let used = unsafe { &*rt.used_uva };
    for i in 0..max {
        let avail_id =
            u16::from_le(unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(avail.ring[i])) });
        let elem = unsafe { ptr::read_volatile(&used.ring[i]) };
        let elem_id =
            u32::from_le(unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(elem.id)) });
        let elem_len =
            u32::from_le(unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(elem.len)) });
        crate::serial_println!(
            "[VINPUT][diag] ring{} avail={} used_id={} used_len={}",
            i,
            avail_id,
            elem_id,
            elem_len
        );
    }
}

pub fn pointer_active_recent(window_ms: u64) -> bool {
    if INPUT_DEV_COUNT.load(Ordering::Relaxed) == 0 {
        return false;
    }
    let last = INPUT_LAST_POINTER_MS.load(Ordering::Relaxed);
    if last == 0 {
        return false;
    }
    let now = crate::orchestrator::monotonic_ms();
    now.saturating_sub(last) <= window_ms
}

/// Poll used ring and dispatch events into keyboard/mouse paths.
pub fn pump() {
    #[cfg(all(
        target_arch = "aarch64",
        target_os = "none",
        not(any(feature = "mac-graphics-workload", feature = "gio-proxy-diagnostic"))
    ))]
    root_graphics_observation::emit_if_ready();
    bound_input_evidence::service(); // no RUNTIME guard across actor/retirement effects
    let mut diag = VinputDiagScope::begin();
    if !INIT_DONE.load(Ordering::Acquire) {
        diag.not_ready();
        let next = INIT_RETRY_AT_MS.load(Ordering::Acquire);
        if next != 0 {
            let now = crate::orchestrator::monotonic_ms();
            if now >= next {
                let bi = INIT_BOOTINFO_PTR.load(Ordering::Acquire);
                if bi != 0 {
                    init(bi as *const BootInfo);
                }
            }
        }
        return;
    }
    let mut guard = RUNTIME.lock();
    if guard.is_empty() {
        return;
    };
    let mut irq_ready = [false; 3];
    for (line, ready) in irq_ready
        .iter_mut()
        .enumerate()
        .take(BOUND_IRQ_COUNT.load(Ordering::Acquire))
    {
        // A unique GPU line may have completed its one retirement while the
        // INPUT devices still run. Unknown owners are never skipped.
        if BOUND_IRQS[line].is_known_retired() {
            if !BOUND_GRAPHICS_IRQ_BORROW.may_skip_retired_line(line) {
                diag.failure(line, vdiag::FAILURE_RETIRED_LINE);
                for rt in guard.iter_mut().filter(|rt| rt.bound_irq.is_some()) {
                    disable_runtime(rt, "graphics_irq_retired_before_device_off");
                }
                return;
            }
            continue;
        }
        // A REARM refused before any effect completes before this line is
        // drained again; its devices were already read in an earlier pump.
        let was_deferred = BOUND_IRQS[line].diag_state_bits() & vdiag::LINE_DEFERRED_REARM != 0;
        match BOUND_IRQS[line].resume_deferred_rearm() {
            Ok(true) => {
                if was_deferred {
                    if let Some(l) = diag.line(line) {
                        l.resume_ok = l.resume_ok.saturating_add(1);
                    }
                }
            }
            Ok(false) => continue,
            Err(error) => {
                diag.failure(line, vdiag::FAILURE_DEFERRED_REARM);
                crate::serial_println!(
                    "[VINPUT][IRQ] deferred_rearm_failed line={} error={} role=diagnostic_fallback acceptance_eligible=false",
                    line,
                    error
                );
                for rt in guard.iter_mut().filter(|rt| rt.bound_irq.is_some()) {
                    disable_runtime(rt, "bound_irq_rearm_unknown");
                }
                return;
            }
        }
        let busy_before = BOUND_IRQS[line].busy_refusals();
        match unsafe { BOUND_IRQS[line].drain() } {
            Ok(value) => {
                *ready = value;
                let idle = !value && BOUND_IRQS[line].busy_refusals() == busy_before;
                if let Some(l) = diag.line(line) {
                    if value {
                        l.drains_delivered = l.drains_delivered.saturating_add(1);
                    } else if idle {
                        l.drains_idle = l.drains_idle.saturating_add(1);
                    }
                }
            }
            Err(error) => {
                diag.failure(line, vdiag::FAILURE_DRAIN);
                crate::serial_println!(
                    "[VINPUT][IRQ] drain_failed line={} error={} role=diagnostic_fallback acceptance_eligible=false",
                    line,
                    error
                );
                for rt in guard.iter_mut().filter(|rt| rt.bound_irq.is_some()) {
                    disable_runtime(rt, "bound_irq_delivery_unknown");
                }
                return;
            }
        }
    }
    for rt in guard.iter_mut() {
        diag.sample_device(rt);
        if rt.lifecycle != InputDeviceLifecycleV1::Running {
            try_reenable(rt);
            continue;
        }
        if let Some(irq) = rt.bound_irq {
            if !irq_ready[irq.slot] {
                continue;
            }
            let isr = unsafe { ptr::read_volatile(irq.isr) };
            // The driver's own read-to-clear value; no diagnostic read exists.
            diag.isr(rt.dev_idx, isr);
            if isr & !3 != 0 || isr & 2 != 0 {
                disable_runtime(rt, "bound_irq_device_configuration_changed");
                continue;
            }
            // Shared INTx may originate at the sibling endpoint. Only the
            // actual queue ISR bit admits this device's used batch.
            if isr & 1 == 0 {
                continue;
            }
        }
        invalidate_used_header(rt);
        device_rmb();
        let used_idx = unsafe { u16::from_le(ptr::read_volatile(addr_of!((*rt.used_uva).idx))) };
        let delta = used_idx.wrapping_sub(rt.last_used_idx);
        if delta > rt.queue_size {
            let warn = USED_WARN.fetch_add(1, Ordering::Relaxed);
            if warn < 16 || warn.is_power_of_two() {
                crate::serial_println!(
                    "[VINPUT] used_idx invalid dev={} last={} now={} delta={} qsz={}",
                    rt.dev_idx,
                    rt.last_used_idx,
                    used_idx,
                    delta,
                    rt.queue_size
                );
            }
            log_vring_snapshot(rt, "used_idx_jump");
            record_anomaly(rt);
            disable_and_reinit(rt, "used_idx_jump");
            continue;
        }
        device_rmb();
        let mut validated_ids = [0u16; INPUT_QUEUE_SIZE as usize];
        let mut seen_ids = [false; INPUT_QUEUE_SIZE as usize];
        let mut validated_len = 0usize;
        let mut validation_cursor = rt.last_used_idx;
        let mut reset_now = false;
        while validation_cursor != used_idx {
            let idx = validation_cursor % rt.queue_size;
            let elem = unsafe { ptr::read_volatile(addr_of!((*rt.used_uva).ring[idx as usize])) };
            let elem_id = u32::from_le(elem.id);
            let elem_len = u32::from_le(elem.len);
            match validate_input_used_receipt_v1(elem_id, elem_len, rt.queue_size, &mut seen_ids) {
                Ok(buf_idx) => {
                    validated_ids[validated_len] = buf_idx;
                    validated_len += 1;
                    validation_cursor = validation_cursor.wrapping_add(1);
                }
                Err(error) => {
                    static LEN_WARN: AtomicU32 = AtomicU32::new(0);
                    let n = LEN_WARN.fetch_add(1, Ordering::Relaxed);
                    if n < 8 || n.is_power_of_two() {
                        crate::serial_println!(
                            "[VINPUT][WARN] invalid used receipt dev={} used_idx={} id={} len={} error={:?}",
                            rt.dev_idx,
                            validation_cursor,
                            elem_id,
                            elem_len,
                            error
                        );
                    }
                    log_vring_snapshot(rt, "invalid_used_receipt");
                    record_anomaly(rt);
                    disable_and_reinit(rt, "invalid_used_receipt");
                    reset_now = true;
                    break;
                }
            }
        }
        if reset_now {
            continue;
        }

        if validated_len != 0 {
            let sample = EV_LOG_CNT.fetch_add(1, Ordering::Relaxed);
            if sample < 32 || sample.is_power_of_two() {
                crate::serial_println!(
                    "[VINPUT] pump validated_used dev={} old={} new={} count={}",
                    rt.dev_idx,
                    rt.last_used_idx,
                    used_idx,
                    validated_len
                );
            }
        }

        for &buf_idx in &validated_ids[..validated_len] {
            invalidate_event_slot(rt, buf_idx);
            let ev = unsafe { read_event_le(rt.event_uva.add(buf_idx as usize)) };
            #[cfg(feature = "mac-graphics-interaction12")]
            let emit_ui = !bound_input_evidence::owns_regular_delivery(rt.dev_idx);
            #[cfg(not(feature = "mac-graphics-interaction12"))]
            let emit_ui = true;
            handle_input_event(rt, ev, emit_ui);
            if let Some(irq) = rt.bound_irq {
                let delivered = BOUND_IRQS[irq.slot]
                    .delivery_snapshot()
                    .map(|v| v.delivered)
                    .unwrap_or(0);
                bound_input_evidence::capture(
                    rt.dev_idx,
                    buf_idx,
                    rt.last_used_idx,
                    delivered,
                    ev.type_,
                    ev.code,
                    ev.value,
                );
            }
            unsafe {
                let avail_idx = ptr::read_volatile(addr_of!((*rt.avail_uva).idx));
                let slot = avail_idx % rt.queue_size;
                ptr::write_volatile(addr_of_mut!((*rt.avail_uva).ring[slot as usize]), buf_idx);
                core::sync::atomic::fence(Ordering::SeqCst);
                let next_idx = avail_idx.wrapping_add(1);
                ptr::write_volatile(addr_of_mut!((*rt.avail_uva).idx), next_idx);
                core::sync::atomic::fence(Ordering::SeqCst);
                device_wmb();
                flush_requeue_head(rt);
                let sample = AVAIL_LOG_CNT.fetch_add(1, Ordering::Relaxed);
                if sample < 8 {
                    crate::serial_println!(
                        "[VINPUT] requeue dev={} buf={} avail_idx->{}",
                        rt.dev_idx,
                        buf_idx,
                        next_idx
                    );
                }
            }
            rt.last_used_idx = rt.last_used_idx.wrapping_add(1);
        }
        if validated_len != 0 {
            diag.batch(rt.dev_idx, validated_len as u64, rt.last_used_idx);
            INPUT_USED_ADV_TOTAL.fetch_add(validated_len as u64, Ordering::Relaxed);
            INPUT_LAST_USED_IDX.store(rt.last_used_idx as u32, Ordering::Relaxed);
            INPUT_LAST_DEV_IDX.store(rt.dev_idx as u32, Ordering::Relaxed);
        }

        let avail_idx = unsafe { u16::from_le(ptr::read_volatile(addr_of!((*rt.avail_uva).idx))) };
        if avail_idx == rt.last_used_idx {
            log_vring_snapshot(rt, "avail_ownership_empty");
            record_anomaly(rt);
            disable_and_reinit(rt, "avail_ownership_empty");
            continue;
        }
        if validated_len != 0 {
            if let Err(error) = rt.queue_notify() {
                crate::serial_println!(
                    "[VINPUT] notify indeterminate dev={} error={:?}",
                    rt.dev_idx,
                    error
                );
                record_anomaly(rt);
                disable_and_reinit(rt, "notify_indeterminate");
            }
        }
    }
    let observed_ms = crate::orchestrator::monotonic_ms();
    for rt in guard.iter() {
        observe_pending(rt, observed_ms);
    }
    for (line, ready) in irq_ready.into_iter().enumerate() {
        if !ready {
            continue;
        }
        let healthy = guard
            .iter()
            .filter(|rt| rt.bound_irq.is_some_and(|irq| irq.slot == line))
            .all(|rt| rt.lifecycle == InputDeviceLifecycleV1::Running);
        let rearmed = if !healthy {
            Err("bound_irq_shared_device_not_running")
        } else if let Err(error) = BOUND_GRAPHICS_IRQ_BORROW.acknowledge(line, &BOUND_IRQS[line]) {
            Err(error)
        } else if !BOUND_IRQS[line].delivery_valid() {
            Err("bound_irq_delivery_invalid")
        } else {
            BOUND_IRQS[line].rearm()
        };
        // Ok(false): REARM was refused before any effect and is completed by
        // the next pump before this line is drained again.
        if let Some(l) = diag.line(line) {
            match rearmed {
                Ok(true) => l.rearm_ok = l.rearm_ok.saturating_add(1),
                Ok(false) => l.rearm_deferred = l.rearm_deferred.saturating_add(1),
                Err(_) => l.last_failure = vdiag::FAILURE_REARM,
            }
        }
        if let Err(error) = rearmed {
            crate::serial_println!(
                "[VINPUT][IRQ] rearm_failed line={} error={} role=diagnostic_fallback acceptance_eligible=false",
                line,
                error
            );
            BOUND_IRQS[line].invalidate();
            for rt in guard.iter_mut().filter(|rt| rt.bound_irq.is_some()) {
                disable_runtime(rt, "bound_irq_rearm_unknown");
            }
            return;
        }
    }
    let busy = (0..BOUND_IRQ_COUNT.load(Ordering::Acquire))
        .map(|line| BOUND_IRQS[line].busy_refusals())
        .fold(0u64, u64::saturating_add);
    let logged = BOUND_IRQ_BUSY_LOGGED.load(Ordering::Relaxed);
    if busy > logged {
        BOUND_IRQ_BUSY_LOGGED.store(busy, Ordering::Relaxed);
        if busy <= 16 || busy.leading_zeros() != logged.leading_zeros() {
            crate::serial_println!(
                "[VINPUT][IRQ] control_busy_unobserved total={} role=diagnostic_fallback acceptance_eligible=false",
                busy
            );
        }
    }
    drop(guard);
    bound_input_evidence::service();
}
/// Highest effect-free PCI IRQ control refusal total already sampled to serial.
static BOUND_IRQ_BUSY_LOGGED: AtomicU64 = AtomicU64::new(0);
