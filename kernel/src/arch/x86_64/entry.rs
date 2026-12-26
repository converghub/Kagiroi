use crate::arch::x86_64::paging;
use alloc::{boxed::Box, vec::Vec};
use bootloader_api::BootInfo;
use bootloader_api::config::{BootloaderConfig, Mapping};
use bootloader_api::entry_point;
use bootloader_api::info::{
    FrameBuffer, FrameBufferInfo, MemoryRegion, MemoryRegionKind, Optional,
};
use core::arch::asm;
use core::fmt::Write;
#[cfg(target_os = "none")]
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use linked_list_allocator::LockedHeap;
use spin::Once;
use x86_64::{
    PhysAddr, VirtAddr,
    instructions::random::RdRand,
    structures::paging::{FrameAllocator, Mapper, Page, PageTableFlags, Size4KiB},
};

// グローバルアロケータを定義
#[global_allocator]
static ALLOCATOR: LockedHeap = LockedHeap::empty();

// ヒープ領域のサイズと開始アドレス
// 重要: カーネルは任意のCR3（親/子）で割り込み処理を行うため、
//       すべてのアドレス空間で共通に共有される「高位ハーフ」へ配置する。
//       PML4インデックス 256..511 を共有する設計と整合。
const HEAP_START: usize = 0xFFFF_FF00_0000_0000; // 高位ハーフの固定帯
// Per-frame provenance and rollback custody for the initial services coexist
// until publication. Their metadata is allocated from this boot-time heap.
const HEAP_SIZE: usize = 32 * 1024 * 1024;

// allocエラーハンドラーを実装
#[cfg(target_os = "none")]
#[alloc_error_handler]
fn alloc_error_handler(layout: alloc::alloc::Layout) -> ! {
    panic!("allocation error: {:?}", layout)
}

use crate::arch::x86_64::core_state::{CORES, CoreState};
use crate::drivers::{framebuffer_logger::FB_LOGGER, log::init_logger};
use crate::serial_println;
use crate::{RES_TABLE, memory};

pub static BOOTLOADER_CONFIG: BootloaderConfig = {
    let mut c = BootloaderConfig::new_default();
    // The paired initial-generation transaction runs on the boot stack. Its
    // debug build alone has a 156 KiB frame before the nested checks.
    c.kernel_stack_size = 512 * 1024;
    c.mappings.physical_memory = Some(Mapping::Dynamic);
    c
};

static BOOT_INFO_PTR: AtomicU64 = AtomicU64::new(0);

pub(crate) fn boot_info_ptr() -> &'static mut BootInfo {
    let ptr = BOOT_INFO_PTR.load(AtomicOrdering::Acquire);
    assert!(ptr != 0, "BOOT_INFO_PTR not initialized");
    unsafe { &mut *(ptr as *mut BootInfo) }
}

fn set_boot_info_ptr(boot_info: &'static mut BootInfo) {
    let ptr = boot_info as *mut BootInfo as u64;
    BOOT_INFO_PTR.store(ptr, AtomicOrdering::Release);
}

// メモリマップをグローバルに保持
pub static MEMORY_REGIONS: crate::sync::Mutex<Option<&'static [MemoryRegion]>> =
    crate::sync::Mutex::new(None);
// グローバルなフレームアロケータを保持
pub static FRAME_ALLOCATOR: crate::sync::Mutex<
    Option<crate::arch::x86_64::paging::SimpleFrameAllocator<'static>>,
> = crate::sync::Mutex::new(None);

// スレッドセーフなブート情報構造体
#[derive(Debug)]
pub struct KagiroidBootInfo {
    pub physical_memory_offset: u64,
    pub memory_regions: Vec<MemoryRegion>,
    pub rsdp_addr: Option<u64>,
    pub framebuffer: Option<FramebufferDesc>,
}

