//! aarch64 bring-up entry (QEMU virt + HVF on macOS/Apple Silicon).
//!
//! 目的: userland (hello_world / DisplayOS) の最小起動 + SVC syscall 経路の確認。
#![allow(unused_variables)]

use crate::arch::aarch64::{
    UartWriter, enable_interrupts, init_gic, init_mmu, init_mmu_secondary, install_vectors,
    uart_puts,
};
use abi::bootinfo::{
    BOOT_DMA_POOL_GRANT_GENERATION_V1, BOOT_DMA_POOL_GRANT_SCHEMA_V1, BOOTINFO_ALIGN,
    BOOTREC_ACPI_RSDP, BOOTREC_CAP_ARRAY, BOOTREC_DMA_POOL_GRANTS, BOOTREC_DTB, BOOTREC_END,
    BOOTREC_FB, BOOTREC_LOG_RING_CAPS, BOOTREC_MEM_TOTAL, BOOTREC_SPAWN_RING_CAPS,
    BOOTREC_TELEMETRY_RING_CAPS, BOOTREC_VERSION_V1, BOOTREC_VIRTIO, BootAcpiRsdpV1,
    BootCapRangeV1, BootCapability, BootDmaPoolGrantV1, BootDmaPoolGrantsHeaderV1, BootDtbV1,
    BootFbInfo, BootRecordHeader, BootSpawnRingCapsV1, ExoAbiHeaderV1, boot_dma_capability_digest,
    boot_dma_grant_id, boot_dma_pool_canonical_digest, boot_dma_pool_record_identity,
};
use abi::spawn::{SPAWN_RING_ENTRY_COUNT_V2, SPAWN_RING_ENTRY_STRIDE_V2, SpawnRingHeaderV2};
use core::alloc::{GlobalAlloc, Layout};
use core::arch::{asm, global_asm};
use core::fmt::Write;
use core::ptr::NonNull;
use core::ptr::{copy_nonoverlapping, read_unaligned, write_bytes, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use noto_sans_mono_bitmap::{FontWeight, RasterHeight};

unsafe extern "C" {
    static __bss_start: u8;
    static __bss_end: u8;
    static __kernel_image_end: u8;
    static __boot_stack_start: u8;
    static __boot_stack_end: u8;
    static __el1_stacks_start: u8;
    static __el1_stacks_end: u8;
}

#[macro_export]
macro_rules! serial_print {
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        let _ = write!($crate::arch::aarch64::UartWriter, $($arg)*);
    }};
}

#[macro_export]
macro_rules! serial_println {
    () => ($crate::serial_print!("\n"));
    ($fmt:expr) => ($crate::serial_print!(concat!($fmt, "\n")));
    ($fmt:expr, $($arg:tt)*) => ($crate::serial_print!(
        concat!($fmt, "\n"), $($arg)*));
}

// Fixed user-virtual address where the kernel exposes BootInfo (canonical-low).
// This must match `libos_common::bootinfo::BOOTINFO_UVA`.
const BOOTINFO_UVA: u64 = 0x2000_0100_0000;

// Bring-up framebuffer defaults for aarch64 virtio-gpu path.
const fn parse_env_u32(raw: Option<&'static str>, fallback: u32) -> u32 {
    match raw {
        Some(s) => {
            let bytes = s.as_bytes();
            if bytes.is_empty() {
                return fallback;
            }
            let mut acc: u32 = 0;
            let mut i = 0;
            while i < bytes.len() {
                let b = bytes[i];
                if b < b'0' || b > b'9' {
                    return fallback;
                }
                acc = acc.saturating_mul(10).saturating_add((b - b'0') as u32);
                i += 1;
            }
            if acc == 0 { fallback } else { acc }
        }
        None => fallback,
    }
}

const fn align_up_u64(value: u64, align: u64) -> u64 {
    if align == 0 {
        return value;
    }
    (value + align - 1) & !(align - 1)
}

const fn max_u64(a: u64, b: u64) -> u64 {
    if a > b { a } else { b }
}

const FB_WIDTH: u32 = parse_env_u32(option_env!("KAGIROI_FB_MIN_W"), 1280);
const FB_HEIGHT: u32 = parse_env_u32(option_env!("KAGIROI_FB_MIN_H"), 720);
const FB_BPP: u32 = 32;
const FB_PITCH: u32 = FB_WIDTH * 4;
const FB_BYTES: u64 = FB_PITCH as u64 * FB_HEIGHT as u64;
const FB_PAGES: usize = ((FB_BYTES + 0xFFF) >> 12) as usize;
// Storage IPC queue (X-tagged pages) is fixed to 3 pages in storage_shm_queue.
const IPC_QUEUE_PAGES: usize = 3;
// Role-free DisplayOS pool. DisplayOS partitions it canonically in libOS.
const DISPLAY_DMA_POOL_PAGES: usize = 18;
// Role-free large DisplayOS pool; libOS may partition it as a surface pool.
const DISPLAY_SURFACE_POOL_PAGES: usize = 1024;
// Storage virtio VRING DMA grant. Keep it exact: unused DMA authority is not
// handed to StorageOS as compatibility headroom.
const STORAGE_DMA_PAGES: usize = 4;
// NetworkOS virtio-net DMA pool (ring+buffers). Keep enough pages for bring-up.
const NETWORK_DMA_PAGES: usize = abi::net::NETWORK_DMA_BURST_PAGES;
// net-socket v1 ring-per-client shared memory (R/W/D only).
const NET_XCHAN_V1_SLOTS: usize = abi::net::NET_XCHAN_V1_SLOT_COUNT;
const NET_XCHAN_V1_PAGES_PER_SLOT: usize = abi::net::NET_XCHAN_V1_PAGES_PER_SLOT;
const NET_XCHAN_V1_PAGES: usize = NET_XCHAN_V1_SLOTS * NET_XCHAN_V1_PAGES_PER_SLOT;
// Diagnostics telemetry ring shared memory (must match libos_common::telemetry_ring).
const TELEMETRY_RING_PAGES: usize = 4;
// Log mesh ring shared memory (must match libos_common::log_ring).
const LOG_RING_PAGES: usize = 16;
// SpawnRequest transport rings (must match libos_common::spawn_transport).
const SPAWN_RING_HEADER_BYTES: usize = core::mem::size_of::<SpawnRingHeaderV2>();
const SPAWN_RING_ENTRY_STRIDE: usize = SPAWN_RING_ENTRY_STRIDE_V2;
const SPAWN_RING_ENTRY_COUNT: usize = SPAWN_RING_ENTRY_COUNT_V2 as usize;
const SPAWN_RING_BYTES: usize =
    SPAWN_RING_HEADER_BYTES + SPAWN_RING_ENTRY_STRIDE * SPAWN_RING_ENTRY_COUNT;
const SPAWN_RING_PAGES: usize = (SPAWN_RING_BYTES + 0xFFF) >> 12;
const RAM_POOL_BYTES: u64 = max_u64(
    16 * 1024 * 1024,
    align_up_u64(
        FB_BYTES
            + 8 * 1024 * 1024
            + ((DISPLAY_DMA_POOL_PAGES
                + DISPLAY_SURFACE_POOL_PAGES
                + STORAGE_DMA_PAGES
                + NETWORK_DMA_PAGES
                + NET_XCHAN_V1_PAGES
                + IPC_QUEUE_PAGES
                + TELEMETRY_RING_PAGES
                + LOG_RING_PAGES
                + SPAWN_RING_PAGES * 2) as u64
                * 4096),
        2 * 1024 * 1024,
    ),
);
const RAM_CAP_PAGES: usize = (RAM_POOL_BYTES as usize) / 4096;

const AARCH64_BOOT_PROGRESS_STAGE_COUNT: usize = 4;
const AARCH64_BOOT_PROGRESS_MARGIN: usize = 28;
const AARCH64_BOOT_PROGRESS_PANEL_MAX_WIDTH: usize = 620;
const AARCH64_BOOT_PROGRESS_PANEL_HEIGHT: usize = 148;
const AARCH64_BOOT_PROGRESS_MIN_WIDTH: usize = 220;
const AARCH64_BOOT_PROGRESS_MIN_HEIGHT: usize = 120;

#[derive(Clone, Copy)]
enum Aarch64BootProgressStage {
    RamPool,
    CapabilityLayout,
    BootInfoRecords,
    DisplayOsHandoff,
}

impl Aarch64BootProgressStage {
    const fn label(self) -> &'static str {
        match self {
            Self::RamPool => "framebuffer handoff RAM",
            Self::CapabilityLayout => "capability layout",
            Self::BootInfoRecords => "boot info records",
            Self::DisplayOsHandoff => "spawning DisplayOS",
        }
    }

    const fn progress_units(self) -> usize {
        match self {
            Self::RamPool => 1,
            Self::CapabilityLayout => 2,
            Self::BootInfoRecords => 3,
            Self::DisplayOsHandoff => 4,
        }
    }
}

#[derive(Clone, Copy)]
struct Aarch64BootProgressColor {
    r: u8,
    g: u8,
    b: u8,
}

impl Aarch64BootProgressColor {
    const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    const fn bgra(self) -> u32 {
        (self.b as u32) | ((self.g as u32) << 8) | ((self.r as u32) << 16) | (0xFFu32 << 24)
    }

    fn scaled_bgra(self, intensity: u8) -> u32 {
        let scale = intensity as u32;
        let r = (self.r as u32 * scale) / 255;
        let g = (self.g as u32 * scale) / 255;
        let b = (self.b as u32 * scale) / 255;
        b | (g << 8) | (r << 16) | (0xFFu32 << 24)
    }
}

#[derive(Clone, Copy)]
struct Aarch64BootProgressRect {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

unsafe fn draw_aarch64_boot_progress_panel(fb_phys: u64, stage: Aarch64BootProgressStage) {
    unsafe {
        if fb_phys == 0 || FB_BPP != 32 || FB_PITCH == 0 || FB_WIDTH == 0 || FB_HEIGHT == 0 {
            return;
        }
        let width = FB_WIDTH as usize;
        let height = FB_HEIGHT as usize;
        if width < AARCH64_BOOT_PROGRESS_MIN_WIDTH || height < AARCH64_BOOT_PROGRESS_MIN_HEIGHT {
            return;
        }

        let fb_base = crate::arch::aarch64::phys_to_virt(fb_phys);
        if fb_base.is_null() {
            return;
        }

        let bg = Aarch64BootProgressColor::new(4, 9, 15);
        let panel_bg = Aarch64BootProgressColor::new(12, 21, 31);
        let border = Aarch64BootProgressColor::new(72, 120, 168);
        let text = Aarch64BootProgressColor::new(232, 240, 248);
        let muted = Aarch64BootProgressColor::new(142, 166, 188);
        let accent = Aarch64BootProgressColor::new(70, 178, 255);
        let track = Aarch64BootProgressColor::new(30, 43, 56);

        fill_aarch64_boot_progress_rect(
            fb_base,
            Aarch64BootProgressRect {
                x: 0,
                y: 0,
                width,
                height,
            },
            bg,
        );

        let margin = if width >= AARCH64_BOOT_PROGRESS_MARGIN * 2
            && height >= AARCH64_BOOT_PROGRESS_MARGIN * 2
        {
            AARCH64_BOOT_PROGRESS_MARGIN
        } else {
            8
        };
        let available_width = width.saturating_sub(margin * 2);
        let available_height = height.saturating_sub(margin * 2);
        let panel = Aarch64BootProgressRect {
            x: margin,
            y: margin,
            width: available_width.min(AARCH64_BOOT_PROGRESS_PANEL_MAX_WIDTH),
            height: available_height.min(AARCH64_BOOT_PROGRESS_PANEL_HEIGHT),
        };

        fill_aarch64_boot_progress_rect(fb_base, panel, panel_bg);
        draw_aarch64_boot_progress_border(fb_base, panel, border);

        let text_x = panel.x + 18;
        draw_aarch64_boot_progress_text(
            fb_base,
            "Kagiroi aarch64 Boot",
            text_x,
            panel.y + 18,
            text,
        );
        draw_aarch64_boot_progress_text(
            fb_base,
            "diagnostic only - not release proof",
            text_x,
            panel.y + 44,
            muted,
        );
        draw_aarch64_boot_progress_text(fb_base, stage.label(), text_x, panel.y + 78, text);

        let bar_x = text_x;
        let bar_y = panel.y + panel.height.saturating_sub(28);
        let bar_width = panel.width.saturating_sub(36);
        fill_aarch64_boot_progress_rect(
            fb_base,
            Aarch64BootProgressRect {
                x: bar_x,
                y: bar_y,
                width: bar_width,
                height: 10,
            },
            track,
        );
        let filled = bar_width
            .saturating_mul(stage.progress_units())
            .saturating_div(AARCH64_BOOT_PROGRESS_STAGE_COUNT);
        fill_aarch64_boot_progress_rect(
            fb_base,
            Aarch64BootProgressRect {
                x: bar_x,
                y: bar_y,
                width: filled,
                height: 10,
            },
            accent,
        );
    }
}

unsafe fn fill_aarch64_boot_progress_rect(
    fb_base: *mut u8,
    rect: Aarch64BootProgressRect,
    color: Aarch64BootProgressColor,
) {
    unsafe {
        let width = FB_WIDTH as usize;
        let height = FB_HEIGHT as usize;
        let pitch = FB_PITCH as usize;
        let x_end = rect.x.saturating_add(rect.width).min(width);
        let y_end = rect.y.saturating_add(rect.height).min(height);
        let packed = color.bgra();
        for y in rect.y..y_end {
            let row = fb_base.add(y.saturating_mul(pitch)) as *mut u32;
            for x in rect.x..x_end {
                write_volatile(row.add(x), packed);
            }
        }
    }
}

unsafe fn draw_aarch64_boot_progress_border(
    fb_base: *mut u8,
    rect: Aarch64BootProgressRect,
    color: Aarch64BootProgressColor,
) {
    unsafe {
        fill_aarch64_boot_progress_rect(
            fb_base,
            Aarch64BootProgressRect {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: 1,
            },
            color,
        );
        fill_aarch64_boot_progress_rect(
            fb_base,
            Aarch64BootProgressRect {
                x: rect.x,
                y: rect.y + rect.height.saturating_sub(1),
                width: rect.width,
                height: 1,
            },
            color,
        );
        fill_aarch64_boot_progress_rect(
            fb_base,
            Aarch64BootProgressRect {
                x: rect.x,
                y: rect.y,
                width: 1,
                height: rect.height,
            },
            color,
        );
        fill_aarch64_boot_progress_rect(
            fb_base,
            Aarch64BootProgressRect {
                x: rect.x + rect.width.saturating_sub(1),
                y: rect.y,
                width: 1,
                height: rect.height,
            },
            color,
        );
    }
}

unsafe fn draw_aarch64_boot_progress_text(
    fb_base: *mut u8,
    text: &str,
    x: usize,
    y: usize,
    color: Aarch64BootProgressColor,
) {
    unsafe {
        let mut cursor_x = x;
        for ch in text.chars() {
            if let Some(glyph) =
                noto_sans_mono_bitmap::get_raster(ch, FontWeight::Regular, RasterHeight::Size16)
            {
                for (dy, row) in glyph.raster().iter().enumerate() {
                    for (dx, intensity) in row.iter().copied().enumerate() {
                        if intensity != 0 {
                            plot_aarch64_boot_progress_pixel(
                                fb_base,
                                cursor_x + dx,
                                y + dy,
                                color.scaled_bgra(intensity),
                            );
                        }
                    }
                }
                cursor_x = cursor_x.saturating_add(glyph.width() + 1);
            } else {
                cursor_x = cursor_x.saturating_add(8);
            }
            if cursor_x >= FB_WIDTH as usize {
                break;
            }
        }
    }
}

unsafe fn plot_aarch64_boot_progress_pixel(fb_base: *mut u8, x: usize, y: usize, color: u32) {
    unsafe {
        if x >= FB_WIDTH as usize || y >= FB_HEIGHT as usize {
            return;
        }
        let pitch = FB_PITCH as usize;
        let row = fb_base.add(y.saturating_mul(pitch)) as *mut u32;
        write_volatile(row.add(x), color);
    }
}

#[cfg(feature = "aarch64-heap-160m")]
const HEAP_SIZE: usize = 160 * 1024 * 1024;
#[cfg(not(feature = "aarch64-heap-160m"))]
const HEAP_SIZE: usize = 56 * 1024 * 1024;
const _: () = assert!(HEAP_SIZE < super::kernel_heap::BLOCK_MAX);
static HEAP_ALLOCATOR: spin::Mutex<super::kernel_heap::KernelHeap> =
    spin::Mutex::new(super::kernel_heap::KernelHeap::new());

/// Fresh RAM for the heap, from either bank; user pages leave it some
/// (`virt_ram::heap_floor`). Without a word when there is none: this runs
/// under the heap's lock.
fn fresh_heap_extent(bytes: usize) -> Option<NonNull<u8>> {
    let size = bytes as u64;
    let phys = EXTRA_RAM.allocate(size).or_else(|| {
        let left = super::virt_ram::available_low_bytes(
            NEXT_PHYS.load(Ordering::Acquire),
            PHYS_ALLOC_LIMIT,
        );
        (left >= size).then(|| unsafe { alloc_phys_range(size) })
    })?;
    NonNull::new(phys as *mut u8)
}
#[unsafe(no_mangle)]
static mut BOOT_DTB_PHYS_RAW: u64 = 0;
#[unsafe(no_mangle)]
static mut BOOT_DTB_PHYS_ALT_RAW: u64 = 0;
const BOOT_DTB_SNAPSHOT_MAX: usize = 2 * 1024 * 1024;
// In sections of their own names, so that newer code of a running Kernel can
// leave each where it is (`abi::kernel_code`).
#[unsafe(no_mangle)]
#[cfg_attr(not(test), unsafe(link_section = ".data.BOOT_DTB_SNAPSHOT_BUF"))]
static mut BOOT_DTB_SNAPSHOT_BUF: [u8; BOOT_DTB_SNAPSHOT_MAX] = [0; BOOT_DTB_SNAPSHOT_MAX];
#[unsafe(no_mangle)]
#[cfg_attr(not(test), unsafe(link_section = ".data.BOOT_DTB_SNAPSHOT_SIZE_RAW"))]
static mut BOOT_DTB_SNAPSHOT_SIZE_RAW: u32 = 0;
#[unsafe(no_mangle)]
#[cfg_attr(not(test), unsafe(link_section = ".data.BOOT_DTB_SNAPSHOT_SRC_RAW"))]
static mut BOOT_DTB_SNAPSHOT_SRC_RAW: u64 = 0;
#[unsafe(no_mangle)]
#[cfg_attr(not(test), unsafe(link_section = ".data.BOOT_DTB_SNAPSHOT_ALT_BUF"))]
static mut BOOT_DTB_SNAPSHOT_ALT_BUF: [u8; BOOT_DTB_SNAPSHOT_MAX] = [0; BOOT_DTB_SNAPSHOT_MAX];
#[unsafe(no_mangle)]
#[cfg_attr(
    not(test),
    unsafe(link_section = ".data.BOOT_DTB_SNAPSHOT_ALT_SIZE_RAW")
)]
static mut BOOT_DTB_SNAPSHOT_ALT_SIZE_RAW: u32 = 0;
#[unsafe(no_mangle)]
#[cfg_attr(
    not(test),
    unsafe(link_section = ".data.BOOT_DTB_SNAPSHOT_ALT_SRC_RAW")
)]
static mut BOOT_DTB_SNAPSHOT_ALT_SRC_RAW: u64 = 0;
#[unsafe(no_mangle)]
#[cfg_attr(not(test), unsafe(link_section = ".rodata"))]
static BOOT_DTB_SNAPSHOT_LIMIT_RAW: u32 = BOOT_DTB_SNAPSHOT_MAX as u32;
static BOOT_DTB_SIZE_RAW: AtomicU32 = AtomicU32::new(0);
static BOOT_TOPOLOGY_FROM_DTB: AtomicBool = AtomicBool::new(false);

