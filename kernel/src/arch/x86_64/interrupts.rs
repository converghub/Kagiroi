use crate::arch::x86_64::syscall::{HandoffLogKind, handoff_log_should_emit};
use crate::arch::x86_64::trapframe::TrapFrame;
use crate::drivers::serial::{SERIAL_RX_IRQS, poll_serial_port, process_serial_byte};
use crate::event::push_irq_event;
use crate::{serial_print, serial_println};
use core::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering as AtomicOrdering,
};
use pic8259::ChainedPics;
use x86_64::instructions::port::Port;
use x86_64::registers::rflags::RFlags;
use x86_64::structures::idt::{InterruptStackFrame, PageFaultErrorCode};

pub const PIC_1_OFFSET: u8 = 32;
pub const PIC_2_OFFSET: u8 = PIC_1_OFFSET + 8;
pub const IRQ11_VECTOR: u8 = PIC_1_OFFSET + 11;

// PIC ベースの汎用 IRQ ベクタ（0x20〜0x2f）向けの簡易ハンドラ群。
// デバイス追加により任意の IRQ ラインが unmask されても IDT ミス (#NP) で落ちないよう、
// 専用ハンドラが無いラインをまとめて generic_irq_handler_* へ割り当てる。

pub static PICS: crate::sync::Mutex<ChainedPics> =
    crate::sync::Mutex::new(unsafe { ChainedPics::new(PIC_1_OFFSET, PIC_2_OFFSET) });

static USER_PF_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
// IRQ DoS 観測用の簡易カウンタ（ソフトレートリミット）。
// しきい値超過時は警告ログのみ出す（ドロップはしない）。
static IRQ_RATE_COUNTERS: [AtomicU32; 16] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];
static IRQ_RATE_COOLDOWN: [AtomicU32; 16] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];
static IRQ_RATE_HARD_MASKED: [AtomicBool; 16] = [
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
    AtomicBool::new(false),
];
const IRQ_RATE_HARD_LIMIT: u32 = 8192;
const IRQ_RATE_COOLDOWN_TICKS: u32 = 400; // about 4s at 100Hz tick (sched on timer)

#[inline]
fn irq_rate_log_if_needed(irq: u8) -> bool {
    let idx = (irq as usize).min(IRQ_RATE_COUNTERS.len() - 1);
    let count = IRQ_RATE_COUNTERS[idx].fetch_add(1, AtomicOrdering::Relaxed) + 1;
    // 初期数回＋2のべき乗で観測ログを出す（暴走検知のみ）。
    if count <= 8 || (count.is_power_of_two() && count <= 131_072) {
        crate::serial_println!(
            "[IRQ][rate] irq={} count={} pid_hint={:?}",
            irq,
            count,
            crate::proc::current_pid()
        );
    }
    if count >= IRQ_RATE_HARD_LIMIT && !IRQ_RATE_HARD_MASKED[idx].swap(true, AtomicOrdering::AcqRel)
    {
        if irq < 16 {
            unsafe {
                PICS.lock().mask_irq(irq);
            }
        }
        IRQ_RATE_COOLDOWN[idx].store(IRQ_RATE_COOLDOWN_TICKS, AtomicOrdering::Release);
        crate::serial_println!(
            "[IRQ][rate] HARD-MASK irq={} count={} (DoS guard)",
            irq,
            count
        );
        return true;
    }
    false
}

/// Timer tick から呼び出してハードマスクを自動解除する
pub(crate) fn irq_rate_on_tick() {
    for irq in 0..IRQ_RATE_COUNTERS.len() {
        if IRQ_RATE_HARD_MASKED[irq].load(AtomicOrdering::Acquire) {
            let cur = IRQ_RATE_COOLDOWN[irq].load(AtomicOrdering::Acquire);
            if cur > 0 {
                let next = cur.saturating_sub(1);
                IRQ_RATE_COOLDOWN[irq].store(next, AtomicOrdering::Release);
                if next == 0 {
                    // auto-unmask
                    if irq < 16 {
                        unsafe {
                            PICS.lock().unmask_irq(irq as u8);
                        }
                    }
                    IRQ_RATE_COUNTERS[irq].store(0, AtomicOrdering::Release);
                    IRQ_RATE_HARD_MASKED[irq].store(false, AtomicOrdering::Release);
                    crate::serial_println!("[IRQ][rate] auto-unmask irq={}", irq);
                }
            }
        }
    }
}

/// 8259A PIC の実ハード IMR を直接読み書きする拡張
pub trait PicsExt {
    /// 現在の IMR を (master, slave) の順で返す（0x21, 0xA1）- 強制I/O版
    unsafe fn read_masks_io(&mut self) -> (u8, u8);
    /// IMR を (master, slave) の順で書く（0x21, 0xA1）- 強制I/O版
    unsafe fn write_masks_io(&mut self, m1: u8, m2: u8);
    /// 指定 IRQ をマスク（0=master.0 .. 7=master.7, 8=slave.0 .. 15=slave.7）
    unsafe fn mask_irq(&mut self, irq: u8);
    /// 指定 IRQ のマスク解除
    unsafe fn unmask_irq(&mut self, irq: u8);
}

#[derive(Debug, Clone, Copy)]
pub struct Masked;
#[derive(Debug, Clone, Copy)]
pub struct Unmasked;

/// 型付きで PIC マスク操作のスナップショットと反映を扱うヘルパ
pub struct PicMaskState<S> {
    m1: u8,
    m2: u8,
    _p: core::marker::PhantomData<S>,
}

