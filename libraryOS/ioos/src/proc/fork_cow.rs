// ---- Local fork/clone (COW v0) ----------------------------------------------

use kagiroi_compat_rt as lc_fork_cow;

const PAGE_SIZE: usize = 4096;
const CLONE_VM: u64 = 0x0000_0100;
const FORK_TRAMP_STACK_PAGES: usize = 4;
const FORK_TRAMP_GUARD_BYTES: usize = 256;

#[cfg(target_arch = "aarch64")]
const HEAP_BASE: usize = 0x0000_0003_3000_0000;
#[cfg(not(target_arch = "aarch64"))]
const HEAP_BASE: usize = 0x0000_4000_0000;

#[cfg(target_arch = "aarch64")]
const FORK_TRAMP_STACK_BASE: usize = 0x0000_0003_34E0_0000;
#[cfg(not(target_arch = "aarch64"))]
const FORK_TRAMP_STACK_BASE: usize = 0x0000_6FFF_6FF0_0000;

#[derive(Clone, Copy, Debug, Default)]
struct ForkPgfaultConfig {
    handler: u64,
    stack_top: u64,
    stack_size: u64,
}

impl ForkPgfaultConfig {
    const fn new() -> Self {
        Self {
            handler: 0,
            stack_top: 0,
            stack_size: 0,
        }
    }
}

static FORK_PGFAULT: Mutex<ForkPgfaultConfig> = Mutex::new(ForkPgfaultConfig::new());

pub fn register_fork_pgfault(handler: usize, stack_top: usize, stack_size: usize) {
    let mut guard = FORK_PGFAULT.lock();
    guard.handler = handler as u64;
    guard.stack_top = stack_top as u64;
    guard.stack_size = stack_size as u64;
}

fn fork_pgfault_config() -> ForkPgfaultConfig {
    *FORK_PGFAULT.lock()
}

#[cfg(target_arch = "x86_64")]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ForkContext {
    rbx: usize,
    rbp: usize,
    r12: usize,
    r13: usize,
    r14: usize,
    r15: usize,
    rsp: usize,
    rip: usize,
}

#[cfg(target_arch = "aarch64")]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ForkContext {
    x19: usize,
    x20: usize,
    x21: usize,
    x22: usize,
    x23: usize,
    x24: usize,
    x25: usize,
    x26: usize,
    x27: usize,
    x28: usize,
    x29: usize,
    x30: usize,
    sp: usize,
    pc: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ForkStartConfig {
    flags: u32,
    _reserved: u32,
    pgfault_handler: u64,
    pgfault_stack_top: u64,
    pgfault_stack_size: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ForkTrampolineFrame {
    ctx: ForkContext,
    start: ForkStartConfig,
}

const FORK_FLAG_SHARE_VM: u32 = 1 << 0;

#[cfg(target_arch = "x86_64")]
unsafe fn capture_context(ctx: &mut ForkContext) -> usize {
    let ret: usize;
    unsafe {
        asm!(
            "mov [rdi + 0], rbx",
            "mov [rdi + 8], rbp",
            "mov [rdi + 16], r12",
            "mov [rdi + 24], r13",
            "mov [rdi + 32], r14",
            "mov [rdi + 40], r15",
            "lea rax, [rsp]",
            "mov [rdi + 48], rax",
            "lea rax, [rip + 2f]",
            "mov [rdi + 56], rax",
            "xor eax, eax",
            "2:",
            out("rax") ret,
            in("rdi") ctx,
            options(nostack)
        );
    }
    ret
}

#[cfg(target_arch = "aarch64")]
unsafe fn capture_context(ctx: &mut ForkContext) -> usize { unsafe {
    let ret: usize;
    asm!(
        "mov x9, x0",
        "stp x19, x20, [x9, #0]",
        "stp x21, x22, [x9, #16]",
        "stp x23, x24, [x9, #32]",
        "stp x25, x26, [x9, #48]",
        "stp x27, x28, [x9, #64]",
        "stp x29, x30, [x9, #80]",
        "mov x1, sp",
        "str x1, [x9, #96]",
        "adr x1, 2f",
        "str x1, [x9, #104]",
        "mov x0, #0",
        "2:",
        inout("x0") ctx => ret,
        out("x1") _,
        out("x9") _,
        options(nostack)
    );
    ret
}}

#[cfg(target_arch = "x86_64")]
unsafe fn restore_context(ctx: *const ForkContext, ret: usize) -> ! {
    unsafe {
        asm!(
            "mov rax, rsi",
            "mov rbx, [rdi + 0]",
            "mov rbp, [rdi + 8]",
            "mov r12, [rdi + 16]",
            "mov r13, [rdi + 24]",
            "mov r14, [rdi + 32]",
            "mov r15, [rdi + 40]",
            "mov rsp, [rdi + 48]",
            "jmp [rdi + 56]",
            in("rdi") ctx,
            in("rsi") ret,
            options(noreturn)
        );
    }
}

#[cfg(target_arch = "aarch64")]
unsafe fn restore_context(ctx: *const ForkContext, ret: usize) -> ! { unsafe {
    asm!(
        "mov x2, x0",
        "mov x0, x1",
        "ldp x19, x20, [x2, #0]",
        "ldp x21, x22, [x2, #16]",
        "ldp x23, x24, [x2, #32]",
        "ldp x25, x26, [x2, #48]",
        "ldp x27, x28, [x2, #64]",
        "ldp x29, x30, [x2, #80]",
        "ldr x3, [x2, #96]",
        "mov sp, x3",
        "ldr x3, [x2, #104]",
        "br x3",
        in("x0") ctx,
        in("x1") ret,
        clobber_abi("C"),
        options(noreturn)
    );
}}

#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "C" fn fork_trampoline() -> ! {
    naked_asm!(
        "mov rdi, [rsp]",
        "add rsp, 8",
        "jmp {body}",
        body = sym fork_trampoline_body
    );
}