const SMP_MAX_CORES: usize = crate::arch::aarch64::cpu::MAX_CORE;
const _: () = assert!(SMP_MAX_CORES == super::el1_stack_core::CORES);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SecondaryBootCtx {
    stack_top: u64,
    core_id: u64,
}

static mut SECONDARY_BOOT_CTX: [SecondaryBootCtx; SMP_MAX_CORES] = [SecondaryBootCtx {
    stack_top: 0,
    core_id: 0,
}; SMP_MAX_CORES];

pub(crate) fn el1_stack_layout() -> super::el1_stack_core::Layout {
    checked_el1_stack_layout().expect("invalid linked EL1 stack geometry")
}

pub(crate) fn checked_el1_stack_layout() -> Option<super::el1_stack_core::Layout> {
    let start: u64;
    let end: u64;
    let boot_start: u64;
    let boot_end: u64;
    // Linker aliases are scalar address facts. Do not compare the provenance
    // of distinct Rust extern static objects: boot_end deliberately aliases
    // region_end. The real ADRP/ADD values must reach the checked geometry.
    unsafe {
        asm!(
            "adrp {start}, {region_start}",
            "add {start}, {start}, :lo12:{region_start}",
            "adrp {end}, {region_end}",
            "add {end}, {end}, :lo12:{region_end}",
            "adrp {boot_start}, {bsp_start}",
            "add {boot_start}, {boot_start}, :lo12:{bsp_start}",
            "adrp {boot_end}, {bsp_end}",
            "add {boot_end}, {boot_end}, :lo12:{bsp_end}",
            start = out(reg) start,
            end = out(reg) end,
            boot_start = out(reg) boot_start,
            boot_end = out(reg) boot_end,
            region_start = sym __el1_stacks_start,
            region_end = sym __el1_stacks_end,
            bsp_start = sym __boot_stack_start,
            bsp_end = sym __boot_stack_end,
            options(nomem, nostack, preserves_flags)
        );
    }
    super::el1_stack_core::Layout::checked(start, end, boot_start, boot_end)
}

/// Exact linked bounds for one core's EL1 stack. Fields remain private so the
/// architecture adapter is the only source of stack identity.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct El1StackBoundsV1 {
    bottom: u64,
    top: u64,
}

#[allow(dead_code)]
impl El1StackBoundsV1 {
    pub(crate) const fn contains(&self, sp: u64) -> bool {
        sp >= self.bottom && sp < self.top
    }
}

/// Return the BSP boot stack or the exact statically-owned secondary stack.
#[allow(dead_code)]
pub(crate) fn el1_stack_bounds_for_core(core: usize) -> Option<El1StackBoundsV1> {
    if core >= SMP_MAX_CORES {
        return None;
    }
    let (bottom, top) = el1_stack_layout().normal_bounds(core)?;
    if bottom == 0 || bottom & 0xF != 0 || top & 0xF != 0 || bottom >= top {
        return None;
    }
    Some(El1StackBoundsV1 { bottom, top })
}
use super::secondary_dispatch_core::{
    ACCEPTED, ParkedSecondary, RetirementParkedCore, SecondaryLaunch,
};
static SECONDARY_BOOT_STATE: [SecondaryLaunch; SMP_MAX_CORES] =
    [const { SecondaryLaunch::new() }; SMP_MAX_CORES];
static SECONDARY_PARKED: [ParkedSecondary; SMP_MAX_CORES] =
    [const { ParkedSecondary::new() }; SMP_MAX_CORES];
static RETIREMENT_PARKED: [RetirementParkedCore; SMP_MAX_CORES] =
    [const { RetirementParkedCore::new() }; SMP_MAX_CORES];
static SCHEDULER_DISPATCH_READY: AtomicBool = AtomicBool::new(false);

fn init_cap_secret_fallback_seed() {
    // x86_64 の fallback entropy と同様に、tick/mpidr/各種ポインタを混合して seed を構成する。
    let tick = crate::arch::aarch64::tick_count();
    let mpidr = crate::arch::aarch64::cpu::current_mpidr();
    let dtb = unsafe { boot_dtb_phys() };
    let bootinfo_ptr = BOOTINFO_UVA;
    let entry_ptr = kernel_main_inner as *const () as usize as u64;
    let sp: u64 = unsafe {
        let x: u64;
        asm!(
            "mov {}, sp",
            lateout(reg) x,
            options(nomem, nostack, preserves_flags)
        );
        x
    };
    let mix = tick
        ^ mpidr.rotate_left(13)
        ^ dtb.rotate_left(29)
        ^ bootinfo_ptr
        ^ entry_ptr
        ^ sp
        ^ 0xA5A5_5A5A_F00D_CAFEu64;
    let rot = (tick & 63) as u32;
    let mut seed = [0u8; 32];
    seed[0..8].copy_from_slice(&tick.to_le_bytes());
    seed[8..16].copy_from_slice(&mpidr.to_le_bytes());
    seed[16..24].copy_from_slice(&(dtb ^ bootinfo_ptr ^ entry_ptr).to_le_bytes());
    seed[24..32].copy_from_slice(&mix.rotate_left(rot).to_le_bytes());
    crate::cap::init_secret(&seed);
}

struct KernelAllocator;

unsafe impl GlobalAlloc for KernelAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        HEAP_ALLOCATOR
            .lock()
            .allocate(layout, fresh_heap_extent)
            .map_or(core::ptr::null_mut(), NonNull::as_ptr)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe {
            HEAP_ALLOCATOR
                .lock()
                .deallocate(NonNull::new_unchecked(ptr), layout.align())
        }
    }
}

#[global_allocator]
static ALLOCATOR: KernelAllocator = KernelAllocator;

type BootCapToken = abi::capability::CapToken;

global_asm!(
    r#".section .text._start, "ax""#,
    ".global _start",
    "_start:",
    "mov  x4, x0",
    "mov  x5, x1",
    // Kernel-only fatal-stack binding. Unknown/uninitialized tokens cannot
    // select any core's emergency storage. No user-controlled register is used.
    "mrs  x8, mpidr_el1",
    "and  x9, x8, #0xffffff",
    "ubfx x8, x8, #32, #8",
    "orr  x8, x9, x8, lsl #24",
    "lsl  x8, x8, #8",
    "movz x9, #0x4b47, lsl #48",
    "orr  x8, x8, x9",
    "msr  tpidr_el1, x8",
    "adrp x0, {stack}",
    "add  x0, x0, :lo12:{stack}",
    "mov  sp, x0",
    // Snapshot boot DTB before clearing BSS; DTB may overlap kernel .bss range.
    "adrp x8, {dtb_snapshot_size}",
    "add  x8, x8, :lo12:{dtb_snapshot_size}",
    "str  wzr, [x8]",
    "adrp x9, {dtb_snapshot_src}",
    "add  x9, x9, :lo12:{dtb_snapshot_src}",
    "str  xzr, [x9]",
    "adrp x15, {dtb_snapshot_alt_size}",
    "add  x15, x15, :lo12:{dtb_snapshot_alt_size}",
    "str  wzr, [x15]",
    "adrp x16, {dtb_snapshot_alt_src}",
    "add  x16, x16, :lo12:{dtb_snapshot_alt_src}",
    "str  xzr, [x16]",
    "cbz  x4, 5f",
    "ldr  w17, [x4]",
    "rev  w17, w17",
    "movz w18, #0xfeed",
    "movk w18, #0xd00d, lsl #16",
    "cmp  w17, w18",
    "b.ne 5f",
    "ldr  w6, [x4, #4]",
    "rev  w6, w6",
    "cmp  w6, #40",
    "b.lo 5f",
    "cbz  w6, 5f",
    "adrp x14, {dtb_snapshot_limit}",
    "add  x14, x14, :lo12:{dtb_snapshot_limit}",
    "ldr  w7, [x14]",
    "cmp  w6, w7",
    "csel w6, w6, w7, ls",
    "str  x4, [x9]",
    "str  w6, [x8]",
    "adrp x10, {dtb_snapshot_buf}",
    "add  x10, x10, :lo12:{dtb_snapshot_buf}",
    "mov  x11, x4",
    "mov  x12, x6",
    "4:",
    "cbz  x12, 5f",
    "ldrb w13, [x11], #1",
    "strb w13, [x10], #1",
    "subs x12, x12, #1",
    "b.ne 4b",
    "5:",
    "cbz  x5, 3f",
    "cmp  x5, x4",
    "beq 3f",
    "ldr  w17, [x5]",
    "rev  w17, w17",
    "movz w18, #0xfeed",
    "movk w18, #0xd00d, lsl #16",
    "cmp  w17, w18",
    "b.ne 3f",
    "ldr  w6, [x5, #4]",
    "rev  w6, w6",
    "cmp  w6, #40",
    "b.lo 3f",
    "cbz  w6, 3f",
    "adrp x14, {dtb_snapshot_limit}",
    "add  x14, x14, :lo12:{dtb_snapshot_limit}",
    "ldr  w7, [x14]",
    "cmp  w6, w7",
    "csel w6, w6, w7, ls",
    "str  x5, [x16]",
    "str  w6, [x15]",
    "adrp x10, {dtb_snapshot_alt_buf}",
    "add  x10, x10, :lo12:{dtb_snapshot_alt_buf}",
    "mov  x11, x5",
    "mov  x12, x6",
    "6:",
    "cbz  x12, 3f",
    "ldrb w13, [x11], #1",
    "strb w13, [x10], #1",
    "subs x12, x12, #1",
    "b.ne 6b",
    "3:",
    "adrp x1, {bss_start}",
    "add  x1, x1, :lo12:{bss_start}",
    "adrp x2, {bss_end}",
    "add  x2, x2, :lo12:{bss_end}",
    "1:",
    "cmp  x1, x2",
    "b.hs 2f",
    "strb wzr, [x1], #1",
    "b 1b",
    "2:",
    "adrp x3, {dtb_ptr}",
    "add  x3, x3, :lo12:{dtb_ptr}",
    "str  x4, [x3]",
    "adrp x6, {dtb_ptr_alt}",
    "add  x6, x6, :lo12:{dtb_ptr_alt}",
    "str  x5, [x6]",
    "bl {entry}",
    "b .",
    bss_start = sym __bss_start,
    bss_end = sym __bss_end,
    stack = sym __boot_stack_end,
    dtb_ptr = sym BOOT_DTB_PHYS_RAW,
    dtb_ptr_alt = sym BOOT_DTB_PHYS_ALT_RAW,
    dtb_snapshot_buf = sym BOOT_DTB_SNAPSHOT_BUF,
    dtb_snapshot_size = sym BOOT_DTB_SNAPSHOT_SIZE_RAW,
    dtb_snapshot_src = sym BOOT_DTB_SNAPSHOT_SRC_RAW,
    dtb_snapshot_alt_buf = sym BOOT_DTB_SNAPSHOT_ALT_BUF,
    dtb_snapshot_alt_size = sym BOOT_DTB_SNAPSHOT_ALT_SIZE_RAW,
    dtb_snapshot_alt_src = sym BOOT_DTB_SNAPSHOT_ALT_SRC_RAW,
    dtb_snapshot_limit = sym BOOT_DTB_SNAPSHOT_LIMIT_RAW,
    entry = sym crate::kernel_entry,
);

global_asm!(
    r#".section .text._start, "ax""#,
    ".global __aarch64_secondary_entry",
    "__aarch64_secondary_entry:",
    "mov x19, x0",
    "cbz x19, 9f",
    "cmp x19, #{el1_cores}",
    "b.hs 9f",
    "mrs x8, mpidr_el1",
    "and x9, x8, #0xffffff",
    "ubfx x8, x8, #32, #8",
    "orr x8, x9, x8, lsl #24",
    "lsl x8, x8, #8",
    "orr x8, x8, x19",
    "movz x9, #0x4b47, lsl #48",
    "orr x8, x8, x9",
    "msr tpidr_el1, x8",
    "adrp x20, {boot_ctx}",
    "add x20, x20, :lo12:{boot_ctx}",
    "add x20, x20, x19, lsl #4",
    "ldr x1, [x20]",
    "mov sp, x1",
    "mov x0, x19",
    "bl {secondary_main}",
    "9:",
    "msr daifset, #0xf",
    "wfi",
    "b 9b",
    boot_ctx = sym SECONDARY_BOOT_CTX,
    secondary_main = sym aarch64_secondary_main,
    el1_cores = const super::el1_stack_core::CORES,
);

// ---- Embedded user programs (built by xtask before kernel build) ----

#[cfg(debug_assertions)]
static HELLO_ELF: &[u8] = {
    #[cfg(all(
        feature = "include-displayos",
        any(target_os = "none", target_os = "unknown")
    ))]
    {
        include_bytes!(env!("KAGIROI_EMBED_HELLO_PATH"))
    }
    #[cfg(not(all(
        feature = "include-displayos",
        any(target_os = "none", target_os = "unknown")
    )))]
    {
        b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00"
    }
};

#[cfg(not(debug_assertions))]
static HELLO_ELF: &[u8] = {
    #[cfg(all(
        feature = "include-displayos",
        any(target_os = "none", target_os = "unknown")
    ))]
    {
        include_bytes!(env!("KAGIROI_EMBED_HELLO_PATH"))
    }
    #[cfg(not(all(
        feature = "include-displayos",
        any(target_os = "none", target_os = "unknown")
    )))]
    {
        b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00"
    }
};

#[cfg(debug_assertions)]
static DISPLAYOS_ELF: &[u8] = {
    #[cfg(all(
        feature = "include-displayos",
        any(target_os = "none", target_os = "unknown")
    ))]
    {
        include_bytes!(env!("KAGIROI_EMBED_DISPLAYOS_PATH"))
    }
    #[cfg(not(all(
        feature = "include-displayos",
        any(target_os = "none", target_os = "unknown")
    )))]
    {
        b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00"
    }
};

#[cfg(debug_assertions)]
static ORCHESTRATOROS_ELF: &[u8] = {
    #[cfg(all(
        feature = "include-displayos",
        any(target_os = "none", target_os = "unknown")
    ))]
    {
        include_bytes!(env!("KAGIROI_EMBED_ORCHESTRATOROS_PATH"))
    }
    #[cfg(not(all(
        feature = "include-displayos",
        any(target_os = "none", target_os = "unknown")
    )))]
    {
        b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00"
    }
};

#[cfg(not(debug_assertions))]
static DISPLAYOS_ELF: &[u8] = {
    #[cfg(all(
        feature = "include-displayos",
        any(target_os = "none", target_os = "unknown")
    ))]
    {
        include_bytes!(env!("KAGIROI_EMBED_DISPLAYOS_PATH"))
    }
    #[cfg(not(all(
        feature = "include-displayos",
        any(target_os = "none", target_os = "unknown")
    )))]
    {
        b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00"
    }
};

#[cfg(not(debug_assertions))]
static ORCHESTRATOROS_ELF: &[u8] = {
    #[cfg(all(
        feature = "include-displayos",
        any(target_os = "none", target_os = "unknown")
    ))]
    {
        include_bytes!(env!("KAGIROI_EMBED_ORCHESTRATOROS_PATH"))
    }
    #[cfg(not(all(
        feature = "include-displayos",
        any(target_os = "none", target_os = "unknown")
    )))]
    {
        b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00"
    }
};

#[cfg(all(
    feature = "include-linux-compat",
    any(target_os = "none", target_os = "unknown")
))]
static LINUX_COMPAT_GUEST_ELF: &[u8] =
    include_bytes!(env!("KAGIROI_EMBED_LINUX_COMPAT_GUEST_PATH"));

#[cfg(not(all(
    feature = "include-linux-compat",
    any(target_os = "none", target_os = "unknown")
)))]
static LINUX_COMPAT_GUEST_ELF: &[u8] = b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00";