impl PicMaskState<Masked> {
    pub fn snapshot(pics: &mut ChainedPics) -> Self {
        let (m1, m2) = unsafe { pics.read_masks_io() };
        Self {
            m1,
            m2,
            _p: core::marker::PhantomData,
        }
    }

    pub fn unmask(self, irq: u8) -> PicMaskState<Unmasked> {
        let mut m1 = self.m1;
        let mut m2 = self.m2;
        if irq < 8 {
            m1 &= !(1 << irq);
        } else {
            m2 &= !(1 << (irq - 8));
        }
        PicMaskState {
            m1,
            m2,
            _p: core::marker::PhantomData,
        }
    }
}

impl PicMaskState<Unmasked> {
    pub fn unmask(self, irq: u8) -> Self {
        // already unmasked variant; allow chaining for convenience
        let mut m1 = self.m1;
        let mut m2 = self.m2;
        if irq < 8 {
            m1 &= !(1 << irq);
        } else {
            m2 &= !(1 << (irq - 8));
        }
        PicMaskState {
            m1,
            m2,
            _p: core::marker::PhantomData,
        }
    }

    pub fn apply(self, pics: &mut ChainedPics) {
        unsafe {
            pics.write_masks_io(self.m1, self.m2);
        }
    }
}

impl PicsExt for ChainedPics {
    #[inline]
    unsafe fn read_masks_io(&mut self) -> (u8, u8) {
        unsafe {
            let mut imr1 = Port::<u8>::new(0x21);
            let mut imr2 = Port::<u8>::new(0xA1);
            (imr1.read(), imr2.read())
        }
    }
    #[inline]
    unsafe fn write_masks_io(&mut self, m1: u8, m2: u8) {
        unsafe {
            let mut imr1 = Port::<u8>::new(0x21);
            let mut imr2 = Port::<u8>::new(0xA1);
            imr1.write(m1);
            imr2.write(m2);
            // 必要なら I/O wait を挿入（QEMU では通常不要）
            // Port::<u8>::new(0x80).write(0u8);
        }
    }
    #[inline]
    unsafe fn mask_irq(&mut self, irq: u8) {
        unsafe {
            let (mut m1, mut m2) = self.read_masks_io();
            if irq < 8 {
                m1 |= 1 << irq;
                self.write_masks_io(m1, m2);
            } else {
                m2 |= 1 << (irq - 8);
                self.write_masks_io(m1, m2);
            }
        }
    }
    #[inline]
    unsafe fn unmask_irq(&mut self, irq: u8) {
        unsafe {
            let (mut m1, mut m2) = self.read_masks_io();
            if irq < 8 {
                m1 &= !(1 << irq);
                self.write_masks_io(m1, m2);
            } else {
                m2 &= !(1 << (irq - 8));
                self.write_masks_io(m1, m2);
            }
        }
    }
}

pub(super) extern "x86-interrupt" fn breakpoint_handler(stack_frame: InterruptStackFrame) {
    serial_println!("EXCEPTION: BREAKPOINT\n{:#?}", stack_frame);
}

pub(super) extern "x86-interrupt" fn double_fault_handler(
    stack_frame: InterruptStackFrame,
    _error_code: u64,
) {
    use x86_64::instructions::segmentation::Segment;
    use x86_64::registers::control::Cr3;
    use x86_64::registers::rflags;
    use x86_64::registers::segmentation::{CS, SS, SegmentSelector};

    // CR3レジスタの値（現在のページテーブルの物理アドレス）を取得
    let (cr3_frame, cr3_flags) = Cr3::read();

    // RFLAGSの状態を取得
    let rflags = rflags::read();

    // RAXレジスタの値（システムコール番号）を取得
    let rax_value: u64;
    unsafe {
        core::arch::asm!("mov {}, rax", out(reg) rax_value);
    }

    let cs_sel: SegmentSelector = CS::get_reg();
    let ss_sel: SegmentSelector = SS::get_reg();

    serial_println!("[PANIC] DOUBLE FAULT Details:");
    serial_println!("- CR3: Frame={:?}, Flags={:?}", cr3_frame, cr3_flags);
    serial_println!("- RFLAGS: {:?}", rflags);
    serial_println!("- RAX (Syscall Number): {:#x}", rax_value);
    // Page fault の有無を切り分けるため CR2（直近の #PF アドレス）も記録しておく
    serial_println!(
        "- CR2 (last page fault): {:?}",
        x86_64::registers::control::Cr2::read()
    );
    serial_println!(
        "- Instruction Pointer: {:?}",
        stack_frame.instruction_pointer
    );
    serial_println!("- Stack Pointer: {:?}", stack_frame.stack_pointer);
    serial_println!(
        "- Code Segment: {:#x} (read_reg {:#x})",
        stack_frame.code_segment,
        cs_sel.0
    );
    serial_println!(
        "- Stack Segment: {:#x} (read_reg {:#x})",
        stack_frame.stack_segment,
        ss_sel.0
    );
    serial_println!("- CPU Flags: {:#x}", stack_frame.cpu_flags);

    panic!("EXCEPTION: DOUBLE FAULT\n{:#?}", stack_frame);
}