#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C" fn fork_trampoline() -> ! {
    naked_asm!(
        "ldr x0, [sp]",
        "add sp, sp, #16",
        "b {body}",
        body = sym fork_trampoline_body
    );
}

extern "C" fn fork_trampoline_body(frame: *const ForkTrampolineFrame) -> ! {
    let Some(frame) = (unsafe { frame.as_ref() }) else {
        loop {
            core::hint::spin_loop();
        }
    };
    if frame.start.pgfault_handler != 0 && frame.start.pgfault_stack_top != 0 {
        let cfg = pgfault::ExoPgfaultConfigV1 {
            version: pgfault::PGFAULT_CONFIG_VERSION_V1,
            flags: pgfault::PGFAULT_FLAG_NONE,
            handler: frame.start.pgfault_handler,
            stack_top: frame.start.pgfault_stack_top,
            reserved: [0; 2],
        };
        match lc_fork_cow::sys_exo_set_pgfault_v1(&cfg) {
            Ok(true) => {}
            Ok(false) => {
                lc_fork_cow::sys_exo_set_pgfault(frame.start.pgfault_handler as usize);
            }
            Err(_) => {}
        }
    }
    unsafe { restore_context(&frame.ctx, 1) }
}

#[cfg(target_arch = "x86_64")]
fn current_sp() -> usize {
    let sp: usize;
    unsafe {
        asm!("mov {}, rsp", out(reg) sp, options(nostack, preserves_flags));
    }
    sp
}

#[cfg(target_arch = "aarch64")]
fn current_sp() -> usize {
    let sp: usize;
    unsafe {
        asm!("mov {}, sp", out(reg) sp, options(nostack, preserves_flags));
    }
    sp
}

fn align_down(addr: usize) -> usize {
    addr & !(PAGE_SIZE - 1)
}

fn align_up(addr: usize) -> usize {
    (addr + PAGE_SIZE - 1) & !(PAGE_SIZE - 1)
}

fn normalize_perm(perm: PagePerm) -> PagePerm {
    let mut out = perm;
    if perm.contains(PagePerm::W) || perm.contains(PagePerm::X) {
        out |= PagePerm::R;
    }
    out
}

fn perm_without_w(perm: PagePerm) -> PagePerm {
    let mut out = perm;
    out.remove(PagePerm::W);
    out
}

fn query_pfn(uva: usize) -> Result<Option<u32>> {
    let mut buf = [0u64; 2];
    let wrote = lc_fork_cow::sys_debug_pte_query(uva, 1, buf.as_mut_ptr() as usize)?;
    if wrote == 0 {
        return Ok(None);
    }
    let flags = buf[0];
    let pa = buf[1];
    if (flags & 0x1) == 0 || pa == 0 {
        return Ok(None);
    }
    Ok(Some((pa >> 12) as u32))
}

fn cap_from_pfn(pfn: u32) -> Result<Capability> {
    let res = ResId::make(0, pfn);
    let rights = Rights::R | Rights::W | Rights::D;
    let (capability, disposition) = lc_fork_cow::exo_claim_with_disposition(res, rights)?;
    if disposition != abi::capability::ClaimDispositionV1::AlreadyOwnedByCaller {
        return Err(Error::PermissionDenied);
    }
    Ok(capability)
}

fn scan_region_down(start: usize, max_pages: usize) -> Result<usize> {
    let mut page = align_down(start);
    let mut remaining = max_pages;
    loop {
        if remaining == 0 {
            break;
        }
        if query_pfn(page)?.is_none() {
            break;
        }
        let next = page.saturating_sub(PAGE_SIZE);
        if next >= page {
            break;
        }
        page = next;
        remaining = remaining.saturating_sub(1);
    }
    Ok(page)
}