/// One of the programs above. Newer code for a running Kernel is built with
/// stand-ins for them (`build.rs`). The compiler must not conclude from one
/// that the start ends early: it would take what the start sets for constant.
#[inline(always)]
fn embedded(elf: &'static [u8]) -> &'static [u8] {
    if cfg!(feature = "aarch64-live-kernel") {
        core::hint::black_box(elf)
    } else {
        elf
    }
}

// ---- Minimal ELF64 loader (2MiB-block mapping) ----

const PT_LOAD: u32 = 1;

#[repr(C)]
#[derive(Copy, Clone)]
struct Elf64Ehdr {
    e_ident: [u8; 16],
    e_type: u16,
    e_machine: u16,
    e_version: u32,
    e_entry: u64,
    e_phoff: u64,
    e_shoff: u64,
    e_flags: u32,
    e_ehsize: u16,
    e_phentsize: u16,
    e_phnum: u16,
    e_shentsize: u16,
    e_shnum: u16,
    e_shstrndx: u16,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct Elf64Phdr {
    p_type: u32,
    p_flags: u32,
    p_offset: u64,
    p_vaddr: u64,
    p_paddr: u64,
    p_filesz: u64,
    p_memsz: u64,
    p_align: u64,
}

const BLOCK_2M: u64 = 0x20_0000;
const DRAM_BASE: u64 = 0x4000_0000;
/// QEMU virt の RAM 容量（MiB）。QEMU の `-m` と一致させる必要がある（RAM 外を読むと同期外部アボートで停止する）。
/// 既定は 2048。初期マップを小さくするときはビルド時に KAGIROI_AARCH64_RAM_MIB を指定する。
/// 初期マップは 2 GiB まで。固定 QEMU の起動 DTB が宣言した追加 RAM は、
/// ページテーブルを用意した後でユーザーページの割当てに加える。
const AARCH64_RAM_MIB: u32 = match option_env!("KAGIROI_AARCH64_RAM_MIB") {
    Some(raw) => parse_env_u32(Some(raw), 0),
    None => 2048,
};
const _: () = assert!(
    AARCH64_RAM_MIB >= 256 && AARCH64_RAM_MIB <= 2048 && AARCH64_RAM_MIB % 2 == 0,
    "KAGIROI_AARCH64_RAM_MIB must be an even value in 256..=2048"
);
pub(crate) const PHYS_LIMIT: u64 = DRAM_BASE + (AARCH64_RAM_MIB as u64) * 1024 * 1024; // RAM window 0x4000_0000..PHYS_LIMIT
const PHYS_ALLOC_LIMIT: u64 = PHYS_LIMIT;
static EXTRA_RAM: super::virt_ram::ExtraRamBank = super::virt_ram::ExtraRamBank::new();

pub(crate) fn physical_alloc_end() -> u64 {
    EXTRA_RAM.ram_end(PHYS_LIMIT)
}

/// Keep the lower bank available for boot and DMA. The ordinary user-page ledger
/// owns the returned extents in either bank and recycles freed pages as usual.
pub(crate) fn alloc_user_phys_range(size: u64) -> u64 {
    // The last of the RAM is the Kernel's: without it a program that finds no
    // page could not even be ended.
    if unallocated_user_extent_bytes() < size {
        return 0;
    }
    EXTRA_RAM
        .allocate(size)
        .unwrap_or_else(|| unsafe { alloc_phys_range(size) })
}
/// Sample the untouched user-frame banks without advancing either allocator.
/// What is kept for the heap does not count.
pub(crate) fn unallocated_user_extent_bytes() -> u64 {
    let cursor = NEXT_PHYS.load(Ordering::Acquire);
    super::virt_ram::available_low_bytes(cursor, PHYS_ALLOC_LIMIT)
        .saturating_add(EXTRA_RAM.available_bytes())
        .saturating_sub(super::virt_ram::heap_floor(physical_alloc_end()))
}

const DEV_HOTLOAD_PHYS_BASE: u64 = abi::dev_hotload::DEV_HOTLOAD_AARCH64_PHYS_BASE;
const DEV_HOTLOAD_PHYS_END: u64 = abi::dev_hotload::DEV_HOTLOAD_AARCH64_PHYS_END;
const KERNEL_PHYS_OFFSET: u64 = 0xffff_8000_0000_0000;

#[inline(always)]
const fn align_down(v: u64, a: u64) -> u64 {
    debug_assert!(a.is_power_of_two());
    v & !(a - 1)
}

#[inline(always)]
const fn align_up(v: u64, a: u64) -> u64 {
    debug_assert!(a.is_power_of_two());
    (v + (a - 1)) & !(a - 1)
}

static NEXT_PHYS: AtomicU64 = AtomicU64::new(0);

#[inline(always)]
fn skip_dev_hotload_capsule_region(phys: u64) -> u64 {
    if (DEV_HOTLOAD_PHYS_BASE..DEV_HOTLOAD_PHYS_END).contains(&phys) {
        DEV_HOTLOAD_PHYS_END
    } else {
        phys
    }
}

#[inline(always)]
fn overlaps_dev_hotload_capsule_region(base: u64, end: u64) -> bool {
    base < DEV_HOTLOAD_PHYS_END && end > DEV_HOTLOAD_PHYS_BASE
}

unsafe fn init_phys_alloc() {
    unsafe {
        let current = NEXT_PHYS.load(Ordering::Relaxed);
        // NEXT_PHYS==PHYS_ALLOC_LIMIT is a valid exhausted state; do not rewind.
        if (DRAM_BASE..=PHYS_ALLOC_LIMIT).contains(&current) {
            return;
        }
        let prev = current;
        if prev != 0 {
            NEXT_PHYS.store(PHYS_ALLOC_LIMIT, Ordering::Relaxed);
            crate::serial_println!(
                "[PHYS_ALLOC][CURSOR_INVALID] prev=0x{:x} clamped=0x{:x}",
                prev,
                PHYS_ALLOC_LIMIT
            );
            return;
        }
        let end = &__kernel_image_end as *const u8 as u64;
        let reserved = end.saturating_add(crate::arch::aarch64::SPEC_HASH_LOADER_RESERVE);
        let mut next = align_up(reserved, BLOCK_2M);
        if next < DRAM_BASE {
            next = DRAM_BASE;
        }
        next = skip_dev_hotload_capsule_region(next);
        if next > PHYS_ALLOC_LIMIT {
            NEXT_PHYS.store(PHYS_ALLOC_LIMIT, Ordering::Relaxed);
            crate::serial_println!(
                "[INIT][ERROR] phys alloc init out of range prev=0x{:x} end=0x{:x} next=0x{:x}",
                prev,
                end,
                next
            );
            crate::serial_println!(
                "[PHYS_ALLOC][CURSOR_INVALID] prev=0x{:x} clamped=0x{:x}",
                prev,
                PHYS_ALLOC_LIMIT
            );
            return;
        }
        NEXT_PHYS.store(next, Ordering::Relaxed);
        crate::serial_println!(
            "[PHYS_ALLOC][INIT] prev=0x{:x} next=0x{:x} end=0x{:x} limit=0x{:x} reserved=0x{:x}..0x{:x}",
            prev,
            next,
            end,
            PHYS_ALLOC_LIMIT,
            DEV_HOTLOAD_PHYS_BASE,
            DEV_HOTLOAD_PHYS_END
        );
    }
}

pub(crate) unsafe fn alloc_phys_range(size: u64) -> u64 {
    unsafe {
        init_phys_alloc();
        let span = align_up(size, BLOCK_2M);
        if span == 0 {
            let cursor = align_up(NEXT_PHYS.load(Ordering::Relaxed), BLOCK_2M);
            return skip_dev_hotload_capsule_region(cursor);
        }
        loop {
            let cursor = NEXT_PHYS.load(Ordering::Relaxed);
            if !(DRAM_BASE..=PHYS_ALLOC_LIMIT).contains(&cursor) {
                init_phys_alloc();
                continue;
            }
            let aligned_base = align_up(cursor, BLOCK_2M);
            let base = skip_dev_hotload_capsule_region(aligned_base);
            let skipped_reserved_base = base != aligned_base;
            let Some(end) = base.checked_add(span) else {
                crate::serial_println!(
                    "[PHYS_ALLOC][OOM] req=0x{:x} base=0x{:x} next=0x{:x} limit=0x{:x} reason=overflow",
                    size,
                    base,
                    cursor,
                    PHYS_ALLOC_LIMIT
                );
                return 0;
            };
            if overlaps_dev_hotload_capsule_region(base, end) {
                let next = DEV_HOTLOAD_PHYS_END;
                if NEXT_PHYS
                    .compare_exchange(cursor, next, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
                {
                    crate::serial_println!(
                        "[PHYS_ALLOC][SKIP] req=0x{:x} base=0x{:x} end=0x{:x} reserved=0x{:x}..0x{:x} next=0x{:x}",
                        size,
                        base,
                        end,
                        DEV_HOTLOAD_PHYS_BASE,
                        DEV_HOTLOAD_PHYS_END,
                        next
                    );
                }
                continue;
            }
            if end > PHYS_ALLOC_LIMIT {
                crate::serial_println!(
                    "[PHYS_ALLOC][OOM] req=0x{:x} base=0x{:x} end=0x{:x} next=0x{:x} limit=0x{:x}",
                    size,
                    base,
                    end,
                    cursor,
                    PHYS_ALLOC_LIMIT
                );
                return 0;
            }
            if NEXT_PHYS
                .compare_exchange(cursor, end, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                if skipped_reserved_base {
                    crate::serial_println!(
                        "[PHYS_ALLOC][SKIP] req=0x{:x} base=0x{:x} reserved=0x{:x}..0x{:x} next=0x{:x}",
                        size,
                        aligned_base,
                        DEV_HOTLOAD_PHYS_BASE,
                        DEV_HOTLOAD_PHYS_END,
                        base
                    );
                }
                return base;
            }
        }
    }
}

unsafe fn init_heap() {
    unsafe {
        let (heap_phys, heap_bytes) = EXTRA_RAM
            .reserve_boot_heap(HEAP_SIZE)
            .unwrap_or_else(|| (alloc_phys_range(HEAP_SIZE as u64), HEAP_SIZE));
        if heap_phys == 0 {
            crate::serial_println!("[PHYS_ALLOC][OOM] heap_init req=0x{:x}", heap_bytes);
            panic!("kernel heap physical allocation failed");
        }
        // The boot allocator permanently reserves this disjoint physical extent.
        assert!(
            HEAP_ALLOCATOR
                .lock()
                .add(NonNull::new(heap_phys as *mut u8).unwrap(), heap_bytes),
            "boot heap too small"
        );
        let _ = writeln!(
            UartWriter,
            "[INIT] heap init base=0x{:x} size=0x{:x}",
            heap_phys, heap_bytes
        );
    }
}

unsafe fn setup_bootinfo(owner_pid: u32, phys: u64) -> usize {
    unsafe {
        // NOTE: DisplayOS は BootInfo を固定UVA(BOOTINFO_UVA) から読む設計。
        // bring-up では最小構成 (cap_count=0, virtio=0, fb=0) を提供する。
        let bootinfo_uva = crate::arch::aarch64::phys_to_virt(phys) as u64;

        // virtio bring-up 用の RAM cap プール（DisplayOS framebuffer + vring を含む）
        let ram_pool_phys = alloc_phys_range(RAM_POOL_BYTES);
        if ram_pool_phys == 0 {
            crate::serial_println!("[PHYS_ALLOC][OOM] ram_pool req=0x{:x}", RAM_POOL_BYTES);
            panic!("ram pool physical allocation failed");
        }
        let ram_pool_len = usize::try_from(RAM_POOL_BYTES)
            .expect("aarch64 RAM pool length exceeds addressable usize");
        let ram_pool_range =
            crate::memory::arch::checked_physical_pfn_range_v2(ram_pool_phys, ram_pool_len)
                .expect("aarch64 RAM pool is outside the exact ResId PFN domain");
        assert_eq!(
            ram_pool_range.page_count(),
            u32::try_from(RAM_CAP_PAGES).expect("RAM capability page count exceeds u32")
        );
        let ram_pool_pfn = ram_pool_range.base_pfn();
        let ram_pool_res_at = |offset: usize| {
            let offset = u32::try_from(offset).expect("RAM capability offset exceeds u32");
            let pfn = ram_pool_range
                .pfn_at(offset)
                .expect("RAM capability offset escapes exact pool");
            crate::memory::arch::checked_pfn_res_v2(pfn)
                .expect("RAM capability PFN is not exactly representable")
        };
        draw_aarch64_boot_progress_panel(ram_pool_phys, Aarch64BootProgressStage::RamPool);

        const VIRTIO_MMIO_BASE: u64 = 0x0A00_0000; // QEMU virt virtio-mmio slot0
        const VIRTIO_MMIO_CAP_PAGES: usize = 4;
        const VIRTIO_MMIO_IRQ0: u32 = 48; // QEMU virt: bus.0
        const VIRTIO_MMIO_IRQ1: u32 = 49; // QEMU virt: bus.1
        const RIGHTS_R: u32 = abi::capability::Rights::R.bits();
        const RIGHTS_W: u32 = abi::capability::Rights::W.bits();
        const RIGHTS_X: u32 = abi::capability::Rights::X.bits();
        const RIGHTS_M: u32 = abi::capability::Rights::M.bits();
        const RIGHTS_S: u32 = abi::capability::Rights::S.bits();
        const RIGHTS_D: u32 = abi::capability::Rights::D.bits();

        let irq_cap_start = RAM_CAP_PAGES + VIRTIO_MMIO_CAP_PAGES + 4;
        let (irq_firmware, mut irq_entries, irq_error) =
            match crate::arch::aarch64::pci::firmware_irq_entries() {
                Ok((digest, entries)) => (digest, entries, None),
                Err(error) => (
                    abi::proof::Digest256::zero(),
                    heapless::Vec::new(),
                    Some(error),
                ),
            };
        let irq_status =
            crate::arch::aarch64::pci::firmware_irq_status(owner_pid, irq_entries.len(), irq_error);
        assert!(irq_status.valid(), "typed IRQ discovery outcome");
        let mut pci_irq_caps: heapless::Vec<BootCapToken, 128> = heapless::Vec::new();
        for entry in irq_entries.iter_mut() {
            let res = crate::cap::resid::checked_res_id_v2(1, u64::from(entry.intid))
                .expect("checked actual SPI");
            let cap = match pci_irq_caps.iter().find(|c| c.res_id == res.0) {
                Some(cap) => *cap,
                None => {
                    crate::RES_TABLE
                        .claim(res, owner_pid)
                        .expect("actual PCI IRQ claim");
                    let cap = BootCapToken {
                        res_id: res.0,
                        rights: abi::pci_irq::RIGHTS,
                        mac: crate::cap::make_mac(res.0, abi::pci_irq::RIGHTS),
                    };
                    pci_irq_caps
                        .push(cap)
                        .expect("bounded actual IRQ inventory");
                    cap
                }
            };
            entry.capability = abi::capability::CapToken {
                res_id: cap.res_id,
                rights: cap.rights,
                mac: cap.mac,
            };
        }
        let cap_count = (irq_cap_start + pci_irq_caps.len()) as u32;
        let irq_header = if irq_entries.is_empty() {
            None
        } else {
            Some(
                abi::pci_irq::Header::new(owner_pid, owner_pid, 1, irq_firmware, &irq_entries)
                    .expect("actual canonical IRQ grants"),
            )
        };

        let dma_total_pages = DISPLAY_DMA_POOL_PAGES
            + DISPLAY_SURFACE_POOL_PAGES
            + STORAGE_DMA_PAGES
            + NETWORK_DMA_PAGES;
        let dma_base_idx = RAM_CAP_PAGES.saturating_sub(dma_total_pages);
        let display_dma_base_idx = dma_base_idx;
        let display_dma_end_idx = display_dma_base_idx.saturating_add(DISPLAY_DMA_POOL_PAGES);
        let surface_dma_base_idx = display_dma_end_idx;
        let surface_dma_end_idx = surface_dma_base_idx.saturating_add(DISPLAY_SURFACE_POOL_PAGES);
        let storage_dma_base_idx = surface_dma_end_idx;
        let storage_dma_end_idx = storage_dma_base_idx.saturating_add(STORAGE_DMA_PAGES);
        let network_dma_base_idx = storage_dma_end_idx;
        let network_dma_end_idx = network_dma_base_idx.saturating_add(NETWORK_DMA_PAGES);
        let xchan_v1_end_idx = dma_base_idx;
        let xchan_v1_base_idx = xchan_v1_end_idx.saturating_sub(NET_XCHAN_V1_PAGES);
        let ipc_base_idx = xchan_v1_base_idx.saturating_sub(IPC_QUEUE_PAGES);
        let ipc_end_idx = ipc_base_idx.saturating_add(IPC_QUEUE_PAGES);
        let telemetry_base_idx = FB_PAGES;
        let telemetry_end_idx = telemetry_base_idx.saturating_add(TELEMETRY_RING_PAGES);
        let log_ring_base_idx = telemetry_end_idx;
        let log_ring_end_idx = log_ring_base_idx.saturating_add(LOG_RING_PAGES);
        let spawn_req_base_idx = log_ring_end_idx;
        let spawn_req_end_idx = spawn_req_base_idx.saturating_add(SPAWN_RING_PAGES);
        let spawn_resp_base_idx = spawn_req_end_idx;
        let spawn_resp_end_idx = spawn_resp_base_idx.saturating_add(SPAWN_RING_PAGES);
        let dma_ready = dma_base_idx >= FB_PAGES && network_dma_end_idx <= RAM_CAP_PAGES;
        let xchan_v1_ready = xchan_v1_base_idx >= FB_PAGES && xchan_v1_end_idx <= dma_base_idx;
        let ipc_ready = ipc_base_idx >= FB_PAGES && ipc_end_idx <= xchan_v1_base_idx;
        let telemetry_ready = telemetry_end_idx <= RAM_CAP_PAGES;
        let log_ring_ready = log_ring_end_idx <= RAM_CAP_PAGES;
        let spawn_ring_ready =
            spawn_resp_end_idx <= ipc_base_idx && spawn_resp_end_idx <= RAM_CAP_PAGES;
        draw_aarch64_boot_progress_panel(ram_pool_phys, Aarch64BootProgressStage::CapabilityLayout);
        if xchan_v1_ready {
            let base_pfn = ram_pool_pfn
                .checked_add(
                    u32::try_from(xchan_v1_base_idx).expect("XChan base offset exceeds u32"),
                )
                .expect("XChan base PFN overflow");
            let end_pfn = ram_pool_pfn
                .checked_add(u32::try_from(xchan_v1_end_idx).expect("XChan end offset exceeds u32"))
                .expect("XChan end PFN overflow");
            crate::arch::aarch64::paging::set_xchan_v1_range(base_pfn, end_pfn);
        }

        // QEMU virt は RAM が 0x4000_0000.. に載るため、上限アドレス(+1)相当を入れておく。
        // (user 側の mem_page_limit が PFN と直接比較するための bring-up 互換)
        let mem_bytes_total = physical_alloc_end();
        let total_frames = mem_bytes_total / 4096;
        crate::memory::reclaim::set_total_frames(total_frames);
        crate::arch::aarch64::paging::set_userhi12_total_frames(total_frames);
        let (display_dma_offset, surface_dma_offset, storage_dma_offset, network_dma_offset) =
            if dma_ready {
                (
                    display_dma_base_idx as u32,
                    surface_dma_base_idx as u32,
                    storage_dma_base_idx as u32,
                    network_dma_base_idx as u32,
                )
            } else {
                (0, 0, 0, 0)
            };
        let (telemetry_cap_offset, telemetry_cap_count) = if telemetry_ready {
            (telemetry_base_idx as u32, TELEMETRY_RING_PAGES as u32)
        } else {
            (0, 0)
        };
        let (log_ring_cap_offset, log_ring_cap_count) = if log_ring_ready {
            (log_ring_base_idx as u32, LOG_RING_PAGES as u32)
        } else {
            (0, 0)
        };
        let (
            spawn_req_cap_offset,
            spawn_req_cap_count,
            spawn_resp_cap_offset,
            spawn_resp_cap_count,
        ) = if spawn_ring_ready {
            (
                spawn_req_base_idx as u32,
                SPAWN_RING_PAGES as u32,
                spawn_resp_base_idx as u32,
                SPAWN_RING_PAGES as u32,
            )
        } else {
            (0, 0, 0, 0)
        };

        let feature_bits = crate::proc::bootinfo_seal::published_abi_feature_words(
            abi::version::EXO_ABI_ARCH_AARCH64,
        );
        let header_len = (core::mem::size_of::<ExoAbiHeaderV1>()
            + feature_bits.len() * core::mem::size_of::<u64>()) as u16;
        let cap_entry_size = core::mem::size_of::<BootCapToken>();
        let cap_payload_len = cap_count as usize * cap_entry_size;
        let pci_irq_payload_len = core::mem::size_of::<abi::pci_irq::Header>()
            + irq_entries.len() * core::mem::size_of::<abi::pci_irq::Entry>();
        let pci_irq_status_len = core::mem::size_of_val(&irq_status);
        let mem_payload_len = core::mem::size_of::<u64>();
        let virtio_payload_len = core::mem::size_of::<abi::virtio::BootVirtioHeader>();
        let virtio_header_struct = abi::virtio::BootVirtioHeader {
            total_length: u32::try_from(virtio_payload_len)
                .expect("BootVirtio header length exceeds its ABI field"),
            device_count: 0,
            config_count: 0,
        };
        let fb_payload_len = core::mem::size_of::<BootFbInfo>();
        let range_payload_len = core::mem::size_of::<BootCapRangeV1>();
        let dma_grant_entry_count = if dma_ready { 5usize } else { 1usize };
        let dma_grant_payload_len = core::mem::size_of::<BootDmaPoolGrantsHeaderV1>()
            + dma_grant_entry_count * core::mem::size_of::<BootDmaPoolGrantV1>();
        let spawn_ring_payload_len = core::mem::size_of::<BootSpawnRingCapsV1>();
        let acpi_rsdp_payload_len = core::mem::size_of::<BootAcpiRsdpV1>();
        let dtb_payload_len = core::mem::size_of::<BootDtbV1>();
        // aarch64 virt は現在 FDT 経由のため ACPI RSDP は未供給。
        let acpi_rsdp_phys: Option<u64> = None;
        let dtb_phys = boot_dtb_phys();
        let dtb_size = BOOT_DTB_SIZE_RAW.load(Ordering::Acquire);
        let has_dtb = dtb_phys != 0 && dtb_size != 0;
        let record_total_len = |payload_len: usize| -> usize {
            abi::bootinfo::align_up(
                core::mem::size_of::<BootRecordHeader>() + payload_len,
                BOOTINFO_ALIGN,
            )
        };
        let mut total_size = header_len as usize;
        total_size += record_total_len(cap_payload_len);
        total_size += record_total_len(mem_payload_len);
        total_size += record_total_len(virtio_payload_len);
        total_size += record_total_len(fb_payload_len);
        total_size += record_total_len(dma_grant_payload_len);
        if irq_header.is_some() {
            total_size += record_total_len(pci_irq_payload_len);
        }
        total_size += record_total_len(pci_irq_status_len);
        if telemetry_cap_count > 0 {
            total_size += record_total_len(range_payload_len);
        }
        if log_ring_cap_count > 0 {
            total_size += record_total_len(range_payload_len);
        }
        if spawn_req_cap_count > 0 && spawn_resp_cap_count > 0 {
            total_size += record_total_len(spawn_ring_payload_len);
        }
        if acpi_rsdp_phys.is_some() {
            total_size += record_total_len(acpi_rsdp_payload_len);
        }
        if has_dtb {
            total_size += record_total_len(dtb_payload_len);
        }
        total_size += record_total_len(0);
        if total_size as u64 > BLOCK_2M {
            panic!("bootinfo TLV exceeds its exact 2MiB physical allocation");
        }
        let clear_bytes = abi::bootinfo::align_up(total_size, 4096) as usize;
        write_bytes(bootinfo_uva as *mut u8, 0, clear_bytes);

        let header = ExoAbiHeaderV1 {
            magic: abi::version::EXO_ABI_MAGIC,
            abi_major: abi::version::EXO_ABI_MAJOR,
            abi_minor: abi::version::EXO_ABI_MINOR,
            header_len,
            arch_id: abi::version::EXO_ABI_ARCH_AARCH64,
            endian: abi::version::EXO_ABI_ENDIAN_LE,
            ptr_width: abi::version::EXO_ABI_PTR_WIDTH_64,
            callconv: abi::version::EXO_ABI_CALLCONV_AAPCS64,
            feature_bits_len: feature_bits.len() as u16,
            reserved0: 0,
            bootinfo_len: total_size as u32,
        };
        let header_bytes = core::slice::from_raw_parts(
            (&header as *const ExoAbiHeaderV1).cast::<u8>(),
            core::mem::size_of::<ExoAbiHeaderV1>(),
        );
        copy_nonoverlapping(
            header_bytes.as_ptr(),
            bootinfo_uva as *mut u8,
            header_bytes.len(),
        );
        let feature_bytes = core::slice::from_raw_parts(
            feature_bits.as_ptr() as *const u8,
            feature_bits.len() * core::mem::size_of::<u64>(),
        );
        copy_nonoverlapping(
            feature_bytes.as_ptr(),
            (bootinfo_uva + core::mem::size_of::<ExoAbiHeaderV1>() as u64) as *mut u8,
            feature_bytes.len(),
        );
        draw_aarch64_boot_progress_panel(ram_pool_phys, Aarch64BootProgressStage::BootInfoRecords);

        let mut record_cursor = bootinfo_uva + header_len as u64;
        let mut write_record_header = |record_type: u16, version: u16, payload_len: usize| -> u64 {
            let header = BootRecordHeader {
                record_type,
                version,
                len: payload_len as u32,
            };
            let header_bytes = core::slice::from_raw_parts(
                (&header as *const BootRecordHeader).cast::<u8>(),
                core::mem::size_of::<BootRecordHeader>(),
            );
            copy_nonoverlapping(
                header_bytes.as_ptr(),
                record_cursor as *mut u8,
                header_bytes.len(),
            );
            let payload_uva = record_cursor + core::mem::size_of::<BootRecordHeader>() as u64;
            record_cursor = record_cursor.wrapping_add(record_total_len(payload_len) as u64);
            payload_uva
        };

        let cap_payload_uva =
            write_record_header(BOOTREC_CAP_ARRAY, BOOTREC_VERSION_V1, cap_payload_len);
        let mem_payload_uva =
            write_record_header(BOOTREC_MEM_TOTAL, BOOTREC_VERSION_V1, mem_payload_len);
        let virtio_payload_uva =
            write_record_header(BOOTREC_VIRTIO, BOOTREC_VERSION_V1, virtio_payload_len);
        let fb_payload_uva = write_record_header(BOOTREC_FB, BOOTREC_VERSION_V1, fb_payload_len);
        let dma_grants_payload_uva = write_record_header(
            BOOTREC_DMA_POOL_GRANTS,
            BOOTREC_VERSION_V1,
            dma_grant_payload_len,
        );
        let telemetry_payload_uva = if telemetry_cap_count > 0 {
            Some(write_record_header(
                BOOTREC_TELEMETRY_RING_CAPS,
                BOOTREC_VERSION_V1,
                range_payload_len,
            ))
        } else {
            None
        };
        let log_ring_payload_uva = if log_ring_cap_count > 0 {
            Some(write_record_header(
                BOOTREC_LOG_RING_CAPS,
                BOOTREC_VERSION_V1,
                range_payload_len,
            ))
        } else {
            None
        };
        let spawn_ring_payload_uva = if spawn_req_cap_count > 0 && spawn_resp_cap_count > 0 {
            Some(write_record_header(
                BOOTREC_SPAWN_RING_CAPS,
                BOOTREC_VERSION_V1,
                spawn_ring_payload_len,
            ))
        } else {
            None
        };
        let acpi_rsdp_payload_uva = if acpi_rsdp_phys.is_some() {
            Some(write_record_header(
                BOOTREC_ACPI_RSDP,
                BOOTREC_VERSION_V1,
                acpi_rsdp_payload_len,
            ))
        } else {
            None
        };
        let dtb_payload_uva = if has_dtb {
            Some(write_record_header(
                BOOTREC_DTB,
                BOOTREC_VERSION_V1,
                dtb_payload_len,
            ))
        } else {
            None
        };
        let pci_irq_payload_uva = irq_header.map(|_| {
            write_record_header(
                abi::bootinfo::BOOTREC_PCI_IRQ_GRANTS_V1,
                BOOTREC_VERSION_V1,
                pci_irq_payload_len,
            )
        });
        let pci_irq_status_uva = write_record_header(
            abi::bootinfo::BOOTREC_PCI_IRQ_DISCOVERY_V1,
            BOOTREC_VERSION_V1,
            pci_irq_status_len,
        );
        copy_nonoverlapping(
            (&irq_status as *const abi::pci_irq::DiscoveryStatus).cast::<u8>(),
            pci_irq_status_uva as *mut u8,
            pci_irq_status_len,
        );
        let _end_payload_uva = write_record_header(BOOTREC_END, BOOTREC_VERSION_V1, 0);
        if let (Some(header), Some(destination)) = (irq_header, pci_irq_payload_uva) {
            copy_nonoverlapping(
                (&header as *const abi::pci_irq::Header).cast::<u8>(),
                destination as *mut u8,
                core::mem::size_of_val(&header),
            );
            copy_nonoverlapping(
                irq_entries.as_ptr().cast::<u8>(),
                (destination as *mut u8).add(core::mem::size_of_val(&header)),
                irq_entries.len() * core::mem::size_of::<abi::pci_irq::Entry>(),
            );
        }

        copy_nonoverlapping(
            &mem_bytes_total as *const u64 as *const u8,
            mem_payload_uva as *mut u8,
            mem_payload_len,
        );
        if let Some(uva) = telemetry_payload_uva {
            let range = BootCapRangeV1 {
                offset: telemetry_cap_offset,
                count: telemetry_cap_count,
            };
            copy_nonoverlapping(
                (&range as *const BootCapRangeV1).cast::<u8>(),
                uva as *mut u8,
                range_payload_len,
            );
        }
        if let Some(uva) = log_ring_payload_uva {
            let range = BootCapRangeV1 {
                offset: log_ring_cap_offset,
                count: log_ring_cap_count,
            };
            copy_nonoverlapping(
                (&range as *const BootCapRangeV1).cast::<u8>(),
                uva as *mut u8,
                range_payload_len,
            );
        }
        if let Some(uva) = spawn_ring_payload_uva {
            let caps = BootSpawnRingCapsV1 {
                req: BootCapRangeV1 {
                    offset: spawn_req_cap_offset,
                    count: spawn_req_cap_count,
                },
                resp: BootCapRangeV1 {
                    offset: spawn_resp_cap_offset,
                    count: spawn_resp_cap_count,
                },
            };
            copy_nonoverlapping(
                (&caps as *const BootSpawnRingCapsV1).cast::<u8>(),
                uva as *mut u8,
                spawn_ring_payload_len,
            );
        }
        if let (Some(uva), Some(rsdp_phys)) = (acpi_rsdp_payload_uva, acpi_rsdp_phys) {
            let rsdp = BootAcpiRsdpV1 { rsdp_phys };
            copy_nonoverlapping(
                (&rsdp as *const BootAcpiRsdpV1).cast::<u8>(),
                uva as *mut u8,
                acpi_rsdp_payload_len,
            );
        }
        if let Some(uva) = dtb_payload_uva {
            let dtb = BootDtbV1 {
                dtb_phys,
                dtb_size,
                flags: 0,
            };
            copy_nonoverlapping(
                (&dtb as *const BootDtbV1).cast::<u8>(),
                uva as *mut u8,
                dtb_payload_len,
            );
        }

        // cap_array: [RAM caps..., virtio-mmio caps..., irq caps...]
        let caps = cap_payload_uva as *mut BootCapToken;
        for i in 0..RAM_CAP_PAGES {
            let res = ram_pool_res_at(i);
            let mut rights = RIGHTS_R | RIGHTS_W | RIGHTS_M;
            let in_fb = i < FB_PAGES;
            if in_fb {
                rights |= RIGHTS_D;
            }
            if ipc_ready && i >= ipc_base_idx && i < ipc_end_idx {
                rights |= RIGHTS_X;
            }
            let in_dma = dma_ready && i >= dma_base_idx && i < network_dma_end_idx;
            let in_xchan_v1 = xchan_v1_ready && i >= xchan_v1_base_idx && i < xchan_v1_end_idx;
            if in_xchan_v1 {
                rights = RIGHTS_R | RIGHTS_W | RIGHTS_D;
            } else if in_dma {
                rights |= RIGHTS_D;
            }
            let in_telemetry = telemetry_ready && i >= telemetry_base_idx && i < telemetry_end_idx;
            if in_telemetry {
                rights = RIGHTS_R | RIGHTS_W | RIGHTS_S | RIGHTS_D;
            }
            let in_log_ring = log_ring_ready && i >= log_ring_base_idx && i < log_ring_end_idx;
            if in_log_ring {
                rights = RIGHTS_R | RIGHTS_W | RIGHTS_S | RIGHTS_D;
            }
            let in_spawn_ring =
                spawn_ring_ready && i >= spawn_req_base_idx && i < spawn_resp_end_idx;
            if in_spawn_ring {
                rights = RIGHTS_R | RIGHTS_W | RIGHTS_S | RIGHTS_D;
            }
            let mut owner = if in_fb {
                crate::storage::DISPLAYOS_PID
            } else if in_dma && i >= storage_dma_base_idx && i < storage_dma_end_idx {
                crate::storage::STORAGEOS_PID
            } else if in_dma && i >= network_dma_base_idx && i < network_dma_end_idx {
                crate::storage::NETWORKOS_PID
            } else if in_dma && i >= display_dma_base_idx && i < surface_dma_end_idx {
                crate::storage::DISPLAYOS_PID
            } else {
                owner_pid
            };
            if in_xchan_v1 || in_telemetry || in_log_ring || in_spawn_ring {
                owner = crate::storage::ORCHESTRATOROS_PID;
            }
            crate::RES_TABLE
                .claim(res, owner)
                .unwrap_or_else(|error| panic!("RAM capability claim failed: {error:?}"));
            *caps.add(i) = BootCapToken {
                res_id: res.0,
                rights,
                mac: crate::cap::make_mac(res.0, rights),
            };
        }

        let mut dma_grants = [BootDmaPoolGrantV1::default(); 5];
        let mut dma_grant_count = 0usize;
        let mut append_dma_grant = |owner: u32, offset: u32, count: u32| {
            let cap_slice = core::slice::from_raw_parts(caps.add(offset as usize), count as usize);
            let capability_digest = boot_dma_capability_digest(cap_slice);
            dma_grants[dma_grant_count] = BootDmaPoolGrantV1 {
                grant_id: boot_dma_grant_id(
                    owner,
                    BOOT_DMA_POOL_GRANT_GENERATION_V1,
                    offset,
                    count,
                    capability_digest,
                ),
                owner_pid: owner,
                generation: BOOT_DMA_POOL_GRANT_GENERATION_V1,
                offset,
                count,
                capability_digest,
            };
            dma_grant_count += 1;
        };
        append_dma_grant(crate::storage::DISPLAYOS_PID, 0, FB_PAGES as u32);
        if dma_ready {
            append_dma_grant(
                crate::storage::DISPLAYOS_PID,
                display_dma_offset,
                DISPLAY_DMA_POOL_PAGES as u32,
            );
            append_dma_grant(
                crate::storage::DISPLAYOS_PID,
                surface_dma_offset,
                DISPLAY_SURFACE_POOL_PAGES as u32,
            );
            append_dma_grant(
                crate::storage::STORAGEOS_PID,
                storage_dma_offset,
                STORAGE_DMA_PAGES as u32,
            );
            append_dma_grant(
                crate::storage::NETWORKOS_PID,
                network_dma_offset,
                NETWORK_DMA_PAGES as u32,
            );
        }
        let dma_grants = &dma_grants[..dma_grant_count];
        let canonical_digest = boot_dma_pool_canonical_digest(dma_grants);
        let dma_grants_header = BootDmaPoolGrantsHeaderV1 {
            schema_version: BOOT_DMA_POOL_GRANT_SCHEMA_V1,
            entry_size: core::mem::size_of::<BootDmaPoolGrantV1>() as u16,
            entry_count: dma_grant_count as u16,
            reserved0: 0,
            abi_major: abi::version::EXO_ABI_MAJOR,
            abi_minor: abi::version::EXO_ABI_MINOR,
            arch_id: abi::version::EXO_ABI_ARCH_AARCH64,
            reserved1: [0; 3],
            grantor_pid: abi::bootinfo::BOOT_DMA_POOL_KERNEL_GRANTOR_PID_V1,
            reserved2: 0,
            record_identity: boot_dma_pool_record_identity(
                abi::version::EXO_ABI_MAJOR,
                abi::version::EXO_ABI_MINOR,
                abi::version::EXO_ABI_ARCH_AARCH64,
                abi::bootinfo::BOOT_DMA_POOL_KERNEL_GRANTOR_PID_V1,
                canonical_digest,
            ),
            canonical_digest,
        };
        copy_nonoverlapping(
            (&dma_grants_header as *const BootDmaPoolGrantsHeaderV1).cast::<u8>(),
            dma_grants_payload_uva as *mut u8,
            core::mem::size_of::<BootDmaPoolGrantsHeaderV1>(),
        );
        copy_nonoverlapping(
            dma_grants.as_ptr().cast::<u8>(),
            (dma_grants_payload_uva + core::mem::size_of::<BootDmaPoolGrantsHeaderV1>() as u64)
                as *mut u8,
            core::mem::size_of_val(dma_grants),
        );
        // virtio-mmio capabilities (contiguous pages)
        for page in 0..VIRTIO_MMIO_CAP_PAGES {
            let mmio_pfn = (VIRTIO_MMIO_BASE >> 12)
                .checked_add(u64::try_from(page).expect("virtio MMIO page offset exceeds u64"))
                .expect("virtio MMIO PFN overflow");
            let mmio_res = crate::cap::resid::checked_res_id_v2(3, mmio_pfn)
                .expect("virtio MMIO PFN is not exactly representable");
            crate::RES_TABLE
                .claim(mmio_res, owner_pid)
                .unwrap_or_else(|error| panic!("virtio MMIO claim failed: {error:?}"));
            *caps.add(RAM_CAP_PAGES + page) = BootCapToken {
                res_id: mmio_res.0,
                rights: RIGHTS_R | RIGHTS_W | RIGHTS_M,
                mac: crate::cap::make_mac(mmio_res.0, RIGHTS_R | RIGHTS_W | RIGHTS_M),
            };
        }
        // virtio-mmio IRQ caps (SPI)
        for (index, cap) in pci_irq_caps.iter().copied().enumerate() {
            *caps.add(irq_cap_start + index) = cap;
        }
        let irq0_res = crate::cap::resid::checked_res_id_v2(1, u64::from(VIRTIO_MMIO_IRQ0))
            .expect("virtio MMIO IRQ0 is not exactly representable");
        crate::RES_TABLE
            .claim(irq0_res, owner_pid)
            .unwrap_or_else(|error| panic!("virtio MMIO IRQ0 claim failed: {error:?}"));
        *caps.add(RAM_CAP_PAGES + VIRTIO_MMIO_CAP_PAGES) = BootCapToken {
            res_id: irq0_res.0,
            rights: RIGHTS_X,
            mac: crate::cap::make_mac(irq0_res.0, RIGHTS_X),
        };
        let irq1_res = crate::cap::resid::checked_res_id_v2(1, u64::from(VIRTIO_MMIO_IRQ1))
            .expect("virtio MMIO IRQ1 is not exactly representable");
        crate::RES_TABLE
            .claim(irq1_res, owner_pid)
            .unwrap_or_else(|error| panic!("virtio MMIO IRQ1 claim failed: {error:?}"));
        *caps.add(RAM_CAP_PAGES + VIRTIO_MMIO_CAP_PAGES + 1) = BootCapToken {
            res_id: irq1_res.0,
            rights: RIGHTS_X,
            mac: crate::cap::make_mac(irq1_res.0, RIGHTS_X),
        };
        // virtual input IRQ caps (IRQ_KEYBOARD/IRQ_MOUSE)
        let kbd_irq = crate::cap::resid::checked_res_id_v2(1, u64::from(abi::event::IRQ_KEYBOARD))
            .expect("keyboard IRQ is not exactly representable");
        crate::RES_TABLE
            .claim(kbd_irq, owner_pid)
            .unwrap_or_else(|error| panic!("keyboard IRQ claim failed: {error:?}"));
        *caps.add(RAM_CAP_PAGES + VIRTIO_MMIO_CAP_PAGES + 2) = BootCapToken {
            res_id: kbd_irq.0,
            rights: RIGHTS_X,
            mac: crate::cap::make_mac(kbd_irq.0, RIGHTS_X),
        };
        let mouse_irq = crate::cap::resid::checked_res_id_v2(1, u64::from(abi::event::IRQ_MOUSE))
            .expect("mouse IRQ is not exactly representable");
        crate::RES_TABLE
            .claim(mouse_irq, owner_pid)
            .unwrap_or_else(|error| panic!("mouse IRQ claim failed: {error:?}"));
        *caps.add(RAM_CAP_PAGES + VIRTIO_MMIO_CAP_PAGES + 3) = BootCapToken {
            res_id: mouse_irq.0,
            rights: RIGHTS_X,
            mac: crate::cap::make_mac(mouse_irq.0, RIGHTS_X),
        };

        let virtio_hdr = virtio_payload_uva as *mut abi::virtio::BootVirtioHeader;
        *virtio_hdr = virtio_header_struct;

        let fb = fb_payload_uva as *mut BootFbInfo;
        let framebuffer_res = ram_pool_res_at(0);
        *fb = BootFbInfo {
            width: FB_WIDTH,
            height: FB_HEIGHT,
            pitch: FB_PITCH,
            bpp: FB_BPP,
            fb_range_cap: BootCapability {
                res_id: framebuffer_res.0,
                rights: RIGHTS_R | RIGHTS_W | RIGHTS_M | RIGHTS_D,
                mac: crate::cap::make_mac(
                    framebuffer_res.0,
                    RIGHTS_R | RIGHTS_W | RIGHTS_M | RIGHTS_D,
                ),
            },
        };
        draw_aarch64_boot_progress_panel(ram_pool_phys, Aarch64BootProgressStage::DisplayOsHandoff);

        total_size
    }
}

unsafe fn load_user_elf(
    elf: &[u8],
    unpublished_user_tables: &mut crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
) -> Option<(u64, u64)> {
    if elf.len() < core::mem::size_of::<Elf64Ehdr>() {
        return None;
    }
    let eh = unsafe { read_unaligned(elf.as_ptr() as *const Elf64Ehdr) };
    if &eh.e_ident[0..4] != b"\x7fELF" || eh.e_ident[4] != 2 {
        return None;
    }
    if eh.e_phentsize as usize != core::mem::size_of::<Elf64Phdr>() {
        return None;
    }
    let phoff = eh.e_phoff as usize;
    let phnum = eh.e_phnum as usize;
    if phoff.checked_add(phnum * core::mem::size_of::<Elf64Phdr>())? > elf.len() {
        return None;
    }

    let mut min_vaddr = u64::MAX;
    let mut max_end = 0u64;
    for i in 0..phnum {
        let p = unsafe {
            read_unaligned(
                elf.as_ptr()
                    .add(phoff + i * core::mem::size_of::<Elf64Phdr>())
                    as *const Elf64Phdr,
            )
        };
        if p.p_type != PT_LOAD || p.p_memsz == 0 {
            continue;
        }
        min_vaddr = min_vaddr.min(p.p_vaddr);
        max_end = max_end.max(p.p_vaddr.saturating_add(p.p_memsz));
    }
    if min_vaddr == u64::MAX || max_end <= min_vaddr {
        return None;
    }

    // Map user image range (2MiB blocks) within VA 0..1GiB.
    let map_start = align_down(min_vaddr, BLOCK_2M);
    let map_end = align_up(max_end, BLOCK_2M);
    if map_end > 0x4000_0000 {
        let _ = writeln!(UartWriter, "[ELF] image too high: 0x{:x}", map_end);
        return None;
    }
    let total = map_end - map_start;
    let phys_start = unsafe { alloc_phys_range(total) };
    if phys_start == 0 {
        let _ = writeln!(UartWriter, "[ELF][OOM] image_phys total=0x{:x}", total);
        return None;
    }
    let blocks = (total / BLOCK_2M) as usize;
    for i in 0..blocks {
        let va = map_start + (i as u64) * BLOCK_2M;
        let pa = phys_start + (i as u64) * BLOCK_2M;
        unpublished_user_tables
            .map_bootstrap_user_block_2m_exact(va, pa, true)
            .ok()?;
    }

    // Map user stack right after image (one 2MiB block).
    let stack_base = map_end;
    let stack_phys = unsafe { alloc_phys_range(BLOCK_2M) };
    if stack_phys == 0 {
        let _ = writeln!(UartWriter, "[ELF][OOM] stack_phys size=0x{:x}", BLOCK_2M);
        return None;
    }
    unpublished_user_tables
        .map_bootstrap_user_block_2m_exact(stack_base, stack_phys, false)
        .ok()?;
    let stack_top = stack_base + BLOCK_2M - 16;

    unsafe { crate::arch::aarch64::tlb_flush_all() };

    // Copy PT_LOAD segments.
    for i in 0..phnum {
        let p = unsafe {
            read_unaligned(
                elf.as_ptr()
                    .add(phoff + i * core::mem::size_of::<Elf64Phdr>())
                    as *const Elf64Phdr,
            )
        };
        if p.p_type != PT_LOAD || p.p_memsz == 0 {
            continue;
        }
        let file_off = p.p_offset as usize;
        let file_sz = p.p_filesz as usize;
        let mem_sz = p.p_memsz as usize;
        if file_off.checked_add(file_sz)? > elf.len() {
            return None;
        }
        unsafe {
            let image_offset = p.p_vaddr.checked_sub(map_start)?;
            let dst_phys = phys_start.checked_add(image_offset)?;
            if image_offset.checked_add(p.p_memsz)? > total {
                return None;
            }
            let dst = crate::arch::aarch64::phys_to_virt(dst_phys);
            let src = elf.as_ptr().add(file_off);
            copy_nonoverlapping(src, dst, file_sz);
            if mem_sz > file_sz {
                write_bytes(dst.add(file_sz), 0, mem_sz - file_sz);
            }
        }
    }

    Some((eh.e_entry, stack_top))
}

struct FreshLoadedAarchInitialImageV1 {
    entry: u64,
    stack_top: u64,
    memory: crate::memory::proc_mem::AarchUnpublishedForkMemoryV1,
}

/// Load one fresh boot ELF without publishing a scalar address space.
///
/// Every image/stack block is obtained from the typed low-user allocator and
/// transferred through the production unpublished mapping journal.  The
/// returned owner is therefore suitable for the exact N=2 compositor; no
/// bump-allocated physical span or already-mapped adoption remains.
unsafe fn load_fresh_initial_user_elf_exact_v1(
    full_pid: u32,
    elf: &[u8],
    unpublished_user_tables: &mut crate::arch::aarch64::paging::UnpublishedUserPageTablesOwnerV1,
) -> Option<FreshLoadedAarchInitialImageV1> {
    use crate::memory::proc_mem::{InitialLoadV1, LowBlockAccessV1};
    if elf.len() < core::mem::size_of::<Elf64Ehdr>() {
        return None;
    }
    let eh = unsafe { read_unaligned(elf.as_ptr().cast::<Elf64Ehdr>()) };
    if &eh.e_ident[0..4] != b"\x7fELF"
        || eh.e_ident[4] != 2
        || eh.e_phentsize as usize != core::mem::size_of::<Elf64Phdr>()
    {
        return None;
    }
    let phoff = usize::try_from(eh.e_phoff).ok()?;
    let phnum = usize::from(eh.e_phnum);
    let phbytes = phnum.checked_mul(core::mem::size_of::<Elf64Phdr>())?;
    if phoff.checked_add(phbytes)? > elf.len() {
        return None;
    }
    let mut min_vaddr = u64::MAX;
    let mut max_end = 0u64;
    // The complete program-header table was checked above. Classify the
    // immutable bootstrap input, never a partially initialized user mapping.
    let loads = || {
        (0..phnum).filter_map(|index| {
            let phdr = unsafe {
                read_unaligned(
                    elf.as_ptr()
                        .add(phoff + index * core::mem::size_of::<Elf64Phdr>())
                        .cast::<Elf64Phdr>(),
                )
            };
            (phdr.p_type == PT_LOAD && phdr.p_memsz != 0).then_some(InitialLoadV1 {
                start: phdr.p_vaddr,
                size: phdr.p_memsz,
                file_size: phdr.p_filesz,
                file_offset: phdr.p_offset,
                alignment: phdr.p_align,
                flags: phdr.p_flags,
            })
        })
    };
    let mut aligned = false;
    for load in loads() {
        min_vaddr = min_vaddr.min(load.start);
        max_end = max_end.max(load.start.checked_add(load.size)?);
        aligned |= load.alignment >= BLOCK_2M;
    }
    if min_vaddr == u64::MAX || max_end <= min_vaddr {
        return None;
    }
    let map_start = align_down(min_vaddr, BLOCK_2M);
    let map_end = align_up(max_end, BLOCK_2M);
    if map_end > 0x4000_0000 || map_end <= map_start {
        return None;
    }
    let image_block_count = usize::try_from((map_end - map_start) / BLOCK_2M).ok()?;
    let mapping_count = image_block_count.checked_add(1)?;
    let tables = unpublished_user_tables.tables();
    let identity = crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
        full_pid,
        tables.l0_phys,
        unpublished_user_tables.root_generation()?,
        u64::from(full_pid),
    )?;
    let mut builder = crate::memory::proc_mem::AarchFreshInitialImageMemoryBuilderV1::try_new(
        identity,
        mapping_count,
    )
    .ok()?;
    let mut blocks = alloc::vec::Vec::new();
    blocks.try_reserve_exact(mapping_count).ok()?;
    for index in 0..image_block_count {
        let va = map_start.checked_add(u64::try_from(index).ok()?.checked_mul(BLOCK_2M)?)?;
        let access = LowBlockAccessV1::initial(va, eh.e_entry, loads())?;
        let physical = builder.stage_low_block_exact(va, access).ok()?;
        unsafe {
            write_bytes(
                crate::arch::aarch64::phys_to_virt(physical),
                0,
                usize::try_from(BLOCK_2M).ok()?,
            );
        }
        blocks.push((va, physical));
    }
    let stack_base = map_end;
    let stack_access = if aligned {
        LowBlockAccessV1::ReadWrite
    } else {
        LowBlockAccessV1::General(false)
    };
    let stack_physical = builder
        .stage_low_block_exact(stack_base, stack_access)
        .ok()?;
    unsafe {
        write_bytes(
            crate::arch::aarch64::phys_to_virt(stack_physical),
            0,
            usize::try_from(BLOCK_2M).ok()?,
        );
    }
    blocks.push((stack_base, stack_physical));

    for index in 0..phnum {
        let phdr = unsafe {
            read_unaligned(
                elf.as_ptr()
                    .add(phoff + index * core::mem::size_of::<Elf64Phdr>())
                    .cast::<Elf64Phdr>(),
            )
        };
        if phdr.p_type != PT_LOAD || phdr.p_memsz == 0 {
            continue;
        }
        let file_offset = usize::try_from(phdr.p_offset).ok()?;
        let file_len = usize::try_from(phdr.p_filesz).ok()?;
        if file_offset.checked_add(file_len)? > elf.len() || phdr.p_filesz > phdr.p_memsz {
            return None;
        }
        let mut source_offset = 0usize;
        while source_offset < file_len {
            let target_va = phdr
                .p_vaddr
                .checked_add(u64::try_from(source_offset).ok()?)?;
            let block_index = usize::try_from((target_va - map_start) / BLOCK_2M).ok()?;
            let (block_va, block_physical) = *blocks.get(block_index)?;
            let within = usize::try_from(target_va.checked_sub(block_va)?).ok()?;
            let copy_len = core::cmp::min(
                file_len - source_offset,
                usize::try_from(BLOCK_2M).ok()?.checked_sub(within)?,
            );
            unsafe {
                copy_nonoverlapping(
                    elf.as_ptr().add(file_offset + source_offset),
                    crate::arch::aarch64::phys_to_virt(block_physical).add(within),
                    copy_len,
                );
            }
            source_offset += copy_len;
        }
    }
    let memory = builder.commit_exact(unpublished_user_tables).ok()?;
    Some(FreshLoadedAarchInitialImageV1 {
        entry: eh.e_entry,
        stack_top: stack_base + BLOCK_2M - 16,
        memory,
    })
}

#[inline(never)]
#[allow(
    named_asm_labels,
    reason = "the exported boot ERET symbol is consumed by the exact return-frontier inventory"
)]
unsafe fn enter_user_mode(entry: u64, stack_top: u64, boot_info_ptr: u64) -> ! {
    // EL0t + DAIF mask.
    // bring-up: allow IRQ so device interrupts can be taken while running EL0.
    // (D/A/F masked; I unmasked)
    let spsr: u64 = 0b1101 << 6;
    // The initial boot return uses the same exact ActiveEL0 frontier as every
    // later vector return; direct `eret` without a reservation is forbidden.
    crate::arch::aarch64::exception::execution_before_el0_eret(spsr);
    unsafe {
        core::arch::asm!(
            "msr sp_el0, {stack}",
            "msr elr_el1, {entry}",
            "msr spsr_el1, {spsr}",
            "isb",
            ".global __kagiroi_el0_eret_boot_v1",
            ".type __kagiroi_el0_eret_boot_v1, %function",
            "__kagiroi_el0_eret_boot_v1:",
            "eret",
            ".size __kagiroi_el0_eret_boot_v1, . - __kagiroi_el0_eret_boot_v1",
            stack = in(reg) stack_top,
            entry = in(reg) entry,
            spsr = in(reg) spsr,
            in("x0") boot_info_ptr,
            in("x1") boot_info_ptr,
            options(noreturn)
        );
    }
}