pub(super) extern "x86-interrupt" fn general_protection_fault_handler(
    stack_frame: InterruptStackFrame,
    error_code: u64,
) {
    use x86_64::registers::control::Cr3;

    let (cr3_frame, cr3_flags) = Cr3::read();
    serial_println!("[PANIC] GENERAL PROTECTION FAULT");
    serial_println!("- Error Code: {:#x}", error_code);
    serial_println!(
        "- Instruction Pointer: {:?}",
        stack_frame.instruction_pointer
    );
    serial_println!("- Stack Pointer: {:?}", stack_frame.stack_pointer);
    serial_println!("- Code Segment: {:#x}", stack_frame.code_segment);
    serial_println!("- CPU Flags: {:#x}", stack_frame.cpu_flags);
    serial_println!("- CR3: Frame={:?}, Flags={:?}", cr3_frame, cr3_flags);

    panic!("EXCEPTION: GENERAL PROTECTION FAULT\n{:#?}", stack_frame);
}

#[repr(C)]
struct PfaultFrame {
    rax: u64,
    rbx: u64,
    rcx: u64,
    rdx: u64,
    rsi: u64,
    rdi: u64,
    r8: u64,
    r9: u64,
    r10: u64,
    r11: u64,
    r12: u64,
    r13: u64,
    r14: u64,
    r15: u64,
    rbp: u64,
    error_code: u64,
    rip: u64,
    cs: u64,
    rflags: u64,
    rsp: u64,
    ss: u64,
}

#[unsafe(naked)]
pub(super) extern "x86-interrupt" fn page_fault_handler(
    _stack_frame: InterruptStackFrame,
    _error_code: PageFaultErrorCode,
) {
    core::arch::naked_asm!(
        "cld",
        "push rbp",
        "push r15",
        "push r14",
        "push r13",
        "push r12",
        "push r11",
        "push r10",
        "push r9",
        "push r8",
        "push rdi",
        "push rsi",
        "push rdx",
        "push rcx",
        "push rbx",
        "push rax",
        "sub rsp, 8",
        "lea rdi, [rsp + 8]",
        "call {handler_tf}",
        "ud2",
        handler_tf = sym page_fault_handler_tf,
    );
}