impl KagiroidBootInfo {
    pub fn new(boot_info: &bootloader_api::BootInfo) -> Self {
        let framebuffer = boot_info.framebuffer.as_ref().and_then(|fb| {
            let info = fb.info();
            let len = info.byte_len as u64;
            if len == 0 {
                None
            } else {
                let start = fb.buffer().as_ptr() as u64;
                Some(FramebufferDesc {
                    phys_start: start,
                    phys_end: start.saturating_add(len),
                    info,
                })
            }
        });
        Self {
            physical_memory_offset: boot_info
                .physical_memory_offset
                .into_option()
                .expect("physical memory offset not provided by bootloader"),
            memory_regions: boot_info.memory_regions.iter().cloned().collect(),
            rsdp_addr: boot_info.rsdp_addr.into_option(),
            framebuffer,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FramebufferDesc {
    pub phys_start: u64,
    pub phys_end: u64,
    pub info: FrameBufferInfo,
}

// スレッドセーフな静的変数として定義
pub static BOOT_INFO: Once<KagiroidBootInfo> = Once::new();

// Stores the kernel's own CR3 physical address captured at boot.
// Used to temporarily switch to a known-good page table while performing
// page table edits for other address spaces.
pub static KERNEL_CR3_PHYS: AtomicU64 = AtomicU64::new(0);

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => ($crate::drivers::serial::_print(format_args!($($arg)*)));
}

#[macro_export]
macro_rules! println {
    () => ($crate::print!("\n"));
    ($($arg:tt)*) => ($crate::print!("{}\n", format_args!($($arg)*)));
}

#[macro_export]
macro_rules! early_print {
    ($($arg:tt)*) => ({
        $crate::arch::x86_64::entry::_early_print(format_args!($($arg)*))
    });
}

#[macro_export]
macro_rules! early_println {
    () => ($crate::early_print!("\n"));
    ($($arg:tt)*) => ({
        $crate::early_print!("{}\n", format_args!($($arg)*))
    });
}

// シリアルポートを初期化する関数
unsafe fn init_early_serial() {
    unsafe {
        let base_port: u16 = 0x3F8;

        // 割り込みを無効化
        asm!("out dx, al", in("dx") (base_port + 1), in("al") 0_u8);

        // ボーレートの設定
        asm!("out dx, al", in("dx") (base_port + 3), in("al") 0x80_u8); // DLAB設定
        asm!("out dx, al", in("dx") base_port, in("al") 0x03_u8); // 38400bps
        asm!("out dx, al", in("dx") (base_port + 1), in("al") 0_u8);

        // 8ビット、ノーパリティ、1ストップビット
        asm!("out dx, al", in("dx") (base_port + 3), in("al") 0x03_u8);

        // FIFOを有効化
        asm!("out dx, al", in("dx") (base_port + 2), in("al") 0xC7_u8);

        // テスト出力
        early_print!("Serial port initialized\n");
    }
}

// 直接シリアルポートに書き込む関数
unsafe fn write_serial(c: u8) {
    unsafe {
        let port: u16 = 0x3F8;
        // 送信バッファが空になるのを待つ
        loop {
            let status: u8;
            asm!("in al, dx", out("al") status, in("dx") (port + 5));
            if status & 0x20 != 0 {
                break;
            }
            // ウェイト
            for _ in 0..1000 {
                asm!("nop");
            }
        }
        asm!("out dx, al", in("dx") port, in("al") c);
    }
}

#[inline]
fn cpuid(eax_in: u32, ecx_in: u32) -> (u32, u32, u32, u32) {
    let eax: u32;
    let ebx: u32;
    let ecx: u32;
    let edx: u32;
    unsafe {
        asm!(
            "mov {tmp:r}, rbx",
            "cpuid",
            "xchg {tmp:r}, rbx",
            tmp = out(reg) ebx,
            inout("eax") eax_in => eax,
            inout("ecx") ecx_in => ecx,
            out("edx") edx,
        );
    }
    (eax, ebx, ecx, edx)
}

fn estimate_tsc_hz() -> Option<u64> {
    let (max_leaf, _, _, _) = cpuid(0, 0);
    if max_leaf >= 0x15 {
        let (denom, numer, crystal, _) = cpuid(0x15, 0);
        if denom != 0 && numer != 0 {
            if crystal != 0 {
                let hz = (crystal as u64)
                    .saturating_mul(numer as u64)
                    .saturating_div(denom as u64);
                if hz > 0 {
                    return Some(hz);
                }
            }
        }
    }
    if max_leaf >= 0x16 {
        let (base_mhz, _, _, _) = cpuid(0x16, 0);
        if base_mhz != 0 {
            return Some((base_mhz as u64).saturating_mul(1_000_000));
        }
    }
    None
}

#[derive(Clone, Copy)]
enum LapicCalibSource {
    Tsc,
    Pit,
}

impl LapicCalibSource {
    fn label(self) -> &'static str {
        match self {
            LapicCalibSource::Tsc => "tsc",
            LapicCalibSource::Pit => "pit",
        }
    }
}

#[derive(Clone, Copy)]
struct LapicCalib {
    init: u32,
    source: LapicCalibSource,
}

fn calibrate_lapic_timer_init(divide: u32, target_hz: u32) -> Option<LapicCalib> {
    if target_hz == 0 {
        return None;
    }
    if let Some(tsc_hz) = estimate_tsc_hz() {
        let sample_ms: u64 = 20;
        let sample_tsc = tsc_hz.saturating_mul(sample_ms) / 1000;
        if sample_tsc != 0 {
            use crate::arch::x86_64::lapic;
            let max_count = u32::MAX;
            lapic::init_timer_oneshot(32u8, divide, max_count);
            let start = unsafe { core::arch::x86_64::_rdtsc() as u64 };
            while unsafe { core::arch::x86_64::_rdtsc() as u64 }.wrapping_sub(start) < sample_tsc {
                core::hint::spin_loop();
            }
            let cur = lapic::timer_current();
            let elapsed = max_count.wrapping_sub(cur);
            if elapsed != 0 {
                let denom = sample_ms.saturating_mul(target_hz as u64);
                if denom != 0 {
                    let init = (elapsed as u64)
                        .saturating_mul(1000)
                        .saturating_div(denom)
                        .max(1);
                    return Some(LapicCalib {
                        init: init.min(u32::MAX as u64) as u32,
                        source: LapicCalibSource::Tsc,
                    });
                }
            }
        }
    }
    calibrate_lapic_timer_init_with_pit(divide, target_hz)
}

fn calibrate_lapic_timer_init_with_pit(divide: u32, target_hz: u32) -> Option<LapicCalib> {
    const PIT_HZ: u64 = 1_193_182;
    const SAMPLE_MS: u64 = 20;
    const PIT_SPIN_LIMIT: u32 = 50_000_000;
    if target_hz == 0 {
        return None;
    }
    let mut pit_count = PIT_HZ.saturating_mul(SAMPLE_MS).saturating_div(1000);
    if pit_count == 0 {
        pit_count = 1;
    } else if pit_count > 0xFFFF {
        pit_count = 0xFFFF;
    }

    use crate::arch::x86_64::lapic;
    use x86_64::instructions::port::Port;

    let mut cmd = Port::<u8>::new(0x43);
    let mut ch2 = Port::<u8>::new(0x42);
    let mut port61 = Port::<u8>::new(0x61);

    let prev61 = unsafe { port61.read() };
    let gate = (prev61 & !0x02) | 0x01;
    unsafe { port61.write(gate) };

    // PIT channel 2, access lo/hi, mode 0 (one-shot), binary
    unsafe { cmd.write(0b1011_0000) };
    unsafe { ch2.write((pit_count & 0xFF) as u8) };
    unsafe { ch2.write(((pit_count >> 8) & 0xFF) as u8) };

    let max_count = u32::MAX;
    lapic::init_timer_oneshot(32u8, divide, max_count);

    // Wait for OUT2 to go low then high, bounded.
    let mut spins = 0u32;
    while (unsafe { port61.read() } & 0x20) != 0 && spins < PIT_SPIN_LIMIT {
        spins = spins.wrapping_add(1);
        core::hint::spin_loop();
    }
    spins = 0;
    while (unsafe { port61.read() } & 0x20) == 0 && spins < PIT_SPIN_LIMIT {
        spins = spins.wrapping_add(1);
        core::hint::spin_loop();
    }

    unsafe { port61.write(prev61) };

    if spins >= PIT_SPIN_LIMIT {
        return None;
    }

    let cur = lapic::timer_current();
    let elapsed = max_count.wrapping_sub(cur);
    if elapsed == 0 {
        return None;
    }
    let denom = SAMPLE_MS.saturating_mul(target_hz as u64);
    if denom == 0 {
        return None;
    }
    let init = (elapsed as u64)
        .saturating_mul(1000)
        .saturating_div(denom)
        .max(1);
    Some(LapicCalib {
        init: init.min(u32::MAX as u64) as u32,
        source: LapicCalibSource::Pit,
    })
}

// シリアルポート用のWriter実装
struct SerialWriter;
static EARLY_SERIAL_LOCK: crate::sync::Mutex<()> = crate::sync::Mutex::new(());

impl Write for SerialWriter {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for byte in s.bytes() {
            unsafe {
                write_serial(byte);
            }
        }
        Ok(())
    }
}