unsafe fn allocate_initial_pair_bootinfo_drafts_v1(
    irqs: &crate::arch::aarch64::pci::PreparedInitialFirmwareIrqEndowmentV1,
) -> (
    [crate::arch::aarch64::paging::UnpublishedBootInfoBlockOwnerV1; 2],
    [usize; 2],
) {
    let linux_draft =
        crate::proc::bootinfo_seal::reserved_protected_endpoint_initial_bootinfo_draft_v1(
            abi::version::EXO_ABI_ARCH_AARCH64,
        )
        .unwrap_or_else(|| panic!("failed to construct canonical initial-pair BootInfo draft"));
    let orchestrator_draft =
        crate::proc::bootinfo_seal::reserved_initial_bootinfo_with_firmware_irqs_v1(
            abi::version::EXO_ABI_ARCH_AARCH64,
            irqs.capabilities(),
            irqs.entries(),
            irqs.status(),
        )
        .unwrap_or_else(|| panic!("failed to construct actual firmware IRQ BootInfo preimage"));
    let drafts = [orchestrator_draft, linux_draft];
    if drafts
        .iter()
        .any(|draft| draft.is_empty() || draft.len() > abi::bootinfo::BOOTINFO_MAX_BYTES_V1)
    {
        panic!("initial-pair BootInfo draft geometry is invalid");
    }
    let storages = crate::arch::aarch64::paging::alloc_initial_bootinfo_pair_2m_typed()
        .unwrap_or_else(|| panic!("initial-pair BootInfo allocation failed"));
    if storages.iter().any(|storage| storage.physical_start() == 0) {
        for storage in storages {
            storage.reclaim_exact();
        }
        panic!("initial-pair BootInfo allocation identity is invalid");
    }
    for (storage, draft) in storages.iter().zip(&drafts) {
        unsafe {
            let destination = crate::arch::aarch64::phys_to_virt(storage.physical_start());
            write_bytes(destination, 0, BLOCK_2M as usize);
            copy_nonoverlapping(draft.as_ptr(), destination, draft.len());
        }
    }
    (storages, drafts.each_ref().map(|draft| draft.len()))
}