extern "C" fn page_fault_handler_tf(frame: *mut PfaultFrame) -> ! {
    use x86_64::registers::control::{Cr2, Cr3};

    let frame = unsafe { &mut *frame };
    let fault_addr = Cr2::read();
    let (cr3_frame, cr3_flags) = Cr3::read();
    let error_code = PageFaultErrorCode::from_bits_truncate(frame.error_code as u64);
    let is_user = error_code.contains(PageFaultErrorCode::USER_MODE);

    let trapframe_from_fault = |f: &PfaultFrame| -> crate::arch::x86_64::trapframe::TrapFrame {
        crate::arch::x86_64::trapframe::TrapFrame {
            rax: f.rax,
            rbx: f.rbx,
            rcx: f.rcx,
            rdx: f.rdx,
            rsi: f.rsi,
            rdi: f.rdi,
            r8: f.r8,
            r9: f.r9,
            r10: f.r10,
            r11: f.r11,
            r12: f.r12,
            r13: f.r13,
            r14: f.r14,
            r15: f.r15,
            rbp: f.rbp,
            rip: f.rip,
            cs: f.cs,
            rflags: f.rflags,
            rsp: f.rsp,
            ss: f.ss,
        }
    };

    if is_user {
        let ticket = USER_PF_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
        if ticket < 16 {
            let pid = crate::proc::current_pid().unwrap_or(0);
            serial_println!(
                "[PF][trace] pid={} cr3=0x{:x} cr2=0x{:x} rip=0x{:x} err=0x{:x}",
                pid,
                cr3_frame.start_address().as_u64(),
                fault_addr.as_u64(),
                frame.rip,
                error_code.bits()
            );
        }
    }

    if is_user {
        crate::arch::x86_64::syscall::USER_PAGE_FAULT_COUNT
            .fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        crate::arch::x86_64::syscall::LAST_USER_PAGE_FAULT_ADDR
            .store(fault_addr.as_u64(), core::sync::atomic::Ordering::Relaxed);
        crate::arch::x86_64::syscall::LAST_USER_PAGE_FAULT_CODE.store(
            error_code.bits() as u32,
            core::sync::atomic::Ordering::Relaxed,
        );
        let pid = crate::proc::current_pid().unwrap_or(0);
        crate::arch::x86_64::syscall::LAST_USER_PAGE_FAULT_PID
            .store(pid, core::sync::atomic::Ordering::Relaxed);
    }

    let cpu_flags = frame.rflags & 0xFFFF;
    let rflags = RFlags::from_bits_truncate(cpu_flags);

    let handler_present = crate::proc::current_pid()
        .map(|pid| crate::proc::pgfault::handler(pid) != 0)
        .unwrap_or_else(|| crate::exo::get_pgfault_handler().is_some());

    if !handler_present {
        serial_println!("\n=== PAGE FAULT DETAILS ===");
        serial_println!("Fault Address (CR2): 0x{:x}", fault_addr.as_u64());
        serial_println!("Instruction Pointer (RIP): 0x{:x}", frame.rip);
        serial_println!("Stack Pointer (RSP): 0x{:x}", frame.rsp);
        serial_println!(
            "RAX=0x{:x} RBX=0x{:x} RCX=0x{:x} RDX=0x{:x}",
            frame.rax,
            frame.rbx,
            frame.rcx,
            frame.rdx
        );
        serial_println!("RSI=0x{:x} RDI=0x{:x}", frame.rsi, frame.rdi);
        serial_println!("Code Segment (CS): 0x{:x}", frame.cs);
        serial_println!("Stack Segment (SS): 0x{:x}", frame.ss);
        serial_println!("CPU Flags: 0x{:x}", cpu_flags);
        serial_println!("RFLAGS: {:?}", rflags);
        serial_println!(
            "CR3 (Page Table): Frame={:?}, Flags={:?}",
            cr3_frame,
            cr3_flags
        );

        serial_println!("\nError Code Analysis:");
        serial_println!(
            "  - Protection Violation: {}",
            error_code.contains(PageFaultErrorCode::PROTECTION_VIOLATION)
        );
        serial_println!(
            "  - Caused by Write: {}",
            error_code.contains(PageFaultErrorCode::CAUSED_BY_WRITE)
        );
        serial_println!(
            "  - User Mode Access: {}",
            error_code.contains(PageFaultErrorCode::USER_MODE)
        );
        serial_println!(
            "  - Instruction Fetch: {}",
            error_code.contains(PageFaultErrorCode::INSTRUCTION_FETCH)
        );
        serial_println!(
            "  - Reserved Bit Violation: {}",
            error_code.contains(PageFaultErrorCode::MALFORMED_TABLE)
        );

        serial_println!("\nInstruction Bytes (context around RIP):");
        let rip = frame.rip;
        if rip != 0 {
            if let Some(boot) = crate::BOOT_INFO.get() {
                use x86_64::{PhysAddr, VirtAddr};
                let phys_off = VirtAddr::new(boot.physical_memory_offset);
                let start = rip.saturating_sub(32);
                let len: usize = 96;
                use crate::arch::x86_64::paging::translate_addr_at;
                unsafe {
                    for i in 0..len {
                        if i % 16 == 0 {
                            serial_print!("\n  {:016x}: ", start + i as u64);
                        }
                        let va = VirtAddr::new_truncate(start + i as u64);
                        if let Some(pa) = translate_addr_at(
                            PhysAddr::new(cr3_frame.start_address().as_u64()),
                            va,
                            phys_off,
                        ) {
                            let k =
                                crate::arch::x86_64::paging::phys_to_virt(phys_off, pa.as_u64())
                                    .as_ptr::<u8>();
                            let b = core::ptr::read_volatile(k);
                            serial_print!("{:02x} ", b);
                        } else {
                            serial_print!("?? ");
                        }
                    }
                }
                serial_println!("");
            } else {
                serial_println!("  <BOOT_INFO not ready, skip dump>");
            }
        } else {
            serial_println!("  <null RIP, skip dump>");
        }

        serial_println!("=== END OF PAGE FAULT ===\n");
    }

    if error_code.contains(PageFaultErrorCode::USER_MODE) {
        if let Some(boot) = crate::BOOT_INFO.get() {
            use crate::arch::x86_64::paging::{get_pte_flags_at, translate_addr_at};
            use x86_64::{PhysAddr, VirtAddr};
            let phys_off = VirtAddr::new(boot.physical_memory_offset);
            let pml4_phys = PhysAddr::new(cr3_frame.start_address().as_u64());

            let dump_one = |label: &str, va_u64: u64| {
                let va = VirtAddr::new_truncate(va_u64);
                let fl = get_pte_flags_at(pml4_phys, va, phys_off);
                let pa = translate_addr_at(pml4_phys, va, phys_off);
                match fl {
                    Some(f) => {
                        use x86_64::structures::paging::PageTableFlags as F;
                        serial_println!(
                            "[PTE] {} va=0x{:x} flags=0x{:x} [P={} RW={} US={} NX={}] pa=0x{:x}",
                            label,
                            va_u64,
                            f.bits(),
                            f.contains(F::PRESENT),
                            f.contains(F::WRITABLE),
                            f.contains(F::USER_ACCESSIBLE),
                            f.contains(F::NO_EXECUTE),
                            pa.map(|p| p.as_u64()).unwrap_or(0)
                        );
                    }
                    None => {
                        serial_println!("[PTE] {} va=0x{:x} <unmapped>", label, va_u64);
                    }
                }
            };

            let fault = x86_64::registers::control::Cr2::read().as_u64();
            dump_one("fault", fault);
            let bi = crate::arch::x86_64::usermode::BOOTINFO_UVA;
            dump_one("bootinfo", bi);
            dump_one("bootinfo+0x10", bi + 0x10);
            dump_one("bootinfo+0x1000", bi + 0x1000);
        }
    }

    if error_code.contains(PageFaultErrorCode::USER_MODE) {
        if let Some(pid) = crate::proc::current_pid() {
            let cfg = crate::proc::pgfault::config(pid);
            if cfg.is_enabled() {
                if crate::proc::pgfault::try_begin(pid) {
                    let saved = trapframe_from_fault(frame);
                    crate::proc::pgfault::save_context(pid, saved);
                    let mut rsp = cfg.stack_top & !0xFu64;
                    if rsp >= 8 {
                        rsp = rsp.saturating_sub(8);
                    }
                    if rsp == 0 {
                        crate::proc::pgfault::end(pid);
                        let _ = crate::proc::pgfault::take_context(pid);
                        serial_println!(
                            "[PF][upcall] invalid stack pid={} stack=0x{:x}",
                            pid,
                            cfg.stack_top
                        );
                    } else {
                        let mut tf = crate::arch::x86_64::trapframe::TrapFrame::zeroed();
                        tf.rip = cfg.handler;
                        tf.rsp = rsp;
                        tf.cs = frame.cs;
                        tf.ss = frame.ss;
                        tf.rflags = frame.rflags;
                        tf.rdi = fault_addr.as_u64();
                        tf.rsi = error_code.bits() as u64;
                        unsafe {
                            crate::arch::x86_64::usermode::switch_to_user_mode_from_trapframe(
                                &tf as *const _,
                            )
                        }
                    }
                } else {
                    serial_println!(
                        "[PF][upcall] inflight pid={} addr=0x{:x}",
                        pid,
                        fault_addr.as_u64()
                    );
                }
            }
        }
    }

    if error_code.contains(PageFaultErrorCode::USER_MODE) {
        crate::event::push_page_fault_event(fault_addr.as_u64(), error_code.bits() as u32);

        if let Some(resume) = crate::arch::x86_64::syscall::get_resume_context() {
            use x86_64::VirtAddr;
            let expected_current = crate::proc::current_pid();
            if !crate::memory::proc_mem::published_heap_identity_is_exact_v1(resume.target.pid) {
                serial_println!(
                    "[PF][resume] target ProcMem generation is not exact pid={}; halting",
                    resume.target.pid
                );
                user_page_fault_stop(
                    crate::stop::PlatformStopReason::X86PageFaultResumeTarget,
                    frame,
                    fault_addr.as_u64(),
                    resume.target.pid,
                );
            }
            let prepared = crate::arch::x86_64::execution::prepare_current_publication_exact_v1(
                expected_current,
                resume.target,
            )
            .unwrap_or_else(|_| {
                panic!("page-fault resume lost exact DisplayOS execution identity")
            });

            let mut rsp = resume.stack;
            if rsp >= 8 {
                rsp = ((rsp) & !0xFu64).saturating_sub(8);
            }

            let bootinfo_uva = crate::arch::x86_64::usermode::BOOTINFO_UVA;
            if !resume.revalidate() {
                panic!("page-fault resume context changed before execution frontier");
            }
            prepared
                .commit_for_no_return()
                .unwrap_or_else(|_| panic!("page-fault resume publication drifted pre-frontier"));

            unsafe {
                crate::arch::x86_64::usermode::switch_to_user_mode(
                    VirtAddr::new_truncate(resume.entry),
                    VirtAddr::new_truncate(rsp),
                    bootinfo_uva,
                );
            }
        } else {
            serial_println!("[ERROR] No resume context set; halting after user #PF");
        }
    } else {
        let cr2 = x86_64::registers::control::Cr2::read();
        let mut gdt_desc: [u8; 10] = [0; 10];
        unsafe {
            core::arch::asm!("sgdt [{}]", in(reg) gdt_desc.as_mut_ptr(), options(nostack, preserves_flags))
        }
        let gdt_base = u64::from_le_bytes(gdt_desc[2..10].try_into().unwrap_or([0; 8]));
        serial_println!(
            "[PF][kernel] cr2=0x{:x} rip=0x{:x} gdt_base=0x{:x}",
            cr2.as_u64(),
            frame.rip,
            gdt_base
        );
        serial_println!("[PF][kernel] error_code=0x{:x}", error_code.bits());
        panic!("kernel page fault at RIP=0x{:x}", frame.rip);
    }

    user_page_fault_stop(
        crate::stop::PlatformStopReason::X86PageFaultWithoutResume,
        frame,
        fault_addr.as_u64(),
        crate::proc::current_pid().unwrap_or(0),
    )
}