pub(crate) fn _early_print(args: core::fmt::Arguments) {
    // dmesgリングにもミラー（heap不要; ログ収集のため）
    {
        struct RingW;
        impl core::fmt::Write for RingW {
            fn write_str(&mut self, s: &str) -> core::fmt::Result {
                crate::drivers::log::text_ring::append_bytes(s.as_bytes());
                Ok(())
            }
        }
        let _ = core::fmt::write(&mut RingW, args);
    }
    let _lock = EARLY_SERIAL_LOCK.lock();
    let mut writer = SerialWriter;
    writer.write_fmt(args).unwrap();
}

/// パニック時のハンドラ
#[cfg(target_os = "none")]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let site = info.location().map_or_else(
        || crate::stop::StopSiteV1::caller(),
        crate::stop::StopSiteV1::from_location,
    );
    let print = || {
        early_print!("[PANIC] Kernel panic occurred!\n");
        early_println!("[PANIC] {}\n", info);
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

/// Clear the framebuffer with black color
fn clear_framebuffer(fb: &mut FrameBuffer) {
    let info = fb.info();
    let buffer = fb.buffer_mut();

    early_print!("[DEBUG] Framebuffer details:\n");
    early_println!("[DEBUG] - Resolution: {}x{}", info.width, info.height);
    early_println!("[DEBUG] - Buffer size: {} bytes", buffer.len());
    early_println!("[DEBUG] - Stride: {} pixels", info.stride);
    early_println!("[DEBUG] - Bytes per pixel: {}", info.bytes_per_pixel);

    let expected_size = info.stride * info.height * info.bytes_per_pixel;
    early_println!("[DEBUG] - Expected buffer size: {} bytes", expected_size);

    if buffer.len() != expected_size {
        early_print!("[WARN] Buffer size mismatch! Using safe line-by-line clearing\n");
        let bytes_per_line = info.stride * info.bytes_per_pixel;
        let safe_lines = buffer.len() / bytes_per_line;

        for y in 0..safe_lines {
            let start = y * bytes_per_line;
            let end = start + bytes_per_line;
            if end <= buffer.len() {
                buffer[start..end].fill(0);
            }
        }
    } else {
        early_print!("[DEBUG] Buffer size matches, using direct clear\n");
        buffer.fill(0);
    }

    early_print!("[DEBUG] Framebuffer clear completed\n");
}

fn draw_boot_progress_direct(
    framebuffer: &mut Optional<FrameBuffer>,
    stage: crate::boot_progress::BootProgressStage,
) {
    if let Optional::Some(fb) = framebuffer {
        crate::boot_progress::draw_direct(fb, stage);
    }
}

/// カーネルやブートローダが使っている領域の最大 end アドレスを取得するヘルパー関数
fn get_kernel_max_end(regions: &[MemoryRegion]) -> u64 {
    early_println!("[DEBUG] Calculating kernel end address...");
    let mut max_addr = 0u64;
    for region in regions {
        /*
        early_println!(
            "[DEBUG] Examining region: {:?} ({:#x}..{:#x})",
            region.kind,
            region.start,
            region.end
        );
        */

        if region.kind != MemoryRegionKind::Usable {
            if matches!(region.kind, MemoryRegionKind::UnknownUefi(_)) {
                early_println!(
                    "[DEBUG] Skipping UnknownUefi region: {:#x}..{:#x}",
                    region.start,
                    region.end
                );
                continue;
            }

            early_println!(
                "[DEBUG] Found non-usable region: {:?} ({:#x}..{:#x})",
                region.kind,
                region.start,
                region.end
            );

            if region.end > max_addr {
                max_addr = region.end;
                early_println!(
                    "[DEBUG] Updated max_addr to {:#x} from region {:?}",
                    max_addr,
                    region.kind
                );
            }
        }
    }
    early_println!("[DEBUG] Final kernel_end: {:#x}", max_addr);
    max_addr
}

/// カーネルの初期化を行います。
fn init(boot_info: &'static mut BootInfo) -> Option<FrameBufferInfo> {
    // Initialize serial port for early debugging
    crate::drivers::serial::init_serial();
    early_print!("[INIT] Starting kernel initialization\n");

    let mut boot_progress_panel_started = false;
    if let Optional::Some(fb) = &mut boot_info.framebuffer {
        clear_framebuffer(fb);
        crate::boot_progress::draw_direct(fb, crate::boot_progress::BootProgressStage::KernelEntry);
        boot_progress_panel_started = true;
    }

    // Generate capability secret using CPU RNG
    {
        let mut seed = [0u8; 32];
        if let Some(rng) = RdRand::new() {
            for chunk in seed.chunks_mut(8) {
                if let Some(val) = rng.get_u64() {
                    chunk.copy_from_slice(&val.to_le_bytes());
                }
            }
        } else {
            // フォールバック: RDRANDが使えない環境では、TSC/CR3/各種ポインタなどを混ぜる
            use x86_64::registers::control::Cr3;
            let t0 = unsafe { core::arch::x86_64::_rdtsc() } as u64;
            let (cr3, _) = Cr3::read();
            let cr3p = cr3.start_address().as_u64();
            let bi_ptr = boot_info as *const _ as u64;
            let sp: u64 = unsafe {
                let x: u64;
                core::arch::asm!(
                    "mov {}, rsp",
                    lateout(reg) x,
                    options(nomem, nostack, preserves_flags)
                );
                x
            };
            let mix = t0 ^ cr3p ^ bi_ptr ^ sp ^ 0xA5A5_5A5A_F00D_CAFEu64;
            seed[0..8].copy_from_slice(&t0.to_le_bytes());
            seed[8..16].copy_from_slice(&cr3p.to_le_bytes());
            seed[16..24].copy_from_slice(&bi_ptr.to_le_bytes());
            let rot = (t0 & 63) as u32;
            seed[24..32].copy_from_slice(&mix.rotate_left(rot).to_le_bytes());
            early_println!("[INFO] Using fallback entropy for capability secret");
        }
        crate::cap::init_secret(&seed);
    }
    draw_boot_progress_direct(
        &mut boot_info.framebuffer,
        crate::boot_progress::BootProgressStage::CapabilitySeed,
    );

    // メモリマップを保存（ユーザ空間CR3でも参照できるようカーネルヒープへコピー）
    let boot_regions: &'static [MemoryRegion] = boot_info.memory_regions.as_ref();
    {
        let mut guard = MEMORY_REGIONS.lock();
        *guard = Some(boot_regions);
    }
    early_print!("[INFO] Memory map stored successfully\n");
    draw_boot_progress_direct(
        &mut boot_info.framebuffer,
        crate::boot_progress::BootProgressStage::MemoryMap,
    );

    early_println!(
        "[DEBUG] Memory map contains {} regions (boot-verbose disabled)",
        boot_regions.len()
    );

    // ヒープ初期化前のデバッグ出力
    early_println!(
        "[DEBUG] Physical memory offset: {:#x}",
        boot_info.physical_memory_offset.into_option().unwrap_or(0)
    );
    early_println!("[DEBUG] Before heap initialization");
    early_println!(
        "[DEBUG] Initializing heap at {:#x} with size {} bytes",
        HEAP_START,
        HEAP_SIZE
    );

    let heap_start_page =
        Page::<Size4KiB>::containing_address(VirtAddr::new_truncate(HEAP_START as u64));
    let heap_end_page = Page::<Size4KiB>::containing_address(VirtAddr::new_truncate(
        (HEAP_START + HEAP_SIZE - 1) as u64,
    ));
    let page_range = Page::<Size4KiB>::range_inclusive(heap_start_page, heap_end_page);
    let num_pages = page_range.count();

    early_println!("[DEBUG] Heap requires {} pages", num_pages);
    early_println!(
        "[DEBUG] Heap page range: 0x{:x} - 0x{:x}",
        heap_start_page.start_address().as_u64(),
        heap_end_page.start_address().as_u64() + 0x1000
    );

    let physical_memory_offset = VirtAddr::new_truncate(
        boot_info
            .physical_memory_offset
            .into_option()
            .expect("physical memory offset not provided by bootloader"),
    );
    crate::arch::x86_64::paging::install_boot_physical_window(physical_memory_offset);
    early_println!(
        "[DEBUG] Using physical memory offset: {:#x}",
        physical_memory_offset.as_u64()
    );

    let bsp_apic_id = crate::arch::x86_64::cpu::current_apic_id_v1()
        .expect("x2APIC mode is unsupported by the x86_64 backend");
    crate::arch::x86_64::cpu::initialize_bsp_topology_v1(bsp_apic_id)
        .expect("BSP APIC identity must fit the bounded per-CPU topology");

    unsafe {
        let mut mapper = crate::arch::x86_64::paging::init(physical_memory_offset);
        let bootstrap_root = {
            use x86_64::registers::control::Cr3;
            Cr3::read().0.start_address().as_u64()
        };
        KERNEL_CR3_PHYS.store(bootstrap_root, AtomicOrdering::Release);
        let bootstrap_page_tables =
            crate::arch::x86_64::paging::acquire_kernel_page_table_mutation_authority_v1(&[
                (0, 0x10_0000),
                (HEAP_START as u64, HEAP_SIZE as u64),
            ])
            .expect("failed to acquire bootstrap page-table authority");

        // メモリ領域の参照を取得
        let guard = MEMORY_REGIONS.lock();
        let memory_regions = guard.as_ref().expect("memory regions not initialized");

        // カーネル終端アドレスを取得
        let kernel_end = get_kernel_max_end(memory_regions);
        early_println!("[DEBUG] Kernel end address: 0x{:x}", kernel_end);

        // 低位の Usable 領域 (0〜1MiB) は AP トランポリンやブートローダ残骸と重なるため除外。
        // さらにカーネル終端より前を指さないよう上限をかけて、必ず高位の安全な領域から
        // フレームを切り出す。
        let low_guard: u64 = 0x10_0000; // 1MiB
        let allocator_start = memory_regions
            .iter()
            .filter(|r| r.kind == MemoryRegionKind::Usable && r.end > low_guard)
            .map(|r| core::cmp::max(r.start, low_guard))
            .min()
            .unwrap_or_else(|| core::cmp::max(kernel_end, low_guard));
        early_println!(
            "[DEBUG] Frame allocator start address: 0x{:x}",
            allocator_start
        );

        let mut frame_allocator =
            crate::arch::x86_64::paging::SimpleFrameAllocator::new(allocator_start, memory_regions);

        // 低メモリ (0-1MiB) を恒等写像して AP トランポリン等を保護
        crate::arch::x86_64::paging::identity_map_low_1m(
            &bootstrap_page_tables,
            bootstrap_root,
            &mut mapper,
            &mut frame_allocator,
        );

        // ヒープの初期化
        if let Err(e) = init_heap(
            &bootstrap_page_tables,
            bootstrap_root,
            &mut mapper,
            &mut frame_allocator,
        ) {
            panic!("Failed to initialize heap: {}", e);
        }

        // 未使用物理ページをリソーステーブルへ登録
        let registered = memory::arch::x86_64::reserve_boot_pfns(&RES_TABLE, &mut frame_allocator);
        early_println!("[DEBUG] Registered {} free pages", registered);

        // グローバルフレームアロケータに保存
        *FRAME_ALLOCATOR.lock() = Some(frame_allocator);
    }

    // ヒープが初期化できたので、メモリマップをカーネルヒープ上に複製して保持し直す
    if let Some(heap_regions) = {
        let guard = MEMORY_REGIONS.lock();
        guard.as_ref().map(|existing| {
            let mut vec: Vec<MemoryRegion> = Vec::with_capacity(existing.len());
            vec.extend_from_slice(existing);
            Box::leak(vec.into_boxed_slice())
        })
    } {
        early_println!(
            "[DEBUG] Memory regions relocated to heap @{:p}",
            heap_regions
        );
        *MEMORY_REGIONS.lock() = Some(heap_regions);
        if let Some(fa_opt) = FRAME_ALLOCATOR.lock().as_mut() {
            fa_opt.memory_regions = heap_regions;
        }
    }

    // Capture and store the kernel's CR3 physical frame for later PT operations.
    {
        use x86_64::registers::control::Cr3;
        let (cur, _) = Cr3::read();
        let cr3_phys = cur.start_address().as_u64();
        KERNEL_CR3_PHYS.store(cr3_phys, AtomicOrdering::SeqCst);
        crate::arch::x86_64::execution::initialize_current_execution_empty_v1(0, cr3_phys)
            .expect("BSP current execution identity must start at the exact kernel CR3");
        early_println!("[INIT] Stored KERNEL_CR3_PHYS=0x{:x}", cr3_phys);
    }

    early_print!("[DEBUG] After heap initialization\n");
    draw_boot_progress_direct(
        &mut boot_info.framebuffer,
        crate::boot_progress::BootProgressStage::Heap,
    );

    // BOOT_INFOを初期化（ヒープ初期化後）
    let boot_info_owned = unsafe { core::ptr::read(boot_info) };
    BOOT_INFO.call_once(|| KagiroidBootInfo::new(&boot_info_owned));
    early_print!("[DEBUG] BOOT_INFO initialized\n");
    draw_boot_progress_direct(
        &mut boot_info.framebuffer,
        crate::boot_progress::BootProgressStage::BootInfo,
    );

    // Phase 0.5: SPEC_HASH enforcement (fail-closed when fw_cfg provides a hash)
    crate::spec::enforce_spec_hash();
    crate::bootchk::log_ok("kernel-early", abi::bootchk::BOOTCHK_MASK_SPEC);

    // EventTx (doorbell token bucket) boot-time sanity check.
    // Keep it tiny and deterministic: no allocations, no high-frequency logs.
    {
        let owner_pid = crate::storage::DISPLAYOS_PID;
        match crate::event::tx::selftest_quiet(owner_pid) {
            Ok((stats, third)) => {
                let ok = third == crate::event::tx::SignalOutcome::Suppressed
                    && stats.signals_total == 3
                    && stats.signals_suppressed == 1
                    && stats.signals_coalesced == 1
                    && stats.pending == 0;
                if ok {
                    early_println!(
                        "[EVENTTX] selftest ok total={} suppressed={} coalesced={}",
                        stats.signals_total,
                        stats.signals_suppressed,
                        stats.signals_coalesced
                    );
                } else {
                    early_println!(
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
                early_println!("[EVENTTX][ERROR] selftest create failed err={:?}", err);
                panic!("EventTx selftest failed");
            }
        }
    }

    // Lease (deadline upcall + typestate) boot-time sanity check.
    {
        let now_tick = 1u64;
        match crate::cap::lease::selftest_quiet(now_tick) {
            Ok(()) => {
                early_println!("[LEASE] selftest ok");
            }
            Err(err) => {
                early_println!("[LEASE][ERROR] selftest failed err={:?}", err);
                panic!("Lease selftest failed");
            }
        }
    }

    // CPU-related initialization
    crate::arch::x86_64::boot::init_bsp();

    // Get framebuffer information
    let fb_info = match &boot_info.framebuffer {
        Optional::Some(fb) => {
            let info = fb.info();
            early_println!(
                "[INFO] Framebuffer detected: {}x{}, format: {:?}",
                info.width,
                info.height,
                info.pixel_format
            );
            early_println!(
                "[DEBUG] Stride: {}, BPP: {}",
                info.stride,
                info.bytes_per_pixel
            );
            early_println!("[DEBUG] Buffer size: {} bytes", fb.buffer().len());
            Some(info)
        }
        Optional::None => {
            early_print!("[ERROR] No framebuffer available\n");
            None
        }
    };

    // フレームバッファ再マップ用の情報を事前に取得
    let fb_remap_info = match &boot_info.framebuffer {
        Optional::Some(fb) => {
            use x86_64::VirtAddr;
            if let Some(fb_phys) = crate::arch::x86_64::paging::translate_addr(
                VirtAddr::new_truncate(fb.buffer().as_ptr() as u64),
                physical_memory_offset,
            ) {
                Some((
                    VirtAddr::new_truncate(fb.buffer().as_ptr() as u64),
                    fb_phys,
                    fb.info().byte_len,
                ))
            } else {
                None
            }
        }
        Optional::None => None,
    };

    // Initialize framebuffer and logger
    if let Optional::Some(fb) = &mut boot_info.framebuffer {
        early_print!("[DEBUG] Starting framebuffer initialization...\n");

        // フレームバッファを明示的にクリアして、ブートローダ/初期カーネル出力を消去
        if boot_progress_panel_started {
            early_print!("[DEBUG] Framebuffer diagnostic progress panel already initialized\n");
        } else {
            clear_framebuffer(fb);
            crate::boot_progress::draw_direct(
                fb,
                crate::boot_progress::BootProgressStage::FramebufferLogger,
            );
            early_print!("[DEBUG] Framebuffer cleared successfully\n");
        }

        // Register framebuffer pages into resource table
        if let Some(fb_phys) = crate::arch::x86_64::paging::translate_addr(
            VirtAddr::new_truncate(fb.buffer_mut().as_mut_ptr() as u64),
            physical_memory_offset,
        ) {
            let count =
                memory::register_fb_pfns_raw(&RES_TABLE, fb_phys.as_u64(), fb.info().byte_len);
            early_println!("[DEBUG] Registered {} framebuffer pages", count);
        } else {
            early_print!("[ERROR] Failed to translate framebuffer address\n");
        }

        // テスト描画は実運用では不要のため無効化（ユーザ空間に委譲）

        // フレームバッファロガーを初期化
        early_print!("[DEBUG] Starting framebuffer logger initialization...\n");
        let logger = match crate::drivers::framebuffer_logger::FrameBufferLogger::new(fb) {
            logger => {
                early_print!("[DEBUG] FrameBufferLogger created successfully\n");
                logger
            }
        };

        early_print!("[DEBUG] Attempting to acquire FB_LOGGER lock...\n");
        FB_LOGGER.lock().replace(logger);
        early_print!("[INIT] Framebuffer logger initialized and locked\n");
        crate::boot_progress::stage(crate::boot_progress::BootProgressStage::FramebufferLogger);

        // 複合ロガーを初期化
        early_print!("[DEBUG] Initializing composite logger...\n");
        init_logger();
        early_print!("[INIT] Composite logger initialized\n");

        // カーネルからのテスト出力は行わない（ユーザ空間側に描画を任せる）
    }

    // Enable interrupts
    early_print!("[DEBUG] Enabling interrupts...\n");
    x86_64::instructions::interrupts::enable();
    // Clear CR8 (APIC TPR) to allow all external interrupts (IRQ0/IRQ1)
    // ※ フラグを汚さない形にする（UB回避）
    unsafe {
        core::arch::asm!(
            "mov cr8, rax",
            in("rax") 0u64,
            options(nostack, nomem)
        );
    }
    early_print!("[INIT] Interrupts enabled (CR8=0 set)\n");
    crate::boot_progress::stage(crate::boot_progress::BootProgressStage::Interrupts);

    // ================================================================================
    // フレームバッファ領域のキャッシュ属性をWCに統一（PAT設定＋再マップ）
    // ================================================================================
    early_print!("[DEBUG] Initializing PAT for WC...\n");
    early_print!("[DEBUG] Starting framebuffer direct-map cache coherency fix...\n");
    let framebuffer_cache_transition =
        x86_64::instructions::interrupts::without_interrupts(|| unsafe {
            crate::arch::x86_64::paging::init_pat_wc();
            if let Some((fb_virt, fb_phys, fb_size)) = fb_remap_info {
                remap_framebuffer_direct_map_with_info(
                    fb_virt,
                    fb_phys,
                    fb_size,
                    physical_memory_offset,
                )
            } else {
                Ok(())
            }
        });
    framebuffer_cache_transition
        .unwrap_or_else(|error| panic!("framebuffer cache remap failed: {error}"));
    if fb_remap_info.is_none() {
        early_print!("[DEBUG] No framebuffer remap info available\n");
    }
    early_print!("[INIT] Framebuffer direct-map cache coherency completed\n");

    fb_info
}

entry_point!(bootloader_entry, config = &BOOTLOADER_CONFIG);

fn bootloader_entry(boot_info: &'static mut bootloader_api::BootInfo) -> ! {
    set_boot_info_ptr(boot_info);
    crate::kernel_entry()
}

pub(crate) fn kernel_main(boot_info: &'static mut bootloader_api::BootInfo) -> ! {
    early_print!("=== Kagiroi OS Early Boot ===\n");

    unsafe {
        early_print!("Initializing early serial port...\n");
        init_early_serial();
    }

    early_print!("[EARLY] Early serial initialization complete\n");
    early_print!("[EARLY] Kernel entry point reached\n");
    early_print!("[EARLY] Bootloader info received\n");

    // カーネルの初期化を開始
    early_print!("[EARLY] Starting main kernel initialization...\n");

    // Initialize kernel
    let fb_info = init(boot_info);
    early_print!("[INFO] Welcome to Kagiroi OS!\n");

    if let Some(info) = fb_info {
        early_println!("[INFO] Screen resolution: {}x{}", info.width, info.height);
    } else {
        early_print!("[ERROR] Failed to get framebuffer info\n");
    }

    // Initialize keyboard driver
    early_print!("[DEBUG] Starting keyboard driver initialization...\n");
    match crate::drivers::keyboard::init_keyboard() {
        Ok(_) => early_print!("[INFO] Keyboard driver initialized successfully\n"),
        Err(e) => early_println!("[ERROR] Failed to initialize keyboard driver: {:?}", e),
    }

    // Initialize serial input (for console input via -serial stdio)
    early_print!("[DEBUG] Enabling serial RX interrupt...\n");
    unsafe {
        crate::drivers::serial::enable_rx_interrupt();
    }
    match crate::drivers::serial::init_serial_interrupt() {
        Ok(_) => early_print!("[INFO] Serial interrupt driver initialized successfully\n"),
        Err(e) => early_println!(
            "[ERROR] Failed to initialize serial interrupt driver: {:?}",
            e
        ),
    }
    crate::boot_progress::stage(crate::boot_progress::BootProgressStage::InputDrivers);

    // システムコール初期化
    early_print!("[DEBUG] Initializing syscall mechanism...\n");
    unsafe {
        crate::arch::x86_64::syscall::init_syscall();
    }
    early_print!("[INIT] Syscall mechanism initialized\n");
    crate::boot_progress::stage(crate::boot_progress::BootProgressStage::Syscall);

    // IOMMU (fail-closed; fw_cfg で opt/kagiroi/iommu_on がセットされた場合のみ有効化)
    crate::iommu::init();
    crate::bootchk::check_dma_ledger();
    crate::boot_progress::stage(crate::boot_progress::BootProgressStage::Iommu);

    // ----------------- LAPIC timer (Phase9) -----------------
    {
        use crate::arch::x86_64::lapic;
        // Ensure Local APIC is enabled and program periodic timer on vector 32
        lapic::enable();
        // Divide by 16 (encode 0b0011), calibrate for a stable 100Hz tick.
        let divide = 0b0011u32; // 16
        let target_hz: u32 = 100;
        let init = match calibrate_lapic_timer_init(divide, target_hz) {
            Some(calib) => {
                early_println!(
                    "[INIT] LAPIC timer calibrated source={} target_hz={} init={}",
                    calib.source.label(),
                    target_hz,
                    calib.init
                );
                calib.init
            }
            None => {
                let fallback = 200_000u32;
                early_println!(
                    "[WARN] LAPIC timer calibration failed; using fallback init={}",
                    fallback
                );
                fallback
            }
        };
        lapic::init_timer_periodic(32u8, divide, init);
    }

    // ----------------- SMP bring-up -----------------
    {
        use crate::arch::x86_64::{
            ap_trampoline::{
                AP_SHARE_OFFSET, ApShare, TRAMPOLINE_PHYS, copy_trampoline, set_ap_boot_descriptor,
                set_ap_share_common,
            },
            cpu, cpuinfo, lapic,
        };
        use core::{hint::spin_loop, ptr};
        use x86::controlregs;

        // トランポリンを最初にコピーし、その後共有領域を初期化
        unsafe {
            copy_trampoline();
        }
        unsafe {
            // ap_main の関数ポインタを共有領域へ渡す（ASM 側はこれを呼び出す）
            set_ap_share_common(
                controlregs::cr3() as u64,
                crate::arch::x86_64::ap::ap_main as *const () as usize as u64,
            );
        }

        // 以降のAPごとの起動で共有領域のみ更新

        let bsp_id =
            cpu::current_apic_id_v1().expect("x2APIC mode is unsupported by the x86_64 backend");
        if bsp_id != lapic::id()
            || cpu::current_core_id() != 0
            || !cpu::is_apic_id_online_v1(bsp_id)
        {
            panic!("BSP CPUID/LAPIC topology identity mismatch");
        }
        let apic_ids = cpuinfo::enumerate_cpus();

        for &id in apic_ids.iter() {
            if id == bsp_id {
                continue;
            }
            let xapic_id =
                u8::try_from(id).expect("ACPI APIC identity requires unsupported x2APIC mode");
            let mut reservation = cpu::reserve_ap_boot_v1(id)
                .expect("AP logical-slot reservation must remain bounded and unique");
            let descriptor = reservation.descriptor();
            let logical_slot = descriptor.logical_slot as usize;
            let stack_top = cpu::stack_top(logical_slot)
                .expect("reserved AP logical slot must own a bounded stack");

            unsafe {
                // トランポリンは最初のAP前に一度コピー済み想定
                // 都度 private descriptor と logical-slot stack のみを公開する。
                set_ap_boot_descriptor(descriptor, stack_top);
                CORES[logical_slot].state = CoreState::Booting;
            }
            // トランポリン共有領域のスナップショットを記録しておく
            let phys_offset = BOOT_INFO
                .get()
                .map(|info| info.physical_memory_offset)
                .unwrap_or(0);
            let ap_share_ptr =
                (phys_offset + u64::from(TRAMPOLINE_PHYS + AP_SHARE_OFFSET)) as *const ApShare;
            let share_snapshot = unsafe { ptr::read_volatile(ap_share_ptr) };
            serial_println!(
                "[DEBUG] AP{} slot={} nonce={} share pml4=0x{:x} stack=0x{:x} entry=0x{:x}",
                id,
                descriptor.logical_slot,
                descriptor.nonce,
                share_snapshot.pml4_phys,
                share_snapshot.stack_top,
                share_snapshot.entry64
            );
            serial_println!("[DEBUG] Core{} state -> Booting", logical_slot);
            serial_println!("[INIT] Starting AP{} via LAPIC", id);
            lapic::start_ap(xapic_id, TRAMPOLINE_PHYS);

            // APのSIPI完了～ap_main到達までの猶予を十分に確保（環境により大きくブレる）
            let mut waited: u32 = 0;
            // 以前は 50_000 ループで判定していたが短すぎる環境があるため拡大
            // 目安: 50_000 → 5_000_000（約100倍）。spin_loop はヒント命令のみ。
            while !reservation.is_online() && waited < 5_000_000 {
                spin_loop();
                waited += 1;
            }

            if reservation.is_online() {
                let slot = reservation
                    .complete()
                    .expect("online AP must match its reserved descriptor");
                serial_println!("[INFO] AP{} online at logical slot {}", id, slot);
            } else if reservation
                .invalidate_timeout()
                .expect("AP timeout invalidation must preserve topology generation")
            {
                // AP_SHARE is one transport cell. Reusing it after timeout
                // would let a late AP mix descriptor fields or borrow the next
                // AP's stack. Fail-stop preserves per-attempt immutability.
                panic!("AP{id} failed to claim its descriptor; trampoline transport invalidated");
            } else {
                panic!("AP{id} claimed its descriptor but did not publish ONLINE");
            }
        }
    }
    crate::boot_progress::stage(crate::boot_progress::BootProgressStage::Smp);

    // 設定: ユーザモードテストをスキップしてシェルを直接起動するかどうか
    const SKIP_USER_TEST: bool = false; // DisplayOS を起動

    if SKIP_USER_TEST {
        early_print!("[INFO] Starting shell directly...\n");
        crate::shell::run_shell();
    } else {
        crate::boot_progress::stage(crate::boot_progress::BootProgressStage::SpawnDisplayOs);
        early_print!("[DEBUG] Starting user mode test...\n");
        crate::arch::x86_64::usermode::tests::start_user_mode_test();
    }
}

/// ヒープを初期化する関数
unsafe fn init_heap(
    mutation_authority: &crate::arch::x86_64::paging::PageTableMutationAuthorityV1,
    mapper_root: u64,
    mapper: &mut impl Mapper<Size4KiB>,
    frame_allocator: &mut impl FrameAllocator<Size4KiB>,
) -> Result<(), &'static str> {
    unsafe {
        early_println!(
            "[DEBUG] Initializing heap at 0x{:x} with size {} bytes",
            HEAP_START,
            HEAP_SIZE
        );

        let heap_start_page =
            Page::<Size4KiB>::containing_address(VirtAddr::new_truncate(HEAP_START as u64));
        let heap_end_page = Page::<Size4KiB>::containing_address(VirtAddr::new_truncate(
            (HEAP_START + HEAP_SIZE - 1) as u64,
        ));
        let page_range = Page::<Size4KiB>::range_inclusive(heap_start_page, heap_end_page);
        let num_pages = page_range.count();

        early_println!("[DEBUG] Heap requires {} pages", num_pages);
        early_println!(
            "[DEBUG] Heap page range: 0x{:x} - 0x{:x}",
            heap_start_page.start_address().as_u64(),
            heap_end_page.start_address().as_u64() + 0x1000
        );

        // 各ページをマッピング
        for page in page_range {
            let frame = frame_allocator
                .allocate_frame()
                .ok_or("failed to allocate frame for heap")?;
            /*
            early_println!(
                "[DEBUG] Mapping heap page 0x{:x} to frame 0x{:x}",
                page.start_address().as_u64(),
                frame.start_address().as_u64()
            );
            */

            let _receipt = paging::map_page(
                mutation_authority,
                mapper_root,
                page,
                frame,
                PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE,
                mapper,
                frame_allocator,
            )
            .map_err(|_| "failed to map heap page")?;
        }

        early_print!("[DEBUG] All heap pages mapped successfully\n");
        early_print!("[DEBUG] Initializing heap allocator\n");

        // ヒープアロケータの初期化
        ALLOCATOR.lock().init(HEAP_START as *mut u8, HEAP_SIZE);

        early_print!("[DEBUG] Heap initialization complete\n");
        Ok(())
    }
}

/// フレームバッファ領域のカーネル側direct-mapをUC（Uncached）属性で再マップする（情報指定版）
/// ユーザー空間のマッピングと同じキャッシュ属性に統一してalias競合を防ぐ
unsafe fn remap_framebuffer_direct_map_with_info(
    fb_virt_addr: VirtAddr,
    fb_phys_addr: PhysAddr,
    fb_size: usize,
    physical_memory_offset: VirtAddr,
) -> Result<(), &'static str> {
    use crate::arch::x86_64::paging::{
        MapLeafTransactionV1, acquire_kernel_page_table_mutation_authority_v1,
        kernel_framebuffer_flags, translate_addr_at,
    };
    use x86_64::registers::control::Cr3;
    use x86_64::structures::paging::{PageSize, Size4KiB};

    struct FramebufferCacheTransitionCleanupV1;

    impl Drop for FramebufferCacheTransitionCleanupV1 {
        fn drop(&mut self) {
            // A successful transition and every explicit rollback both end in
            // one cache/write-buffer cleanup before interrupts are restored.
            core::sync::atomic::compiler_fence(AtomicOrdering::SeqCst);
            unsafe {
                core::arch::asm!("wbinvd", options(nostack, nomem));
            }
            core::sync::atomic::compiler_fence(AtomicOrdering::SeqCst);
        }
    }

    if fb_size == 0 {
        return Ok(());
    }
    let virtual_offset = fb_virt_addr.as_u64() & (Size4KiB::SIZE - 1);
    let physical_offset = fb_phys_addr.as_u64() & (Size4KiB::SIZE - 1);
    if virtual_offset != physical_offset {
        return Err("framebuffer virtual/physical page offsets differ");
    }
    let start_va = fb_virt_addr.as_u64() & !(Size4KiB::SIZE - 1);
    let start_pa = fb_phys_addr.as_u64() & !(Size4KiB::SIZE - 1);
    let covered_bytes = virtual_offset
        .checked_add(fb_size as u64)
        .ok_or("framebuffer range overflow")?;
    let page_count = covered_bytes
        .checked_add(Size4KiB::SIZE - 1)
        .ok_or("framebuffer range overflow")?
        / Size4KiB::SIZE;
    let byte_len = page_count
        .checked_mul(Size4KiB::SIZE)
        .ok_or("framebuffer range overflow")?;
    let page_count = usize::try_from(page_count).map_err(|_| "framebuffer page count overflow")?;

    let root = Cr3::read().0.start_address().as_u64();
    let kernel_root = crate::KERNEL_CR3_PHYS.load(AtomicOrdering::Acquire);
    if root == 0 || root != kernel_root {
        return Err("framebuffer remap requires exact kernel root");
    }
    let authority = acquire_kernel_page_table_mutation_authority_v1(&[(start_va, byte_len)])
        .map_err(|_| "framebuffer mutation authority unavailable")?;
    let mut allocator = crate::FRAME_ALLOCATOR.lock();
    let frame_allocator = allocator
        .as_mut()
        .ok_or("framebuffer page-table allocator unavailable")?;
    let _cache_transition_cleanup = FramebufferCacheTransitionCleanupV1;
    let mut transaction = MapLeafTransactionV1::new(authority, frame_allocator, page_count)
        .map_err(|_| "framebuffer mutation journal allocation failed")?;
    let flags = kernel_framebuffer_flags();
    for index in 0..page_count {
        let offset = index as u64 * Size4KiB::SIZE;
        let va = VirtAddr::new(start_va + offset);
        let pa = PhysAddr::new(start_pa + offset);
        if translate_addr_at(PhysAddr::new(root), va, physical_memory_offset) != Some(pa) {
            return Err("framebuffer source mapping mismatch");
        }
        if !unsafe {
            transaction.replace_leaf(PhysAddr::new(root), va, pa, physical_memory_offset, flags)
        } {
            return Err("framebuffer exact leaf replacement failed");
        }
    }
    let commit = transaction.commit();
    if commit.root() != root
        || commit.page_count() != page_count as u32
        || commit.first_sequence() == 0
        || commit.last_sequence() < commit.first_sequence()
    {
        return Err("invalid framebuffer TLB shootdown receipt");
    }

    drop(_cache_transition_cleanup);
    early_println!(
        "[SUCCESS] Framebuffer direct-map remapped to WC pages={} sequence={}..{}",
        page_count,
        commit.first_sequence(),
        commit.last_sequence()
    );
    Ok(())
}