/// D4 exact-two construction origin.
///
/// OrchestratorOS and the embedded no_std LinuxCompat server receive fresh
/// roots, image/stack allocations, complete unpublished BootInfo storage, and
/// one lifecycle admission endpoint. The existing common selector is consumed
/// once; every rejected or uncertain outcome is terminal and never falls back
/// to the scalar initial-image path.
unsafe fn start_initial_lifecycle_pair_exact_v1() -> ! {
    let orchestrator_pid = crate::storage::ORCHESTRATOROS_PID;
    let selector = crate::proc::prepare_aarch_execution_generation_selector_v1(orchestrator_pid)
        .unwrap_or_else(|_| panic!("initial-pair selector reservation failed"));
    let mut orchestrator_root = unsafe { crate::arch::aarch64::alloc_user_pagetables() }
        .unwrap_or_else(|| panic!("initial-pair Orchestrator root allocation failed"));
    let mut linux_compat_root = unsafe { crate::arch::aarch64::alloc_user_pagetables() }
        .unwrap_or_else(|| panic!("initial-pair LinuxCompat root allocation failed"));
    let orchestrator_tables = orchestrator_root.tables();
    let linux_compat_tables = linux_compat_root.tables();
    let process_heads = crate::proc::reserve_aarch_initial_pair_process_heads_exact_v1(
        orchestrator_pid,
        &linux_compat_root,
        &orchestrator_root,
    )
    .unwrap_or_else(|_| panic!("initial-pair process registration reservation failed"));
    let spawn_endpoint_identity = process_heads.identities()[1];
    let endpoint_role_full_pids = process_heads.full_pids();
    let linux_compat_pid = endpoint_role_full_pids[0];
    let orchestrator = unsafe {
        load_fresh_initial_user_elf_exact_v1(
            orchestrator_pid,
            crate::dev_hotload::orchestratoros_elf_or_panic(embedded(ORCHESTRATOROS_ELF)),
            &mut orchestrator_root,
        )
    }
    .unwrap_or_else(|| panic!("fresh Orchestrator initial image failed"));
    let linux_compat = unsafe {
        load_fresh_initial_user_elf_exact_v1(
            linux_compat_pid,
            embedded(LINUX_COMPAT_GUEST_ELF),
            &mut linux_compat_root,
        )
    }
    .unwrap_or_else(|| panic!("fresh LinuxCompat initial image failed"));
    let entries = [
        crate::proc::ProcEntry {
            cr3_phys: linux_compat_tables.l0_phys,
            entry: linux_compat.entry,
            stack: linux_compat.stack_top,
            l2_low_phys: linux_compat_tables.l2_low_phys,
            l2_userhi_phys: linux_compat_tables.l2_userhi_phys,
            l2_userhi13_phys: linux_compat_tables.l2_userhi13_phys,
            l2_private_phys: linux_compat_tables.l2_private_phys,
            creation_phase: abi::proc::ENV_CREATION_PHASE_CREATING,
            creation_root: linux_compat_tables.l0_phys,
            ..crate::proc::ProcEntry::new()
        },
        crate::proc::ProcEntry {
            cr3_phys: orchestrator_tables.l0_phys,
            entry: orchestrator.entry,
            stack: orchestrator.stack_top,
            l2_low_phys: orchestrator_tables.l2_low_phys,
            l2_userhi_phys: orchestrator_tables.l2_userhi_phys,
            l2_userhi13_phys: orchestrator_tables.l2_userhi13_phys,
            l2_private_phys: orchestrator_tables.l2_private_phys,
            creation_phase: abi::proc::ENV_CREATION_PHASE_CREATING,
            creation_root: orchestrator_tables.l0_phys,
            ..crate::proc::ProcEntry::new()
        },
    ];
    let initial_irqs =
        crate::arch::aarch64::pci::PreparedInitialFirmwareIrqEndowmentV1::prepare(&process_heads)
            .unwrap_or_else(|| panic!("actual firmware IRQ endowment preparation failed"));
    let (
        [orchestrator_bootinfo, linux_compat_bootinfo],
        [orchestrator_bootinfo_len, linux_compat_bootinfo_len],
    ) = unsafe { allocate_initial_pair_bootinfo_drafts_v1(&initial_irqs) };
    let endpoint_allocations = [
        crate::memory::proc_mem::AarchUnpublishedAllocatorResCustodyV1::try_allocate_contiguous(1)
            .unwrap_or_else(|_| panic!("initial-pair request-data extent allocation failed")),
        crate::memory::proc_mem::AarchUnpublishedAllocatorResCustodyV1::try_allocate_contiguous(1)
            .unwrap_or_else(|_| panic!("initial-pair request-control extent allocation failed")),
        crate::memory::proc_mem::AarchUnpublishedAllocatorResCustodyV1::try_allocate_contiguous(1)
            .unwrap_or_else(|_| panic!("initial-pair response-data extent allocation failed")),
        crate::memory::proc_mem::AarchUnpublishedAllocatorResCustodyV1::try_allocate_contiguous(1)
            .unwrap_or_else(|_| panic!("initial-pair response-control extent allocation failed")),
    ];
    let (endpoint_plan, bootinfo_layout) =
        crate::protected_endpoint::lifecycle_service_admission_initial_pair_profile_exact_v1(
            &endpoint_allocations,
        )
        .unwrap_or_else(|| panic!("initial-pair lifecycle profile is invalid"));
    let prepared = crate::proc::prepare_aarch_initial_generation_pair_commit_exact_v1(
        process_heads,
        Some(spawn_endpoint_identity),
        [linux_compat_root, orchestrator_root],
        [linux_compat_bootinfo, orchestrator_bootinfo],
        [linux_compat.memory, orchestrator.memory],
        entries,
        endpoint_plan,
        endpoint_allocations,
        bootinfo_layout,
        [linux_compat_bootinfo_len, orchestrator_bootinfo_len],
        selector,
    )
    .unwrap_or_else(|reject| {
        let reason = reject.reason();
        reject.reclaim_infallible();
        panic!("initial-pair preparation failed: {reason:?}");
    });
    let resident = match crate::proc::reserve_aarch_initial_generation_pair_resident_exact_v1(
        prepared.identities(),
    ) {
        Ok(resident) => resident,
        Err(_) => {
            core::mem::forget(prepared);
            panic!("initial-pair resident slot reservation failed")
        }
    };
    let installed = match crate::proc::commit_and_activate_aarch_initial_generation_pair_exact_v1(
        prepared, resident,
    ) {
        crate::proc::AarchInitialGenerationPairResidentInstallOutcomeV1::Published(installed) => {
            installed
        }
        crate::proc::AarchInitialGenerationPairResidentInstallOutcomeV1::RolledBack(
            rolled_back,
        ) => {
            core::mem::forget(rolled_back);
            panic!("initial-pair selector lost; retry and scalar fallback are forbidden");
        }
    };
    if installed.identities().map(|identity| identity.full_pid()) != endpoint_role_full_pids {
        panic!("initial-pair publication identity drift");
    }
    crate::iommu::authority::register_bootstrap(&installed, orchestrator_pid)
        .unwrap_or_else(|_| panic!("IOMMU bootstrap identity registration failed"));
    installed
        .publish_initial_member_root_capability_exact(orchestrator_pid)
        .unwrap_or_else(|_| panic!("initial-pair self-Root publication failed before dispatch"));
    installed
        .publish_initial_member_firmware_irq_endowment_exact(initial_irqs)
        .unwrap_or_else(|_| panic!("initial-pair firmware IRQ publication failed before dispatch"));
    installed.publish_initial_peer_dispatch_infallible(orchestrator_pid);
    let prepared_boot_dispatch =
        crate::arch::aarch64::usermode::context::prepare_boot_initial_dispatch(
            orchestrator_pid,
            orchestrator_tables,
        )
        .unwrap_or_else(|_| panic!("initial-pair boot dispatch preparation failed"));
    if let Err(prepared_boot_dispatch) = prepared_boot_dispatch.commit_frontier() {
        drop(prepared_boot_dispatch);
        panic!("initial-pair boot dispatch changed before TTBR0 frontier");
    }
    publish_scheduler_dispatch_ready_after_boot_frontier();
    unsafe { enter_user_mode(entries[1].entry, entries[1].stack, BOOTINFO_UVA) }
}