/// A user page fault that cannot be resumed stops with the fault words this
/// handler already holds.
#[track_caller]
fn user_page_fault_stop(
    reason: crate::stop::PlatformStopReason,
    frame: &PfaultFrame,
    cr2: u64,
    pid: u32,
) -> ! {
    let held = [crate::stop::held(
        crate::stop::held_key::PID,
        u64::from(pid),
    )];
    let mut request = crate::stop::StopRequestV1::new(
        crate::stop::StopSiteV1::caller(),
        abi::stop_record::StopClass::HwException,
        reason,
        &held,
    );
    request.hw = [
        Some(frame.rip),
        Some(cr2),
        Some(frame.error_code),
        Some(frame.rflags),
        Some(frame.rsp),
        None,
    ];
    crate::stop::kernel_stop_with(&request)
}

#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub enum InterruptIndex {
    Timer = PIC_1_OFFSET,
    Keyboard,
    Serial = PIC_1_OFFSET + 4, // IRQ4 (COM1)
    Mouse = PIC_1_OFFSET + 12, // IRQ12 (PS/2 mouse)
    Doorbell = 0xF1,           // Local APIC self-IPI for deferred actions
}

impl InterruptIndex {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub(super) fn as_usize(self) -> usize {
        usize::from(self.as_u8())
    }
}

#[unsafe(naked)]
pub(super) extern "x86-interrupt" fn timer_interrupt_handler(_stack_frame: InterruptStackFrame) {
    core::arch::naked_asm!(
        "cld",
        // Build TrapFrame on the kernel stack: push GPRs in the same order as syscall TrapFrame,
        // keeping the CPU-pushed iretq frame (RIP,CS,RFLAGS,RSP,SS) contiguous after them.
        "push rbp",
        "push r15",
        "push r14",
        "push r13",
        "push r12",
        "push r11",
        "push r10",
        "push r9",
        "push r8",
        "push rdi",
        "push rsi",
        "push rdx",
        "push rcx",
        "push rbx",
        "push rax",
        // SysV ABI alignment for the call: pad 8 bytes *below* TrapFrame (no layout gap).
        "sub rsp, 8",
        "lea rdi, [rsp + 8]", // TrapFrame*
        "call {handler_tf}",
        // rax = TrapFrame* to resume
        "mov rsp, rax",
        "pop rax",
        "pop rbx",
        "pop rcx",
        "pop rdx",
        "pop rsi",
        "pop rdi",
        "pop r8",
        "pop r9",
        "pop r10",
        "pop r11",
        "pop r12",
        "pop r13",
        "pop r14",
        "pop r15",
        "pop rbp",
        "iretq",
        handler_tf = sym timer_interrupt_handler_tf,
    );
}