fn scan_region_up(start: usize, max_pages: usize) -> Result<usize> {
    let mut page = align_down(start);
    let mut remaining = max_pages;
    loop {
        if remaining == 0 {
            break;
        }
        let next = page.saturating_add(PAGE_SIZE);
        if next <= page {
            break;
        }
        if query_pfn(next)?.is_none() {
            break;
        }
        page = next;
        remaining = remaining.saturating_sub(1);
    }
    Ok(page.saturating_add(PAGE_SIZE))
}

fn auto_register_regions(rip: usize, rsp: usize) {
    if !cow::regions_snapshot().is_empty() {
        return;
    }
    const MAX_SCAN_PAGES: usize = 4096;
    if let Ok(start) = scan_region_down(rip, MAX_SCAN_PAGES / 2) {
        if let Ok(end) = scan_region_up(rip, MAX_SCAN_PAGES / 2) {
            if end > start {
                let _ = cow::register_region(
                    start,
                    end - start,
                    PagePerm::R | PagePerm::W | PagePerm::X,
                );
            }
        }
    }
    if let Ok(start) = scan_region_down(rsp, 512) {
        if let Ok(end) = scan_region_up(rsp, 512) {
            if end > start {
                let _ = cow::register_region(start, end - start, PagePerm::R | PagePerm::W);
            }
        }
    }
    if let Ok(brk_end) = lc_fork_cow::sys_brk(0) {
        if brk_end > HEAP_BASE {
            let _ = cow::register_region(HEAP_BASE, brk_end - HEAP_BASE, PagePerm::R | PagePerm::W);
        }
    }
}

fn map_page_into_child(child: &ProcCap, page: usize, perm: PagePerm) -> Result<()> {
    let Some(pfn) = query_pfn(page)? else {
        return Ok(());
    };
    let cap = cap_from_pfn(pfn)?;
    lc_fork_cow::exo_page_map(child.root_authority(), &cap, page, perm.into())?;
    Ok(())
}

fn map_internal_pages(child: &ProcCap) -> Result<()> {
    for page in cow::internal_pages() {
        let _ = map_page_into_child(child, page, PagePerm::R | PagePerm::W);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Default)]
struct ForkExclude {
    pgfault_base: usize,
    pgfault_end: usize,
}

impl ForkExclude {
    fn contains(&self, page: usize) -> bool {
        if self.pgfault_end > self.pgfault_base
            && page >= self.pgfault_base
            && page < self.pgfault_end
        {
            return true;
        }
        cow::is_internal_page(page)
    }
}

fn map_regions_with_cow(
    child: &ProcCap,
    regions: &[(usize, usize, PagePerm)],
    share_vm: bool,
    exclude: ForkExclude,
) -> Result<()> {
    for (start, end, perm_raw) in regions.iter().copied() {
        if end <= start {
            continue;
        }
        let perm = normalize_perm(perm_raw);
        let cow_perm = if share_vm { perm } else { perm_without_w(perm) };
        let mut page = align_down(start);
        let end = align_up(end);
        while page < end {
            if exclude.contains(page) {
                let _ = map_page_into_child(child, page, perm);
                page = page.saturating_add(PAGE_SIZE);
                continue;
            }
            let Some(pfn) = query_pfn(page)? else {
                page = page.saturating_add(PAGE_SIZE);
                continue;
            };
            let cap = cap_from_pfn(pfn)?;
            lc_fork_cow::exo_page_map(child.root_authority(), &cap, page, cow_perm.into())?;
            if !share_vm && perm.contains(PagePerm::W) {
                let _ = lc_fork_cow::exo_page_map_rootless(&cap, page, cow_perm.into());
            }
            page = page.saturating_add(PAGE_SIZE);
        }
    }
    Ok(())
}

fn setup_pgfault_stack(child: &ProcCap, cfg: ForkPgfaultConfig) -> Result<ForkPgfaultConfig> {
    if cfg.handler == 0 || cfg.stack_top == 0 {
        return Ok(cfg);
    }
    let size = if cfg.stack_size == 0 {
        (FORK_TRAMP_STACK_PAGES as u64).saturating_mul(PAGE_SIZE as u64)
    } else {
        cfg.stack_size
    };
    let top = align_up(cfg.stack_top as usize) as u64;
    let base = top.saturating_sub(size);
    let mut page = base as usize;
    let end = (base + size) as usize;
    let perm = Perm::R | Perm::W;
    while page < end {
        lc_fork_cow::exo_alloc_and_map(child.root_authority(), page, perm)?;
        page = page.saturating_add(PAGE_SIZE);
    }
    Ok(ForkPgfaultConfig {
        handler: cfg.handler,
        stack_top: top,
        stack_size: size,
    })
}