unsafe fn enable_fp_simd_access() {
    unsafe {
        let mut cpacr: u64;
        core::arch::asm!(
            "mrs {val}, CPACR_EL1",
            val = out(reg) cpacr,
            options(nomem, nostack, preserves_flags)
        );
        cpacr |= 0b11 << 20; // FPEN[21:20] = 0b11 (EL0/EL1 access)
        core::arch::asm!(
            "msr CPACR_EL1, {val}",
            "isb",
            val = in(reg) cpacr,
            options(nomem, nostack, preserves_flags)
        );
    }
}

unsafe fn boot_dtb_phys() -> u64 {
    unsafe { BOOT_DTB_PHYS_RAW }
}

unsafe fn boot_dtb_phys_alt() -> u64 {
    unsafe { BOOT_DTB_PHYS_ALT_RAW }
}

unsafe fn boot_dtb_snapshot_phys_and_meta() -> Option<(u64, u32, u64)> {
    unsafe {
        let size = BOOT_DTB_SNAPSHOT_SIZE_RAW;
        if size == 0 || (size as usize) > BOOT_DTB_SNAPSHOT_MAX {
            return None;
        }
        let virt = core::ptr::addr_of!(BOOT_DTB_SNAPSHOT_BUF) as u64;
        Some((kernel_virt_to_phys(virt), size, BOOT_DTB_SNAPSHOT_SRC_RAW))
    }
}

unsafe fn boot_dtb_snapshot_alt_phys_and_meta() -> Option<(u64, u32, u64)> {
    unsafe {
        let size = BOOT_DTB_SNAPSHOT_ALT_SIZE_RAW;
        if size == 0 || (size as usize) > BOOT_DTB_SNAPSHOT_MAX {
            return None;
        }
        let virt = core::ptr::addr_of!(BOOT_DTB_SNAPSHOT_ALT_BUF) as u64;
        Some((
            kernel_virt_to_phys(virt),
            size,
            BOOT_DTB_SNAPSHOT_ALT_SRC_RAW,
        ))
    }
}

fn trust_boot_dtb() -> bool {
    matches!(option_env!("KAGIROI_TRUST_BOOT_DTB_EFFECTIVE"), Some("1"))
}

const DTB_SCAN_FINE_WINDOW_BYTES: u64 = 16 * 1024 * 1024;
const DTB_SCAN_FINE_STEP_BYTES: u64 = 0x40;
const DTB_SCAN_COARSE_STEP_BYTES: u64 = 0x1000;

fn dtb_phys_in_kernel_window(dtb_phys: u64) -> bool {
    if !(DRAM_BASE..PHYS_LIMIT).contains(&dtb_phys) {
        return false;
    }
    let end = dtb_phys.saturating_add(64);
    end > dtb_phys && end <= PHYS_LIMIT
}

#[inline(always)]
fn normalize_boot_dtb_phys(raw: u64) -> Option<u64> {
    if raw == 0 {
        return None;
    }
    let dtb_phys = kernel_virt_to_phys(raw);
    if dtb_phys_in_kernel_window(dtb_phys) {
        Some(dtb_phys)
    } else {
        None
    }
}

unsafe fn parse_topology_from_dtb(
    dtb_phys: u64,
    source: &str,
    verbose: bool,
) -> Option<(u32, crate::arch::aarch64::fdt::CpuTopology)> {
    unsafe {
        if !dtb_phys_in_kernel_window(dtb_phys) {
            if verbose {
                let _ = writeln!(
                    UartWriter,
                    "[SMP][WARN] {} dtb addr out-of-range phys=0x{:x}",
                    source, dtb_phys
                );
            }
            return None;
        }
        let Some(total_size) = crate::arch::aarch64::fdt::dtb_total_size(dtb_phys) else {
            if verbose {
                let (magic, total, off_struct, off_strings, size_strings, size_struct) =
                    crate::arch::aarch64::fdt::dtb_header_probe(dtb_phys);
                let _ = writeln!(
                    UartWriter,
                    "[SMP][WARN] {} dtb header probe phys=0x{:x} magic=0x{:08x} total={} off_struct={} off_strings={} size_struct={} size_strings={}",
                    source,
                    dtb_phys,
                    magic,
                    total,
                    off_struct,
                    off_strings,
                    size_struct,
                    size_strings
                );
            }
            return None;
        };
        let Some(topo) = crate::arch::aarch64::fdt::parse_cpu_topology(dtb_phys) else {
            if verbose {
                let _ = writeln!(
                    UartWriter,
                    "[SMP][WARN] {} dtb parse failed phys=0x{:x} total={}B",
                    source, dtb_phys, total_size
                );
            }
            return None;
        };
        if topo.cpu_count == 0 {
            if verbose {
                let _ = writeln!(
                    UartWriter,
                    "[SMP][WARN] {} dtb has no cpu nodes phys=0x{:x} total={}B",
                    source, dtb_phys, total_size
                );
            }
            return None;
        }
        Some((total_size, topo))
    }
}

unsafe fn try_boot_dtb_candidate(
    raw: u64,
    source: &'static str,
) -> Option<(u64, u32, crate::arch::aarch64::fdt::CpuTopology)> {
    unsafe {
        if raw == 0 {
            return None;
        }
        let Some(dtb_phys) = normalize_boot_dtb_phys(raw) else {
            let _ = writeln!(
                UartWriter,
                "[SMP][WARN] {} dtb candidate out-of-range raw=0x{:x}",
                source, raw
            );
            return None;
        };
        parse_topology_from_dtb(dtb_phys, source, true)
            .map(|(total_size, topo)| (dtb_phys, total_size, topo))
    }
}

unsafe fn scan_boot_dtb_range(
    start: u64,
    end: u64,
    step: u64,
    source: &'static str,
) -> Option<(u64, u32, crate::arch::aarch64::fdt::CpuTopology)> {
    unsafe {
        if step == 0 || !step.is_power_of_two() {
            return None;
        }
        let mut begin = start.max(DRAM_BASE);
        let limit = end.min(PHYS_LIMIT.saturating_sub(64));
        if begin > limit {
            return None;
        }
        begin = align_down(begin, step);
        let mut checked = 0u64;
        let mut dtb_phys = begin;
        while dtb_phys <= limit {
            checked = checked.saturating_add(1);
            if let Some((total_size, topo)) = parse_topology_from_dtb(dtb_phys, source, false) {
                let _ = writeln!(
                    UartWriter,
                    "[SMP][WARN] dtb recovered by {} phys=0x{:x} total={}B checked={} step=0x{:x}",
                    source, dtb_phys, total_size, checked, step
                );
                return Some((dtb_phys, total_size, topo));
            }
            dtb_phys = dtb_phys.saturating_add(step);
            if dtb_phys == 0 {
                break;
            }
        }
        let _ = writeln!(
            UartWriter,
            "[SMP][WARN] dtb scan miss source={} checked={} range=0x{:x}..0x{:x} step=0x{:x}",
            source, checked, begin, limit, step
        );
        None
    }
}

unsafe fn scan_boot_dtb_candidate_with_hints(
    primary_hint: Option<u64>,
    alt_hint: Option<u64>,
) -> Option<(u64, u32, crate::arch::aarch64::fdt::CpuTopology)> {
    unsafe {
        if let Some(center) = primary_hint {
            let start = center.saturating_sub(DTB_SCAN_FINE_WINDOW_BYTES);
            let end = center.saturating_add(DTB_SCAN_FINE_WINDOW_BYTES);
            if let Some(found) =
                scan_boot_dtb_range(start, end, DTB_SCAN_FINE_STEP_BYTES, "x0-nearby")
            {
                return Some(found);
            }
        }
        if let Some(center) = alt_hint {
            if Some(center) != primary_hint {
                let start = center.saturating_sub(DTB_SCAN_FINE_WINDOW_BYTES);
                let end = center.saturating_add(DTB_SCAN_FINE_WINDOW_BYTES);
                if let Some(found) =
                    scan_boot_dtb_range(start, end, DTB_SCAN_FINE_STEP_BYTES, "x1-nearby")
                {
                    return Some(found);
                }
            }
        }
        scan_boot_dtb_range(
            DRAM_BASE,
            PHYS_LIMIT.saturating_sub(64),
            DTB_SCAN_COARSE_STEP_BYTES,
            "dram-coarse",
        )
    }
}

fn fallback_cpu_topology(
    reason: &str,
    dtb_phys: u64,
    force_single_core: bool,
) -> crate::arch::aarch64::fdt::CpuTopology {
    let primary_mpidr = crate::arch::aarch64::cpu::current_mpidr();
    let mut topo = crate::arch::aarch64::fdt::CpuTopology {
        cpu_count: 1,
        psci_method: Some(crate::arch::aarch64::fdt::PsciMethod::Hvc),
        ..Default::default()
    };
    topo.mpidrs[0] = primary_mpidr;
    if !force_single_core {
        let primary_cluster = primary_mpidr & !0xFF;
        for core in 1..SMP_MAX_CORES {
            let candidate = (primary_cluster | core as u64) & 0x00FF_FFFF;
            if candidate == primary_mpidr {
                continue;
            }
            topo.mpidrs[topo.cpu_count] = candidate;
            topo.cpu_count += 1;
        }
    }
    let _ = writeln!(
        UartWriter,
        "[SMP][WARN] dtb fallback active reason={} dtb=0x{:x} mpidr=0x{:x} cpus={} mode={}",
        reason,
        dtb_phys,
        primary_mpidr,
        topo.cpu_count,
        if force_single_core {
            "single"
        } else {
            "heuristic-smp"
        }
    );
    topo
}