#[unsafe(no_mangle)]
extern "C" fn timer_interrupt_handler_tf(tf: *mut TrapFrame) -> *mut TrapFrame {
    let tf = unsafe { &mut *tf };
    static TICK_COUNTER: AtomicU64 = AtomicU64::new(0);
    let _c = TICK_COUNTER.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    let core = crate::arch::x86_64::cpu::current_core_id();

    if core == 0 {
        poll_serial_port();
    }

    // Lightweight accounting + resched hint
    crate::sched::request_resched(core, "timer");
    crate::sched::on_timer_tick(core);

    // EOI early: we may iretq to a different task.
    crate::arch::x86_64::lapic::eoi();

    // Scheduler handoff wall timeout + tick countdown.
    {
        use core::sync::atomic::Ordering;
        if crate::arch::x86_64::syscall::HANDOFF_ARMED[core].load(Ordering::Acquire) {
            // Wall-clock timeout
            let wall = crate::arch::x86_64::syscall::HANDOFF_WALL[core].load(Ordering::Acquire);
            if wall > 1 {
                crate::arch::x86_64::syscall::HANDOFF_WALL[core].store(wall - 1, Ordering::Release);
            } else if wall == 1 {
                let tgt = crate::arch::x86_64::syscall::HANDOFF_PID[core].load(Ordering::Acquire);
                crate::arch::x86_64::syscall::HANDOFF_WALL[core].store(0, Ordering::Release);
                if !crate::arch::x86_64::syscall::HANDOFF_RESUME_REQ[core]
                    .swap(true, Ordering::AcqRel)
                {
                    crate::arch::x86_64::syscall::HANDOFF_TICKS[core].store(0, Ordering::Release);
                    if handoff_log_should_emit(HandoffLogKind::Preempt, tgt as u64) {
                        crate::serial_println!(
                            "[SCHED][HANDOFF] wall timeout core={} pid={} -> request resume",
                            core,
                            tgt
                        );
                    }
                }
            }

            // Tick countdown (only when the target is currently running)
            if let Some(pid) = crate::proc::current_pid_for_core(core) {
                let tgt = crate::arch::x86_64::syscall::HANDOFF_PID[core].load(Ordering::Acquire);
                if pid == tgt && tgt != 0 {
                    if crate::arch::x86_64::syscall::HANDOFF_PARENT_PID[core]
                        .load(Ordering::Acquire)
                        == 0
                    {
                        crate::arch::x86_64::syscall::HANDOFF_PARENT_PID[core]
                            .store(crate::storage::DISPLAYOS_PID, Ordering::Release);
                    }
                    let ticks =
                        crate::arch::x86_64::syscall::HANDOFF_TICKS[core].load(Ordering::Acquire);
                    if ticks > 1 {
                        crate::arch::x86_64::syscall::HANDOFF_TICKS[core]
                            .store(ticks - 1, Ordering::Release);
                    } else if ticks == 1 {
                        crate::arch::x86_64::syscall::HANDOFF_TICKS[core]
                            .store(0, Ordering::Release);
                        crate::arch::x86_64::syscall::HANDOFF_RESUME_REQ[core]
                            .store(true, Ordering::Release);
                        if handoff_log_should_emit(HandoffLogKind::Preempt, pid as u64) {
                            crate::serial_println!(
                                "[SCHED][HANDOFF] preempt pid={} -> mark resume_request (q end)",
                                pid
                            );
                        }
                    }
                }
            }
        }
    }

    // Only attempt a context switch when interrupted from user mode (CPL=3).
    let cpl = (tf.cs & 0x3) as u8;
    if cpl != 3 {
        return tf;
    }

    // Scheduler handoff: if resume requested, switch back to parent immediately.
    {
        use core::sync::atomic::Ordering;
        if crate::arch::x86_64::syscall::HANDOFF_ARMED[core].load(Ordering::Acquire)
            && crate::arch::x86_64::syscall::HANDOFF_RESUME_REQ[core].load(Ordering::Acquire)
        {
            let Some(cur_pid) = crate::proc::current_pid_for_core(core) else {
                return tf;
            };
            let tgt = crate::arch::x86_64::syscall::HANDOFF_PID[core].load(Ordering::Acquire);
            if tgt != 0 && cur_pid == tgt {
                let mut parent =
                    crate::arch::x86_64::syscall::HANDOFF_PARENT_PID[core].load(Ordering::Acquire);
                if parent == 0 {
                    parent = crate::storage::DISPLAYOS_PID;
                }

                // Save current (child) trapframe as interrupted state.
                {
                    let mut tbl = crate::proc::PROC_TABLE.lock();
                    let _ = tbl.save_trapframe(cur_pid, *tf);
                }

                // Clear stale sched_hint to avoid immediately preempting the resumed parent
                // (e.g., NetworkOS may have hinted DisplayOS while running under handoff).
                let stale_hint_take = crate::sched::hint::peek_next_identity(core)
                    .ok()
                    .flatten()
                    .and_then(|identity| crate::sched::hint::take_next_exact(identity).ok());

                // Restore parent trapframe.
                let (parent_cr3, parent_tf) = {
                    let tbl = crate::proc::PROC_TABLE.lock();
                    let pe = match tbl.get_opt(parent) {
                        Some(pe) => pe,
                        None => return tf,
                    };
                    let parent_tf = match tbl.load_trapframe(parent) {
                        Some(tf) => tf,
                        None => return tf,
                    };
                    (pe.cr3_phys, parent_tf)
                };
                if !crate::memory::proc_mem::published_heap_identity_is_exact_v1(parent) {
                    return tf;
                }
                let prepared = match crate::arch::x86_64::execution::prepare_current_publication_v1(
                    Some(cur_pid),
                    parent,
                    parent_cr3,
                ) {
                    Ok(prepared) => prepared,
                    Err(_) => return tf,
                };
                if stale_hint_take
                    .as_ref()
                    .is_some_and(|take| !take.revalidate())
                    || prepared.commit().is_err()
                {
                    return tf;
                }
                if let Some(take) = stale_hint_take {
                    take.consume();
                }
                // Publication succeeded; now retire the handoff source state.
                crate::arch::x86_64::syscall::HANDOFF_RESUME_REQ[core]
                    .store(false, Ordering::Release);
                crate::arch::x86_64::syscall::HANDOFF_ARMED[core].store(false, Ordering::Release);
                crate::arch::x86_64::syscall::HANDOFF_WALL[core].store(0, Ordering::Release);
                crate::arch::x86_64::syscall::HANDOFF_TICKS[core].store(0, Ordering::Release);
                crate::arch::x86_64::syscall::HANDOFF_PID[core].store(0, Ordering::Release);
                let mut parent_tf = parent_tf;
                parent_tf.rflags |= 0x200;
                *tf = parent_tf;
                return tf;
            }
        }
    }

    // Generic preempt: if userland has provided a next-pid hint, save current TF and switch.
    let current_pid = crate::proc::current_pid_for_core(core).unwrap_or(0);
    if current_pid == crate::storage::DISPLAYOS_PID {
        return tf;
    }
    // During scheduler handoff, keep running the target until we switch back to parent.
    {
        use core::sync::atomic::Ordering;
        let armed = crate::arch::x86_64::syscall::HANDOFF_ARMED[core].load(Ordering::Acquire);
        let tgt = crate::arch::x86_64::syscall::HANDOFF_PID[core].load(Ordering::Acquire);
        if armed && tgt != 0 && current_pid == tgt {
            return tf;
        }
    }

    let Some(hint_identity) = crate::sched::hint::peek_next_identity(core).ok().flatten() else {
        return tf;
    };
    let hinted = hint_identity.pid();
    if hinted == current_pid {
        return tf;
    }
    let Ok(hint_take) = crate::sched::hint::take_next_exact(hint_identity) else {
        return tf;
    };
    if !hint_take.revalidate() {
        return tf;
    }

    // Validate and consume the hint only if we can actually switch.
    let (target_pid, target_cr3, next_tf) = {
        let mut tbl = crate::proc::PROC_TABLE.lock();
        let Some(pe) = tbl.get_opt(hinted) else {
            let _consumed = hint_take.consume();
            return tf;
        };
        if pe.cr3_phys == 0 || pe.entry == 0 || pe.stack == 0 {
            let _consumed = hint_take.consume();
            return tf;
        }
        // Save current interrupted context.
        if current_pid != 0 {
            let _ = tbl.save_trapframe(current_pid, *tf);
        }

        let mut next_tf = tbl.load_trapframe(hinted).unwrap_or_else(|| {
            const USER_CS: u64 = 0x23;
            const USER_SS: u64 = 0x1b;
            const USER_RFLAGS: u64 = 0x202;
            let mut sp = pe.stack;
            if sp >= 8 {
                sp = (((sp) & !0xF) as u64).saturating_sub(8) as u64;
            }
            let bootinfo_uva = crate::arch::x86_64::usermode::BOOTINFO_UVA as u64;
            let mut tf = TrapFrame::zeroed();
            tf.rip = pe.entry;
            tf.cs = USER_CS;
            tf.rflags = USER_RFLAGS;
            tf.rsp = sp;
            tf.ss = USER_SS;
            tf.rdi = bootinfo_uva;
            tf.rsi = bootinfo_uva;
            tf
        });

        // Compatibility shim: WAIT_RESUME override for DisplayOS.
        let wait_seq =
            crate::arch::x86_64::syscall::WAIT_RESUME_SEQ_KERNEL.load(AtomicOrdering::Acquire);
        if hinted == crate::storage::DISPLAYOS_PID && wait_seq != 0 {
            let patched_entry =
                crate::arch::x86_64::syscall::WAIT_RESUME_ENTRY.load(AtomicOrdering::Acquire);
            let patched_stack =
                crate::arch::x86_64::syscall::WAIT_RESUME_STACK.load(AtomicOrdering::Acquire);
            if patched_entry != 0 && patched_stack != 0 {
                let mut sp = patched_stack;
                if sp >= 8 {
                    sp = (((sp) & !0xF) as u64).saturating_sub(8) as u64;
                }
                next_tf.rip = patched_entry;
                next_tf.rsp = sp;
                crate::arch::x86_64::syscall::WAIT_RESUME_SEQ_KERNEL
                    .store(0, AtomicOrdering::Release);
                crate::arch::x86_64::syscall::WAIT_RESUME_ENTRY.store(0, AtomicOrdering::Release);
                crate::arch::x86_64::syscall::WAIT_RESUME_STACK.store(0, AtomicOrdering::Release);
            }
        }

        (hinted, pe.cr3_phys, next_tf)
    };

    if !crate::memory::proc_mem::published_heap_identity_is_exact_v1(target_pid) {
        return tf;
    }
    let Ok(prepared) = crate::arch::x86_64::execution::prepare_current_publication_v1(
        (current_pid != 0).then_some(current_pid),
        target_pid,
        target_cr3,
    ) else {
        return tf;
    };
    if prepared.commit().is_err() {
        return tf;
    }
    hint_take.consume();
    let mut next_tf = next_tf;
    next_tf.rflags |= 0x200;
    *tf = next_tf;
    tf
}