fn setup_trampoline_stack(child: &ProcCap, frame: &ForkTrampolineFrame) -> Result<usize> {
    let size = FORK_TRAMP_STACK_PAGES * PAGE_SIZE;
    let base = FORK_TRAMP_STACK_BASE;
    let perm = Perm::R | Perm::W;
    let mut page = base;
    let end = base.saturating_add(size);
    while page < end {
        lc_fork_cow::exo_alloc_and_map(child.root_authority(), page, perm)?;
        page = page.saturating_add(PAGE_SIZE);
    }
    let stack_top = base.saturating_add(size);
    let frame_size = core::mem::size_of::<ForkTrampolineFrame>();
    let frame_addr = align_down(stack_top.saturating_sub(frame_size + FORK_TRAMP_GUARD_BYTES));
    let ptr_slot = {
        #[cfg(target_arch = "aarch64")]
        {
            stack_top.saturating_sub(16)
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            stack_top.saturating_sub(8)
        }
    };
    lc_fork_cow::exo_memcpy(
        child.root_authority(),
        frame_addr,
        frame as *const _ as usize,
        frame_size,
    )?;
    lc_fork_cow::exo_memcpy(
        child.root_authority(),
        ptr_slot,
        &frame_addr as *const _ as usize,
        core::mem::size_of::<usize>(),
    )?;
    Ok(ptr_slot)
}

fn fork_local_cow(flags: u64, child_stack: usize) -> Result<ProcessId> {
    let mut ctx = ForkContext::default();
    let resumed = unsafe { capture_context(&mut ctx) };
    if resumed != 0 {
        return Ok(ProcessId(0));
    }
    let share_vm = (flags & CLONE_VM) != 0;
    let mut child_ctx = ctx;
    if child_stack != 0 {
        let aligned = child_stack & !0xFusize;
        #[cfg(target_arch = "aarch64")]
        {
            child_ctx.sp = aligned;
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            child_ctx.rsp = aligned;
        }
    }

    let rip = {
        #[cfg(target_arch = "aarch64")]
        {
            child_ctx.pc
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            child_ctx.rip
        }
    };
    auto_register_regions(rip, current_sp());
    let regions = cow::regions_snapshot();
    if regions.is_empty() {
        return Err(Error::NotFound);
    }
    let ns_cfg = ::kagiroi_rt::process::getpid()
        .ok()
        .and_then(|pid| namespace(pid).ok());
    let child = if let Some(cfg) = ns_cfg.as_ref() {
        create_with_namespace(Some(cfg))?
    } else {
        create()?
    };

    let mut pg_cfg = fork_pgfault_config();
    if !share_vm && (pg_cfg.handler == 0 || pg_cfg.stack_top == 0) {
        return Err(Error::NotFound);
    }
    let mut exclude = ForkExclude::default();
    if pg_cfg.stack_top != 0 {
        let size = if pg_cfg.stack_size == 0 {
            (FORK_TRAMP_STACK_PAGES * PAGE_SIZE) as u64
        } else {
            pg_cfg.stack_size
        };
        let top = align_up(pg_cfg.stack_top as usize);
        let base = top.saturating_sub(size as usize);
        exclude.pgfault_base = base;
        exclude.pgfault_end = top;
    }

    map_internal_pages(&child)?;
    map_regions_with_cow(&child, &regions, share_vm, exclude)?;
    pg_cfg = setup_pgfault_stack(&child, pg_cfg)?;

    let frame = ForkTrampolineFrame {
        ctx: child_ctx,
        start: ForkStartConfig {
            flags: if share_vm { FORK_FLAG_SHARE_VM } else { 0 },
            _reserved: 0,
            pgfault_handler: pg_cfg.handler,
            pgfault_stack_top: pg_cfg.stack_top,
            pgfault_stack_size: pg_cfg.stack_size,
        },
    };
    let entry_stack = setup_trampoline_stack(&child, &frame)?;
    set_entry(&child, fork_trampoline as *const () as usize, entry_stack)?;

    let _ = ::kagiroi_rt::process::sched_ready_hint(child.pid());
    job_register(child.pid());

    if let Ok(parent_pid) = ::kagiroi_rt::process::getpid() {
        let kind = if share_vm {
            abi::proc_event::ProcEventKindV1::Clone
        } else {
            abi::proc_event::ProcEventKindV1::Fork
        };
        let mut rec = abi::proc_event::ProcEventRecordV1::new(kind, child.pid(), 0, 0);
        rec.aux = parent_pid as u64;
        let _ = libos_common::proc_event::emit_record(rec);
    }

    Ok(ProcessId(child.pid()))
}