unsafe fn load_cpu_topology_or_panic() -> crate::arch::aarch64::fdt::CpuTopology {
    unsafe {
        let dtb_raw = boot_dtb_phys();
        let dtb_alt_raw = boot_dtb_phys_alt();
        let dtb_snapshot = boot_dtb_snapshot_phys_and_meta();
        let dtb_snapshot_alt = boot_dtb_snapshot_alt_phys_and_meta();
        let dtb_hint = normalize_boot_dtb_phys(dtb_raw)
            .or_else(|| normalize_boot_dtb_phys(dtb_alt_raw))
            .unwrap_or_else(|| kernel_virt_to_phys(dtb_raw));
        let trust = trust_boot_dtb();
        let _ = writeln!(
            UartWriter,
            "[SMP] dtb raw x0=0x{:x} x1=0x{:x}",
            dtb_raw, dtb_alt_raw
        );
        if let Some((snapshot_phys, snapshot_size, snapshot_src)) = dtb_snapshot {
            let _ = writeln!(
                UartWriter,
                "[SMP] dtb snapshot[0] src=0x{:x} phys=0x{:x} copied={}B",
                snapshot_src, snapshot_phys, snapshot_size
            );
        }
        if let Some((snapshot_phys, snapshot_size, snapshot_src)) = dtb_snapshot_alt {
            let _ = writeln!(
                UartWriter,
                "[SMP] dtb snapshot[1] src=0x{:x} phys=0x{:x} copied={}B",
                snapshot_src, snapshot_phys, snapshot_size
            );
        }
        let _ = writeln!(UartWriter, "[SMP] dtb trust={}", trust as u8);
        if !trust {
            BOOT_DTB_SIZE_RAW.store(0, Ordering::Release);
            BOOT_TOPOLOGY_FROM_DTB.store(false, Ordering::Release);
            return fallback_cpu_topology("dtb-trust-disabled", dtb_hint, true);
        }
        let mut selected = None;
        if let Some((snapshot_phys, _, snapshot_src)) = dtb_snapshot {
            let source = if snapshot_src == dtb_raw {
                "boot-x0-canon"
            } else {
                "boot-snapshot"
            };
            selected = parse_topology_from_dtb(snapshot_phys, source, true)
                .map(|(dtb_phys_size, topo)| (snapshot_phys, dtb_phys_size, topo, source));
        }
        if selected.is_none() {
            if let Some((snapshot_phys, _, snapshot_src)) = dtb_snapshot_alt {
                let source = if snapshot_src == dtb_alt_raw {
                    "boot-x1-canon"
                } else {
                    "boot-snapshot-alt"
                };
                selected = parse_topology_from_dtb(snapshot_phys, source, true)
                    .map(|(dtb_phys_size, topo)| (snapshot_phys, dtb_phys_size, topo, source));
            }
        }
        if selected.is_none() {
            selected = try_boot_dtb_candidate(dtb_raw, "boot-x0")
                .map(|(dtb_phys, total_size, topo)| (dtb_phys, total_size, topo, "boot-x0"));
        }
        if selected.is_none() && dtb_alt_raw != dtb_raw {
            selected = try_boot_dtb_candidate(dtb_alt_raw, "boot-x1")
                .map(|(dtb_phys, total_size, topo)| (dtb_phys, total_size, topo, "boot-x1"));
        }
        if selected.is_none() {
            selected = scan_boot_dtb_candidate_with_hints(
                normalize_boot_dtb_phys(dtb_raw),
                normalize_boot_dtb_phys(dtb_alt_raw),
            )
            .map(|(dtb_phys, total_size, topo)| (dtb_phys, total_size, topo, "dram-scan"));
        }
        let Some((dtb_phys, total_size, mut topo, source)) = selected else {
            BOOT_DTB_SIZE_RAW.store(0, Ordering::Release);
            BOOT_TOPOLOGY_FROM_DTB.store(false, Ordering::Release);
            return fallback_cpu_topology("dtb-missing-or-invalid", dtb_hint, false);
        };
        if matches!(source, "boot-x0" | "boot-x0-canon")
            && let Some(raw_phys) = normalize_boot_dtb_phys(dtb_raw)
            && let Some((offset, size)) = topo.rng_seed_range
            && let Some(end) = offset.checked_add(size)
            && end <= total_size as usize
            && raw_phys
                .checked_add(end as u64)
                .is_some_and(|limit| limit <= PHYS_LIMIT)
        {
            let base = crate::arch::aarch64::phys_to_virt(dtb_phys) as *mut u8;
            let seed = core::slice::from_raw_parts(base.add(offset), size);
            let ready = crate::arch::aarch64::entropy::initialize(seed);
            // x0 is the AArch64 firmware handoff. A startup BSS clear can
            // overwrite the original FDT header while leaving part of its
            // payload intact. Use the bounded offset from the trusted copy.
            if raw_phys != dtb_phys {
                let bss_start = kernel_virt_to_phys(core::ptr::addr_of!(__bss_start) as u64);
                let bss_end = kernel_virt_to_phys(core::ptr::addr_of!(__bss_end) as u64);
                // BSS was cleared after this exact x0 snapshot. A partially
                // overlapping seed needs its surviving bytes scrubbed even
                // though the full property no longer equals the snapshot.
                for phys in raw_phys + offset as u64..raw_phys + end as u64 {
                    if !(bss_start..bss_end).contains(&phys) {
                        core::ptr::write_volatile(
                            crate::arch::aarch64::phys_to_virt(phys) as *mut u8,
                            0,
                        );
                    }
                }
            }
            for (other, available, _) in [dtb_snapshot, dtb_snapshot_alt].into_iter().flatten() {
                if other == dtb_phys || end > available as usize {
                    continue;
                }
                let ptr = (crate::arch::aarch64::phys_to_virt(other) as *mut u8).add(offset);
                if core::slice::from_raw_parts(ptr, size) == seed {
                    for i in 0..size {
                        core::ptr::write_volatile(ptr.add(i), 0);
                    }
                }
            }
            for i in 0..size {
                core::ptr::write_volatile(base.add(offset + i), 0);
            }
            let _ = writeln!(
                UartWriter,
                "[RNG] firmware seed initialized={}",
                ready as u8
            );
        }
        BOOT_DTB_PHYS_RAW = dtb_phys;
        if source != "boot-x0" {
            let _ = writeln!(
                UartWriter,
                "[SMP] dtb source={} phys=0x{:x}",
                source, dtb_phys
            );
        }
        if source == "boot-x0-canon" || source == "boot-x1-canon" {
            let _ = writeln!(
                UartWriter,
                "[SMP] dtb canonicalized source={} raw_x0=0x{:x} raw_x1=0x{:x} phys=0x{:x}",
                source, dtb_raw, dtb_alt_raw, dtb_phys
            );
        }
        let _ = writeln!(UartWriter, "[SMP] dtb total={}B", total_size);
        BOOT_DTB_SIZE_RAW.store(total_size, Ordering::Release);
        let _ = writeln!(UartWriter, "[SMP] dtb cpu nodes={}", topo.cpu_count);

        let primary_mpidr = crate::arch::aarch64::cpu::current_mpidr();
        let mut primary_index = None;
        for i in 0..topo.cpu_count.min(SMP_MAX_CORES) {
            if topo.mpidrs[i] == primary_mpidr {
                primary_index = Some(i);
                break;
            }
        }
        if let Some(idx) = primary_index {
            if idx != 0 {
                topo.mpidrs.swap(0, idx);
            }
        } else if topo.cpu_count < SMP_MAX_CORES {
            for i in (0..topo.cpu_count).rev() {
                topo.mpidrs[i + 1] = topo.mpidrs[i];
            }
            topo.mpidrs[0] = primary_mpidr;
            topo.cpu_count += 1;
        } else {
            topo.mpidrs[0] = primary_mpidr;
        }
        topo.cpu_count = topo.cpu_count.clamp(1, SMP_MAX_CORES);
        if topo.psci_method.is_none() {
            topo.psci_method = Some(crate::arch::aarch64::fdt::PsciMethod::Hvc);
            let _ = writeln!(
                UartWriter,
                "[SMP][WARN] dtb missing /psci method, fallback to {:?}",
                topo.psci_method
            );
        }
        topo.from_boot_pointer = source != "dram-scan";
        BOOT_TOPOLOGY_FROM_DTB.store(true, Ordering::Release);
        topo
    }
}

unsafe extern "C" {
    static __aarch64_secondary_entry: u8;
}

unsafe fn psci_cpu_on(
    method: crate::arch::aarch64::fdt::PsciMethod,
    target_mpidr: u64,
    entry: u64,
    context: u64,
) -> i64 {
    unsafe {
        let mut x0 = 0xC400_0003u64; // PSCI v0.2+ CPU_ON (64-bit)
        match method {
            crate::arch::aarch64::fdt::PsciMethod::Hvc => {
                asm!(
                    "hvc #0",
                    inlateout("x0") x0,
                    in("x1") target_mpidr,
                    in("x2") entry,
                    in("x3") context,
                    options(nostack, preserves_flags)
                );
            }
            crate::arch::aarch64::fdt::PsciMethod::Smc => {
                asm!(
                    "smc #0",
                    inlateout("x0") x0,
                    in("x1") target_mpidr,
                    in("x2") entry,
                    in("x3") context,
                    options(nostack, preserves_flags)
                );
            }
        }
        x0 as i64
    }
}

fn secondary_stack_top(core_id: usize) -> u64 {
    el1_stack_layout()
        .normal_bounds(core_id)
        .expect("secondary core has no owned EL1 stack")
        .1
}

#[inline(always)]
pub(super) fn kernel_virt_to_phys(addr: u64) -> u64 {
    if addr >= KERNEL_PHYS_OFFSET {
        addr - KERNEL_PHYS_OFFSET
    } else {
        addr
    }
}

#[inline(always)]
fn secondary_state_load(core_id: usize) -> u32 {
    SECONDARY_BOOT_STATE.get(core_id).map_or(
        super::secondary_dispatch_core::CANCELLED,
        SecondaryLaunch::state,
    )
}

fn publish_scheduler_dispatch_ready_after_boot_frontier() {
    assert_eq!(crate::arch::aarch64::cpu::current_core_id(), 0);
    assert!(crate::proc::current_pid_for_core(0).is_some());
    let (bitmap, generation) = crate::arch::aarch64::cpu::online_cpu_topology_snapshot();
    crate::proc::image_replacement_observer::timing::cpu_boot_ready(bitmap, generation);
    assert!(!SCHEDULER_DISPATCH_READY.swap(true, Ordering::AcqRel));
}

/// The only EL1 instruction range admitted as the one-shot secondary park.
/// Initialization, other kernel frames and later EL1 work are not idle.
pub(crate) fn try_claim_secondary_idle_dispatch(
    core: usize,
    origin_spsr: u64,
    origin_elr: u64,
) -> Option<super::secondary_dispatch_core::ParkedDispatch<'static>> {
    unsafe extern "C" {
        static __kagiroi_secondary_idle_loop_begin: u8;
        static __kagiroi_secondary_idle_loop_end: u8;
    }
    let start = core::ptr::addr_of!(__kagiroi_secondary_idle_loop_begin) as u64;
    let end = core::ptr::addr_of!(__kagiroi_secondary_idle_loop_end) as u64;
    let raw_ttbr = unsafe { crate::arch::aarch64::paging::read_ttbr0() };
    SECONDARY_PARKED.get(core)?.try_claim(
        core,
        crate::arch::aarch64::cpu::current_core_id(),
        raw_ttbr,
        crate::proc::current_pid_for_core(core).unwrap_or(0),
        origin_spsr,
        start <= origin_elr && origin_elr < end,
        SCHEDULER_DISPATCH_READY.load(Ordering::Acquire),
        secondary_state_load(core) == ACCEPTED,
    )
}

fn idle_loop_bounds() -> (u64, u64) {
    unsafe extern "C" {
        static __kagiroi_secondary_idle_loop_begin: u8;
        static __kagiroi_secondary_idle_loop_end: u8;
    }
    (
        core::ptr::addr_of!(__kagiroi_secondary_idle_loop_begin) as u64,
        core::ptr::addr_of!(__kagiroi_secondary_idle_loop_end) as u64,
    )
}

/// Arms this core's re-armable retirement park. The caller has cleared
/// current and installed the permanent parked root; the returned address is
/// the EL1 idle loop the IRQ return resumes into.
pub(crate) fn arm_retirement_park(core: usize) -> Option<u64> {
    let raw_ttbr = unsafe { crate::arch::aarch64::paging::read_ttbr0() };
    RETIREMENT_PARKED
        .get(core)?
        .arm(raw_ttbr)
        .then(|| idle_loop_bounds().0)
}

/// A secondary still in its one-shot launch park keeps its boot TTBR0 and so
/// cannot record parked quiescence. When a published epoch asks for it, the
/// same idle loop moves to the retirement park: launch custody is consumed,
/// the permanent user-free root installed and the re-armable park armed.
pub(crate) fn convert_secondary_park_for_retirement(
    core: usize,
    origin_spsr: u64,
    origin_elr: u64,
) -> bool {
    let Some(launch) = try_claim_secondary_idle_dispatch(core, origin_spsr, origin_elr) else {
        return false;
    };
    if !crate::arch::aarch64::paging::install_parked_ttbr0_for_idle_core() {
        return false;
    }
    if arm_retirement_park(core).is_none() {
        // The boot root is gone; the launch custody can no longer be resumed.
        boot_reject(crate::stop::BootStopReason::SecondaryRejected);
    }
    launch.commit_after_actual_dispatch();
    true
}

/// The same idle instruction range, entered by a retirement park instead of
/// the one-shot secondary launch.
pub(crate) fn try_claim_retirement_parked_dispatch(
    core: usize,
    origin_spsr: u64,
    origin_elr: u64,
) -> Option<super::secondary_dispatch_core::RetirementParkedDispatch<'static>> {
    let (start, end) = idle_loop_bounds();
    let raw_ttbr = unsafe { crate::arch::aarch64::paging::read_ttbr0() };
    RETIREMENT_PARKED.get(core)?.try_claim(
        core,
        crate::arch::aarch64::cpu::current_core_id(),
        raw_ttbr,
        crate::proc::current_pid_for_core(core).unwrap_or(0),
        origin_spsr,
        start <= origin_elr && origin_elr < end,
        SCHEDULER_DISPATCH_READY.load(Ordering::Acquire),
    )
}

// A standalone, single assembly definition gives the real EL1 WFI origin
// exact symbol bounds without named labels inside duplicable inline asm.
global_asm!(
    r#".pushsection .text.secondary_idle_loop, "ax""#,
    ".balign 4",
    ".global __kagiroi_secondary_idle_loop",
    ".type __kagiroi_secondary_idle_loop, %function",
    "__kagiroi_secondary_idle_loop:",
    ".global __kagiroi_secondary_idle_loop_begin",
    "__kagiroi_secondary_idle_loop_begin:",
    "2: wfi",
    "b 2b",
    ".global __kagiroi_secondary_idle_loop_end",
    "__kagiroi_secondary_idle_loop_end:",
    ".size __kagiroi_secondary_idle_loop, . - __kagiroi_secondary_idle_loop",
    ".popsection",
);
#[inline(never)]
fn secondary_idle_loop() -> ! {
    unsafe extern "C" {
        fn __kagiroi_secondary_idle_loop() -> !;
    }
    crate::stop::stamp_progress(abi::stop_record::ProgressPhase::Idle, None);
    enable_interrupts();
    // The actual secondary has armed Parked custody and does not return to
    // initialization. Only IRQs with ELR inside these two WFI/branch words
    // can transform this EL1 origin into a selected EL0 context.
    unsafe { __kagiroi_secondary_idle_loop() }
}

fn rejected_secondary_park() -> ! {
    boot_reject(crate::stop::BootStopReason::SecondaryRejected)
}

/// Boot cannot continue; the core stops through the single primitive.
#[track_caller]
fn boot_reject(reason: crate::stop::BootStopReason) -> ! {
    crate::stop::kernel_stop(abi::stop_record::StopClass::BootReject, reason, &[])
}