pub(super) extern "x86-interrupt" fn serial_interrupt_handler(_stack_frame: InterruptStackFrame) {
    let mut data_port = Port::<u8>::new(0x3F8); // データポート
    let mut lsr_port = Port::<u8>::new(0x3FD); // ラインステータスレジスタ
    SERIAL_RX_IRQS.fetch_add(1, AtomicOrdering::Relaxed);
    let _ = irq_rate_log_if_needed(InterruptIndex::Serial.as_u8());

    // 受信データがある限り読み取る
    loop {
        let status: u8 = unsafe { lsr_port.read() };
        if status & 0x01 == 0 {
            break;
        }
        let byte: u8 = unsafe { data_port.read() };
        process_serial_byte(byte);
        // キーボードバッファへの書き込みは一時的に無効化
    }

    unsafe {
        PICS.lock()
            .notify_end_of_interrupt(InterruptIndex::Serial.as_u8());
    }
}

pub(super) extern "x86-interrupt" fn irq11_handler(_stack_frame: InterruptStackFrame) {
    let _ = irq_rate_log_if_needed(11);
    push_irq_event(11, 0);
    unsafe {
        crate::arch::x86_64::lapic::eoi();
        PICS.lock().notify_end_of_interrupt(PIC_1_OFFSET + 11);
    }
}