unsafe fn bring_up_secondary_cores(topo: &crate::arch::aarch64::fdt::CpuTopology) {
    unsafe {
        crate::arch::aarch64::cpu::clear_online_except_bsp()
            .expect("BSP topology reset must remain representable");
        crate::arch::aarch64::cpu::mark_core_online(0)
            .expect("BSP topology incarnation must remain representable");
        crate::arch::aarch64::cpu::set_core_mpidr(0, topo.mpidrs[0]);
        crate::arch::aarch64::cpu::set_desired_cpu_count(topo.cpu_count);
        assert!(SECONDARY_BOOT_STATE[0].begin_once());
        assert!(SECONDARY_BOOT_STATE[0].publish_ready());
        assert_eq!(
            SECONDARY_BOOT_STATE[0].admit_ready_with(|| Ok::<_, ()>(())),
            Ok(true)
        );

        let mut method = topo.psci_method.expect("checked before");
        let entry = kernel_virt_to_phys((&__aarch64_secondary_entry as *const u8) as u64);
        let mut online = 1usize;
        let _ = writeln!(
            UartWriter,
            "[SMP] CPU_ON entry=0x{:x} method={:?}",
            entry, method
        );

        let boot_ctx_base = core::ptr::addr_of_mut!(SECONDARY_BOOT_CTX).cast::<SecondaryBootCtx>();
        for (core, mpidr) in topo
            .mpidrs
            .iter()
            .copied()
            .enumerate()
            .take(topo.cpu_count)
            .skip(1)
        {
            if mpidr == 0 {
                let _ = writeln!(
                    UartWriter,
                    "[SMP][WARN] skip core={} mpidr=0x0 (invalid topology)",
                    core
                );
                continue;
            }
            let _ = writeln!(UartWriter, "[SMP] CPU_ON core={} mpidr=0x{:x}", core, mpidr);
            let stack_top = kernel_virt_to_phys(secondary_stack_top(core));
            let boot_ctx = boot_ctx_base.add(core);
            boot_ctx.write(SecondaryBootCtx {
                stack_top,
                core_id: core as u64,
            });
            let context = core as u64;
            crate::arch::aarch64::cpu::cache_clean_range(
                boot_ctx.cast::<u8>(),
                core::mem::size_of::<SecondaryBootCtx>(),
            );
            assert!(SECONDARY_BOOT_STATE[core].begin_once());
            let mut ret = psci_cpu_on(method, mpidr, entry, context);
            if ret == -1 {
                let alt = match method {
                    crate::arch::aarch64::fdt::PsciMethod::Hvc => {
                        crate::arch::aarch64::fdt::PsciMethod::Smc
                    }
                    crate::arch::aarch64::fdt::PsciMethod::Smc => {
                        crate::arch::aarch64::fdt::PsciMethod::Hvc
                    }
                };
                let retry = psci_cpu_on(alt, mpidr, entry, context);
                if retry == 0 {
                    method = alt;
                    super::machine_power::set_psci_conduit(method);
                    let _ = writeln!(
                        UartWriter,
                        "[SMP][WARN] switched PSCI method to {:?}",
                        method
                    );
                }
                ret = retry;
            }
            if ret != 0 {
                assert!(SECONDARY_BOOT_STATE[core].cancel_unaccepted());
                let _ = writeln!(
                    UartWriter,
                    "[SMP][WARN] CPU_ON failed core={} mpidr=0x{:x} ret={}",
                    core, mpidr, ret
                );
                continue;
            }
            // Some virtualized PSCI implementations require an event to release secondary cores.
            asm!("sev", options(nostack, preserves_flags));

            let start_tick = crate::arch::aarch64::tick_count();
            let timeout_ticks = 500u64;
            let mut ack_online = false;
            while crate::arch::aarch64::tick_count().wrapping_sub(start_tick) < timeout_ticks {
                if SECONDARY_BOOT_STATE[core]
                    .admit_ready_with(|| crate::arch::aarch64::cpu::mark_core_online(core))
                    .expect("BSP secondary online publication must remain representable")
                {
                    ack_online = true;
                    asm!("sev", options(nostack, preserves_flags));
                }
                let online_mask = crate::arch::aarch64::cpu::online_cpu_bitmap();
                if ack_online && (online_mask & (1u64 << core)) != 0 {
                    online += 1;
                    break;
                }
                core::hint::spin_loop();
            }
            if !ack_online {
                assert!(SECONDARY_BOOT_STATE[core].cancel_unaccepted());
            }
            let online_mask = crate::arch::aarch64::cpu::online_cpu_bitmap();
            if !ack_online || (online_mask & (1u64 << core)) == 0 {
                let _ = writeln!(
                    UartWriter,
                    "[SMP][WARN] core={} online wait timeout mpidr=0x{:x} timeout_ticks={} ack={} state={} mask=0x{:x}",
                    core,
                    mpidr,
                    timeout_ticks,
                    ack_online,
                    secondary_state_load(core),
                    online_mask
                );
            }
        }
        crate::arch::aarch64::cpu::set_desired_cpu_count(online.max(1));
        let _ = writeln!(
            UartWriter,
            "[SMP] online bitmap=0x{:x} cpus={}",
            crate::arch::aarch64::cpu::online_cpu_bitmap(),
            online
        );
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn aarch64_secondary_main(core_id: u64) -> ! {
    let idx = core_id as usize;
    if idx == 0 || idx >= SMP_MAX_CORES || core_id != idx as u64 {
        rejected_secondary_park();
    }
    let mpidr = crate::arch::aarch64::cpu::current_mpidr();
    crate::arch::aarch64::cpu::set_core_mpidr(idx, mpidr);

    unsafe { init_mmu_secondary() };
    // The first stamp of this core: the mirror is Normal memory now.
    crate::stop::stamp_progress(abi::stop_record::ProgressPhase::Boot, None);
    unsafe { enable_fp_simd_access() };

    unsafe { install_vectors() };
    unsafe { crate::arch::aarch64::enable_el0_cntvct() };
    if let Err(error) = unsafe { crate::arch::aarch64::gic::init_gic_secondary() } {
        let _ = SECONDARY_BOOT_STATE[idx].cancel_unaccepted();
        panic!("secondary GIC initialization failed: {:?}", error);
    }
    if !cfg!(feature = "aarch64-skip-timer") {
        crate::arch::aarch64::enable_timer(1000);
    }
    crate::proc::initialize_secondary_current_pid_empty(idx)
        .expect("secondary current PID slot must initialize exactly once");
    crate::arch::aarch64::cpu::sample_secondary_el0_features(idx);
    if !SECONDARY_BOOT_STATE[idx].publish_ready() {
        rejected_secondary_park();
    }
    loop {
        match secondary_state_load(idx) {
            ACCEPTED => break,
            super::secondary_dispatch_core::CANCELLED => rejected_secondary_park(),
            _ => unsafe { asm!("wfe", options(nostack, preserves_flags)) },
        }
    }
    let raw_ttbr = unsafe { crate::arch::aarch64::paging::read_ttbr0() };
    assert!(SECONDARY_PARKED[idx].arm_once(raw_ttbr));
    secondary_idle_loop();
}

pub(crate) fn kernel_main_inner() -> ! {
    unsafe {
        crate::arch::aarch64::init_uart();
    }
    // Install vectors before any DTB dereference so early aborts are observable.
    unsafe { install_vectors() };
    crate::arch::aarch64::timer::record_boot_origin();
    uart_puts("[INIT] Kagiroi aarch64 entry\n");
    unsafe { crate::arch::aarch64::cpu::init_primary_core_mapping_pre_mmu_once() };

    uart_puts("[INIT] VBAR installed\n");

    // Enable FP/SIMD at EL1/EL0 early to avoid traps under HVF.
    unsafe { enable_fp_simd_access() };
    uart_puts("[INIT] FP/SIMD enabled\n");

    unsafe { init_mmu() };
    crate::arch::aarch64::mem::enable_mmio_high_alias();
    uart_puts("[INIT] MMU enabled (identity + user slots)\n");
    // The first stamp of the boot core: the mirror is Normal memory now.
    crate::stop::stamp_progress(abi::stop_record::ProgressPhase::Boot, None);

    let cpu_topology = unsafe { load_cpu_topology_or_panic() };
    if BOOT_TOPOLOGY_FROM_DTB.load(Ordering::Acquire) {
        let dtb_size = BOOT_DTB_SIZE_RAW.load(Ordering::Acquire) as usize;
        let dtb = unsafe {
            core::slice::from_raw_parts(
                crate::arch::aarch64::phys_to_virt(boot_dtb_phys()),
                dtb_size,
            )
        };
        match unsafe { crate::arch::aarch64::pci::discover(dtb) } {
            Ok((count, extra_ram)) => {
                if AARCH64_RAM_MIB == 2048
                    && cpu_topology.from_boot_pointer
                    && let Some(range) = extra_ram
                {
                    // The BSP is the sole page-table writer, before user roots or secondaries exist.
                    unsafe { crate::arch::aarch64::paging::install_extra_dram(range) };
                    assert!(
                        EXTRA_RAM.publish(range),
                        "firmware RAM bank published twice"
                    );
                }
                let _ = writeln!(UartWriter, "[PCI diagnostic] discovered={}", count);
                crate::arch::aarch64::usb_xhci::init();
                #[cfg(kagiroi_linux_personality_active)]
                crate::arch::aarch64::fido_console::init();
            }
            Err(reason) => {
                let _ = writeln!(UartWriter, "[PCI diagnostic] unavailable={:?}", reason);
            }
        }
    }
    for core in 0..cpu_topology.cpu_count {
        crate::arch::aarch64::cpu::set_core_mpidr(core, cpu_topology.mpidrs[core]);
    }
    crate::arch::aarch64::cpu::set_desired_cpu_count(cpu_topology.cpu_count);
    if let Some(method) = cpu_topology.psci_method {
        super::machine_power::set_psci_conduit(method);
    }
    let _ = writeln!(
        UartWriter,
        "[SMP] dtb cpus={} method={:?} dtb=0x{:x}",
        cpu_topology.cpu_count,
        cpu_topology.psci_method,
        unsafe { boot_dtb_phys() }
    );

    unsafe { init_heap() };
    #[cfg(feature = "image-fill-diagnostic")]
    crate::memory::arch::fill_diagnostic::run_boot();
    crate::arch::aarch64::enable_log_ring();
    init_cap_secret_fallback_seed();
    uart_puts("[INIT] cap secret initialized (fallback mix)\n");
    crate::spec::enforce_spec_hash();
    crate::bootchk::log_ok("kernel-early", abi::bootchk::BOOTCHK_MASK_SPEC);
    crate::iommu::init();
    crate::bootchk::check_dma_ledger();

    // EventTx (doorbell token bucket) boot-time sanity check.
    {
        let owner_pid = crate::storage::ORCHESTRATOROS_PID;
        match crate::event::tx::selftest_quiet(owner_pid) {
            Ok((stats, third)) => {
                let ok = third == crate::event::tx::SignalOutcome::Suppressed
                    && stats.signals_total == 3
                    && stats.signals_suppressed == 1
                    && stats.signals_coalesced == 1
                    && stats.pending == 0;
                if ok {
                    crate::serial_println!(
                        "[EVENTTX] selftest ok total={} suppressed={} coalesced={}",
                        stats.signals_total,
                        stats.signals_suppressed,
                        stats.signals_coalesced
                    );
                } else {
                    crate::serial_println!(
                        "[EVENTTX][ERROR] selftest failed total={} suppressed={} coalesced={} pending={} third={:?}",
                        stats.signals_total,
                        stats.signals_suppressed,
                        stats.signals_coalesced,
                        stats.pending,
                        third
                    );
                    panic!("EventTx selftest failed");
                }
            }
            Err(err) => {
                crate::serial_println!("[EVENTTX][ERROR] selftest create failed err={:?}", err);
                panic!("EventTx selftest failed");
            }
        }
    }

    // Lease (deadline upcall + typestate) boot-time sanity check.
    {
        let now_tick = 1u64;
        match crate::cap::lease::selftest_quiet(now_tick) {
            Ok(()) => {
                crate::serial_println!("[LEASE] selftest ok");
            }
            Err(err) => {
                crate::serial_println!("[LEASE][ERROR] selftest failed err={:?}", err);
                panic!("Lease selftest failed");
            }
        }
    }

    if crate::arch::aarch64::timer::INIT_EL2_SETUP {
        let el = crate::arch::aarch64::current_el();
        if el >= 2 {
            unsafe { crate::arch::aarch64::setup_el2_for_timer() };
            uart_puts("[INIT] EL2 timer access enabled\n");
        } else {
            uart_puts("[INIT] EL2 timer setup skipped (EL1)\n");
        }
    }

    unsafe { crate::arch::aarch64::enable_el0_cntvct() };
    uart_puts("[INIT] EL0 CNTVCT/CNTPCT enabled\n");

    unsafe { init_gic() }.expect("boot CPU GIC initialization must complete before interrupts");
    uart_puts("[INIT] GIC init done\n");
    if cfg!(feature = "aarch64-skip-timer") {
        uart_puts("[INIT] timer skipped (aarch64-skip-timer)\n");
    } else {
        crate::arch::aarch64::enable_timer(1000);
        uart_puts("[INIT] timer enabled\n");
    }
    enable_interrupts();
    uart_puts("[INIT] interrupts enabled\n");
    if !BOOT_TOPOLOGY_FROM_DTB.load(Ordering::Acquire) {
        uart_puts("[SMP][WARN] secondary bring-up uses fallback topology\n");
    }
    if cpu_topology.cpu_count > 1 {
        unsafe {
            bring_up_secondary_cores(&cpu_topology);
        }
    } else {
        uart_puts("[SMP] secondary bring-up skipped (single core topology)\n");
    }
    crate::arch::aarch64::cpu::seal_boot_el0_features();
    crate::arch::aarch64::timer::seal_tick_counter_domain();

    if cfg!(feature = "include-linux-compat") {
        if embedded(LINUX_COMPAT_GUEST_ELF).len() < 64 {
            panic!("embedded LinuxCompat guest ELF is unavailable");
        }
        uart_puts("[INIT] user pair = orchestratoros + linux_compat_guest\n");
        unsafe { start_initial_lifecycle_pair_exact_v1() };
    }

    // Select the user image and, for fixed services, its exact reserved PID.
    // Dynamic hello_world keeps no publicly visible PID until its complete
    // initial Proc entry can be reserved below.
    let (elf, requested_boot_pid) = if cfg!(feature = "aarch64-run-orchestrator") {
        uart_puts("[INIT] user = orchestratoros\n");
        (
            crate::dev_hotload::orchestratoros_elf_or_panic(embedded(ORCHESTRATOROS_ELF)),
            Some(crate::storage::ORCHESTRATOROS_PID),
        )
    } else if cfg!(feature = "aarch64-run-displayos") {
        uart_puts("[INIT] user = displayos\n");
        (
            crate::dev_hotload::displayos_elf_or_panic(embedded(DISPLAYOS_ELF)),
            Some(crate::storage::DISPLAYOS_PID),
        )
    } else {
        uart_puts("[INIT] user = hello_world\n");
        (
            crate::dev_hotload::hello_world_elf_or_panic(embedded(HELLO_ELF)),
            None,
        )
    };

    if elf.len() < 64 {
        uart_puts("[WARN] user ELF not embedded (enable feature=include-displayos)\n");
        boot_reject(crate::stop::BootStopReason::UserElfMissing);
    }

    let mut unpublished_user_tables = match unsafe { crate::arch::aarch64::alloc_user_pagetables() }
    {
        Some(owner) => Some(owner),
        None => {
            uart_puts("[PANIC] failed to allocate user page tables\n");
            boot_reject(crate::stop::BootStopReason::UserPageTablesUnavailable);
        }
    };
    let user_tables = unpublished_user_tables
        .as_ref()
        .map(|owner| owner.tables())
        .unwrap_or_default();
    let Some((entry, stack_top)) = (unsafe {
        load_user_elf(
            elf,
            unpublished_user_tables
                .as_mut()
                .unwrap_or_else(|| panic!("boot initial-image page-table owner is absent")),
        )
    }) else {
        uart_puts("[PANIC] failed to load user ELF\n");
        boot_reject(crate::stop::BootStopReason::UserElfLoadFailed);
    };

    let boot_entry = crate::proc::ProcEntry {
        cr3_phys: user_tables.l0_phys,
        entry,
        stack: stack_top,
        l2_low_phys: user_tables.l2_low_phys,
        l2_userhi_phys: user_tables.l2_userhi_phys,
        l2_userhi13_phys: user_tables.l2_userhi13_phys,
        l2_private_phys: user_tables.l2_private_phys,
        creation_phase: abi::proc::ENV_CREATION_PHASE_CREATING,
        ..crate::proc::ProcEntry::new()
    };
    let unpublished_user_tables = unpublished_user_tables
        .unwrap_or_else(|| panic!("boot initial-image page-table owner is absent"));
    let mut registration = match requested_boot_pid {
        Some(pid) => crate::proc::reserve_exact_initial_image_registration(
            pid,
            boot_entry,
            unpublished_user_tables,
        ),
        None => crate::proc::reserve_dynamic_initial_image_registration(
            boot_entry,
            unpublished_user_tables,
        ),
    }
    .unwrap_or_else(|_| panic!("failed to reserve invisible boot initial image"));
    let boot_pid = registration.pid();
    {
        let bootinfo_storage =
            crate::arch::aarch64::paging::alloc_initial_bootinfo_block_2m_typed()
                .unwrap_or_else(|| panic!("bootinfo physical allocation failed"));
        let phys = bootinfo_storage.physical_start();
        let content_len = unsafe { setup_bootinfo(boot_pid, phys) };
        let content_digest =
            match crate::arch::aarch64::paging::unpublished_bootinfo_content_digest_v1(
                &bootinfo_storage,
                content_len,
            ) {
                Ok(digest) => digest,
                Err(_) => {
                    bootinfo_storage.reclaim_exact();
                    panic!("bootinfo content digest failed");
                }
            };
        let seal_result = match registration.unpublished_user_tables_mut() {
            Ok(owner) => {
                owner.seal_bootinfo_exact(boot_pid, bootinfo_storage, content_len, content_digest)
            }
            Err(_) => Err((
                crate::proc::bootinfo_seal::BootInfoSealRejectV1::InvalidIdentity,
                bootinfo_storage,
            )),
        };
        if let Err((_error, bootinfo_storage)) = seal_result {
            bootinfo_storage.reclaim_exact();
            panic!("bootinfo exact unpublished seal failed");
        }
    }
    crate::proc::initial_image::install_bootstrap_initial_image(registration)
        .unwrap_or_else(|_| panic!("failed to publish closed boot initial image"));
    let boot_info_ptr = BOOTINFO_UVA;

    crate::namespace::assign(boot_pid, abi::namespace::NamespaceConfig::root())
        .unwrap_or_else(|_| panic!("failed to bind boot namespace"));
    crate::sched::config::init_pid(boot_pid);
    let root_cap_seeded = {
        use crate::cap::resid::ResId;
        use abi::capability::CapabilityDomain;

        let root_res = ResId::make(abi::proc::ENV_ROOT_RESOURCE_TYPE, boot_pid);
        match crate::RES_TABLE.claim(root_res, boot_pid) {
            Ok(()) => {
                let rights_bits = abi::proc::ENV_ROOT_CAPABILITY_RIGHTS_V1;
                let cap = crate::cap::Capability {
                    res_id: root_res.0,
                    rights: rights_bits,
                    mac: crate::cap::make_mac(root_res.0, rights_bits),
                };
                let binding = crate::namespace::binding_or_unbound(boot_pid);
                if crate::cap::table::insert(boot_pid, cap, binding.pid, CapabilityDomain::PID)
                    .is_err()
                {
                    let _ = writeln!(
                        UartWriter,
                        "[ERROR] root cap seed insert failed pid={} res=0x{:08x}",
                        boot_pid, root_res.0
                    );
                    false
                } else {
                    let _ = writeln!(
                        UartWriter,
                        "[INIT] root cap seeded pid={} pid_ns=0x{:08x}",
                        boot_pid,
                        binding.pid.raw()
                    );
                    true
                }
            }
            Err(err) => {
                let _ = writeln!(
                    UartWriter,
                    "[ERROR] root cap seed failed pid={} res=0x{:08x} err={:?}",
                    boot_pid, root_res.0, err
                );
                false
            }
        }
    };
    if !root_cap_seeded {
        panic!("failed to seed boot root capability");
    }
    let spawn_endpoint_res =
        crate::cap::resid::ResId::try_make(abi::proc::SPAWN_ENDPOINT_RESOURCE_TYPE, boot_pid)
            .expect("boot PID must fit the spawn-endpoint resource payload");
    crate::RES_TABLE
        .claim(spawn_endpoint_res, boot_pid)
        .unwrap_or_else(|error| panic!("failed to preclaim boot spawn endpoint: {error:?}"));
    let spawn_endpoint_authority = crate::RES_TABLE
        .authority_snapshot_of(spawn_endpoint_res)
        .filter(|authority| {
            authority.meta.owner == boot_pid
                && authority.meta.generation != 0
                && authority.incarnation != 0
        })
        .unwrap_or_else(|| panic!("boot spawn endpoint authority was not published exactly"));
    let _ = spawn_endpoint_authority;

    crate::proc::initial_image::mark_initial_image_prepared(boot_pid, boot_entry.cr3_phys)
        .unwrap_or_else(|_| panic!("failed to seal boot initial-image preparation"));
    crate::proc::reserve_bootstrap_initial_image_commit(boot_pid, boot_entry.cr3_phys)
        .unwrap_or_else(|_| panic!("failed to reserve boot initial-image commit"));
    let committed_initial_image =
        crate::proc::initial_image::begin_initial_image_commit(boot_pid, boot_entry.cr3_phys)
            .unwrap_or_else(|_| panic!("failed to begin boot initial-image commit"))
            .finalize_dormant();
    let proc_suffix = match crate::proc::begin_initial_image_proc_commit_suffix(boot_pid) {
        Ok(proc_suffix) => proc_suffix,
        Err(_) => {
            committed_initial_image.quarantine_unknown_outcome();
            crate::proc::poison_creation(boot_pid);
            panic!("failed to commit boot Proc before lifecycle handoff");
        }
    };
    let bootstrap = committed_initial_image
        .into_bootstrap_typed()
        .unwrap_or_else(|committed| {
            committed.quarantine_unknown_outcome();
            panic!("boot initial image entered dynamic custody");
        });
    let admission_generation = bootstrap.admission_generation_exact();
    let admission = bootstrap
        .prepare_boot_service_admission_owner(proc_suffix, admission_generation, None)
        .unwrap_or_else(|_| panic!("failed to prepare typed boot-service admission"));
    let ready = bootstrap
        .handoff_boot_service_before_run_admission(admission)
        .unwrap_or_else(|_| panic!("failed to hand off typed boot-service admission"));
    ready.publish_infallible();

    let prepared_boot_dispatch =
        crate::arch::aarch64::usermode::context::prepare_boot_initial_dispatch(
            boot_pid,
            user_tables,
        )
        .unwrap_or_else(|_| panic!("failed to prepare exact boot initial dispatch"));
    if let Err(prepared_boot_dispatch) = prepared_boot_dispatch.commit_frontier() {
        drop(prepared_boot_dispatch);
        panic!("boot initial dispatch changed before its TTBR0 frontier");
    }

    let _ = writeln!(
        UartWriter,
        "[INIT] enter user entry=0x{:x} stack=0x{:x}\n",
        entry, stack_top
    );
    publish_scheduler_dispatch_ready_after_boot_frontier();
    unsafe { enter_user_mode(entry, stack_top, boot_info_ptr) };
}

#[cfg(not(test))]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let site = info.location().map_or_else(
        || crate::stop::StopSiteV1::caller(),
        |location| crate::stop::StopSiteV1::from_location(location),
    );
    let print = || {
        let _ = writeln!(UartWriter, "[PANIC] {info}");
    };
    let mut request = crate::stop::StopRequestV1::new(
        site,
        abi::stop_record::StopClass::Panic,
        crate::stop::RuntimeStopReason::Panic,
        &[],
    );
    request.after_record = Some(&print);
    crate::stop::kernel_stop_with(&request)
}

#[cfg(not(test))]
#[alloc_error_handler]
fn alloc_error(layout: core::alloc::Layout) -> ! {
    use crate::stop::{held, held_key as k};
    let last_nr = crate::arch::aarch64::syscall::LAST_SYSCALL_NR.load(Ordering::Relaxed);
    let last_pid = crate::arch::aarch64::syscall::LAST_SYSCALL_PID.load(Ordering::Relaxed);
    let held = [
        held(k::LAYOUT_SIZE, layout.size() as u64),
        held(k::LAYOUT_ALIGN, layout.align() as u64),
        held(k::SYSCALL, last_nr as u64),
        held(k::PID, last_pid as u64),
    ];
    // Heap statistics are serial-only text; the record never waits for the
    // allocator lock.
    let print = || {
        let stats = HEAP_ALLOCATOR.try_lock().map(|heap| heap.stats());
        let _ = writeln!(
            UartWriter,
            "[ALLOC-ERROR] layout={:?} heap={:?} last_syscall={} pid={}",
            layout, stats, last_nr, last_pid
        );
    };
    let mut request = crate::stop::StopRequestV1::new(
        crate::stop::StopSiteV1::caller(),
        abi::stop_record::StopClass::AllocError,
        crate::stop::RuntimeStopReason::AllocError,
        &held,
    );
    request.after_record = Some(&print);
    crate::stop::kernel_stop_with(&request)
}