/// 共通 IRQ ハンドラ本体（個別関数から呼び出す）。
#[inline]
fn generic_irq_service(irq: u8) {
    let _ = irq_rate_log_if_needed(irq);
    // デフォルトでは data64=0。必要なら利用側で解釈する。
    push_irq_event(irq as u32, 0);
    unsafe {
        crate::arch::x86_64::lapic::eoi();
        PICS.lock().notify_end_of_interrupt(PIC_1_OFFSET + irq);
    }
}

macro_rules! declare_generic_irq_handler {
    ($name:ident, $irq:expr) => {
        pub(super) extern "x86-interrupt" fn $name(_stack_frame: InterruptStackFrame) {
            generic_irq_service($irq);
        }
    };
}

declare_generic_irq_handler!(irq2_handler, 2);
declare_generic_irq_handler!(irq3_handler, 3);
declare_generic_irq_handler!(irq5_handler, 5);
declare_generic_irq_handler!(irq6_handler, 6);
declare_generic_irq_handler!(irq7_handler, 7);
declare_generic_irq_handler!(irq8_handler, 8);
declare_generic_irq_handler!(irq9_handler, 9);
declare_generic_irq_handler!(irq10_handler, 10);
declare_generic_irq_handler!(irq13_handler, 13);
declare_generic_irq_handler!(irq14_handler, 14);
declare_generic_irq_handler!(irq15_handler, 15);

/// Doorbell IPI handler: execute deferred, minimal actions outside timer ISR
pub(super) extern "x86-interrupt" fn doorbell_interrupt_handler(stack_frame: InterruptStackFrame) {
    let core = crate::arch::x86_64::cpu::current_core_id();
    crate::arch::x86_64::paging::service_pending_tlb_shootdown_for_current_core();
    let armed = crate::arch::x86_64::syscall::HANDOFF_ARMED[core]
        .load(core::sync::atomic::Ordering::Acquire);
    let req = crate::arch::x86_64::syscall::HANDOFF_RESUME_REQ[core]
        .load(core::sync::atomic::Ordering::Acquire);
    if armed && req {
        let cpl = (stack_frame.code_segment & 0x3) as u8;
        if cpl != 3 {
            if handoff_log_should_emit(HandoffLogKind::Doorbell, ((core as u64) << 8) | cpl as u64)
            {
                crate::serial_println!(
                    "[SCHED][HANDOFF][doorbell] defer resume (core={} cpl={})",
                    core,
                    cpl
                );
            }
            crate::arch::x86_64::lapic::eoi();
            return;
        }
        // Clear first to avoid re-entry
        crate::arch::x86_64::syscall::HANDOFF_RESUME_REQ[core]
            .store(false, core::sync::atomic::Ordering::Release);
        crate::arch::x86_64::syscall::HANDOFF_ARMED[core]
            .store(false, core::sync::atomic::Ordering::Release);
        crate::arch::x86_64::syscall::HANDOFF_WALL[core]
            .store(0, core::sync::atomic::Ordering::Release);
        if handoff_log_should_emit(HandoffLogKind::Doorbell, core as u64) {
            crate::serial_println!(
                "[SCHED][HANDOFF][doorbell] resume parent now (core={})",
                core
            );
        }
        // EOI before we leave via iret to user
        crate::arch::x86_64::lapic::eoi();
        // 共通経路で親へ戻る（戻らない）
        crate::arch::x86_64::syscall::resume_parent_common();
    }
    // Nothing to do; just EOI.
    crate::arch::x86_64::lapic::eoi();
}
