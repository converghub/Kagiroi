// Observation records are staged and all resource guards are dropped before
// copyout. An exact in-flight mapping writer may finish before the copy starts.
use crate::arch::aarch64::usermode::copy::copy_bytes_to_user_quiescent_diagnostic as copy_snapshot_to_user;

/// A native call's own input, read with no lock or custody held and before
/// any effect: it waits for an exact writer of the caller's address space
/// (another core mapping or unmapping there, as the Kernel does in a
/// server's connection windows) instead of being refused for a moment. That
/// refusal came back as the call's EFAULT or EINVAL, which a server reads as
/// a bad buffer and the end of its loop (12-10). A range that faults still
/// fails. Never call it while holding a lock, a pin or a claim a writer of
/// the address space may need.
pub(super) fn copy_unlocked_from_user(src: u64, out: &mut [u8]) -> Result<(), ()> {
    crate::arch::aarch64::usermode::copy::copy_bytes_from_user_quiescent_diagnostic(src, out)
        .map_err(|_| ())
}

/// The output side of `copy_unlocked_from_user`, under the same conditions.
pub(super) fn copy_unlocked_to_user(dst: u64, bytes: &[u8]) -> Result<(), ()> {
    copy_snapshot_to_user(dst, bytes).map_err(|_| ())
}
use abi::errno::EBUSY;
use abi::{errno, syscall};
#[cfg(kagiroi_linux_personality_active)]
use alloc::vec;
use alloc::vec::Vec;
use core::arch::asm;
use core::fmt::Write;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::arch::aarch64::cpu::{
    cache_clean_invalidate_range, cache_clean_range, cache_invalidate_range,
};
use crate::arch::aarch64::gic::{enable_gic_intid, enable_ppi, log_timer_state, set_ppi_pending};
use crate::arch::aarch64::irq::{
    ExoEvent, SYS_GET_SC_LOG, is_valid_irq_line, pop_scancode_queue, prepare_irq_binding_update,
    should_enable_gic_intid,
};
use crate::arch::aarch64::paging::{
    align_up_u64, alloc_user_pagetables, is_userhi12_uva, phys_to_virt,
};
use crate::arch::aarch64::timer::{TIMER_PPI, enable_timer, read_cntfrq, read_cntpct};
use crate::arch::aarch64::uart::UartWriter;
use crate::arch::aarch64::usermode::context::invalidate_context;
use crate::arch::aarch64::usermode::{
    TrapFrame, copy_bytes_from_user, copy_bytes_to_user, prefault_user_write_range, switch_to_pid,
    validate_user_range, walk_user_pte, with_ttbr0_for_pid,
};
use crate::cap::resid::ResId;

static TELEMETRY_STALL_ACTIVE: AtomicBool = AtomicBool::new(false);
static TELEMETRY_STALL_LAST_TICK: AtomicU64 = AtomicU64::new(0);
static TELEMETRY_STALL_LAST_CNT: AtomicU64 = AtomicU64::new(0);
static TELEMETRY_STALL_LAST_KICK_CNT: AtomicU64 = AtomicU64::new(0);
static HANDOFF_RATE_WINDOW_TICK: [AtomicU64; crate::arch::aarch64::cpu::MAX_CORE] =
    [const { AtomicU64::new(0) }; crate::arch::aarch64::cpu::MAX_CORE];
static HANDOFF_RATE_COUNT: [AtomicU32; crate::arch::aarch64::cpu::MAX_CORE] =
    [const { AtomicU32::new(0) }; crate::arch::aarch64::cpu::MAX_CORE];
const HANDOFF_LEASE_SYSCALL_BUDGET_MAX: u8 = 4;
#[inline(always)]
fn handoff_core_index() -> usize {
    crate::sched::arch::current_core_id().min(crate::arch::aarch64::cpu::MAX_CORE - 1)
}

pub(crate) fn handoff_active() -> bool {
    let core = handoff_core_index();
    crate::sched::handoff::active_target(core).is_some()
}

pub(crate) fn handoff_target_pid() -> u32 {
    let core = handoff_core_index();
    crate::sched::handoff::active_target(core).unwrap_or(0)
}

fn handoff_target_pid_for_core(core: usize) -> u32 {
    crate::sched::handoff::active_target(core).unwrap_or(0)
}

fn handoff_quantum_to_syscall_budget(quantum: u64) -> u8 {
    if quantum == 0 {
        return 1;
    }
    core::cmp::min(quantum, HANDOFF_LEASE_SYSCALL_BUDGET_MAX as u64) as u8
}

fn handoff_disarm_current_core_with_reason(
    reason: crate::sched::handoff::HandoffAbortReason,
) -> bool {
    let core = handoff_core_index();
    let was_active = crate::sched::handoff::active_target(core).is_some();
    let _ = crate::sched::handoff::disarm_handoff(core, 0, reason);
    was_active
}

pub(crate) fn handoff_disarm_current_core() -> bool {
    handoff_disarm_current_core_with_reason(crate::sched::handoff::HandoffAbortReason::Manual)
}

pub(crate) fn handoff_arm_handoff_lease(
    core: usize,
    source_pid: u32,
    target_pid: u32,
    quantum: u64,
) -> Result<u32, crate::sched::handoff::HandoffError> {
    let budget = handoff_quantum_to_syscall_budget(quantum).max(1);
    crate::sched::handoff::arm_handoff(
        core,
        source_pid,
        target_pid,
        crate::sched::handoff::HandoffBudget::Syscalls(budget),
        crate::sched::handoff::HandoffReturnPolicy::ReturnToSource,
    )
}

pub(crate) fn handoff_consume_syscall_budget_on_trap(pid: u32, syscall_nr: usize) -> bool {
    let core = handoff_core_index();
    if pid == 0 {
        return handoff_disarm_current_core_with_reason(
            crate::sched::handoff::HandoffAbortReason::TargetMismatch,
        );
    }

    let had_active = crate::sched::handoff::active_target(core).is_some();
    match crate::sched::handoff::consume_syscall_budget(core, pid, syscall_nr) {
        crate::sched::handoff::HandoffTrapAction::None => false,
        crate::sched::handoff::HandoffTrapAction::ContinueTarget { .. } => true,
        crate::sched::handoff::HandoffTrapAction::ReturnToSource { .. }
        | crate::sched::handoff::HandoffTrapAction::Disarmed { .. } => had_active,
    }
}

pub(crate) fn handoff_resume_pid() -> u32 {
    crate::sched::handoff::resume_token_pid(handoff_core_index())
}

pub(crate) fn handoff_clear_resume_pid(pid: u32) -> bool {
    let core = handoff_core_index();
    let token = crate::sched::handoff::resume_token_snapshot(core).unwrap_or(
        crate::sched::handoff::HandoffResumeToken {
            pid: 0,
            generation: 0,
        },
    );
    let current = token.pid;
    if pid != 0 && current != pid {
        return false;
    }
    let source_pid = if pid != 0 { pid } else { current };
    let _ = crate::sched::handoff::clear_return_pending(core, source_pid, token.generation);
    let _ = crate::sched::handoff::clear_resume_token(core, pid);
    true
}

pub(crate) fn handoff_disarm_if_target(pid: u32) -> bool {
    let core = handoff_core_index();
    if !handoff_active() {
        return false;
    }
    if pid != 0 && handoff_target_pid_for_core(core) != pid {
        return false;
    }
    handoff_disarm_current_core()
}

pub(crate) static LAST_SYSCALL_NR: AtomicU32 = AtomicU32::new(0);
pub(crate) static LAST_SYSCALL_PID: AtomicU32 = AtomicU32::new(0);
static USER_PAGE_FAULT_COUNT: AtomicU64 = AtomicU64::new(0);
static LAST_USER_PAGE_FAULT_ADDR: AtomicU64 = AtomicU64::new(0);
static LAST_USER_PAGE_FAULT_CODE: AtomicU32 = AtomicU32::new(0);
static LAST_USER_PAGE_FAULT_PID: AtomicU32 = AtomicU32::new(0);
static RESUME_ENTRY: AtomicU64 = AtomicU64::new(0);
static RESUME_STACK: AtomicU64 = AtomicU64::new(0);
static RESUME_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
type Capability = abi::capability::CapToken;

const PROC_CONTROL_UVA: u64 = 0x0000_0003_3400_1000;
const PROC_CONTROL_MAGIC: u32 = 0x5052_4354; // "PRCT"
const PROC_CONTROL_VERSION: u32 = 1;
const PROC_CONTROL_FLAG_EXITED: u32 = 1 << 0;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcControlPageV1 {
    magic: u32,
    version: u32,
    flags: u32,
    reserved0: u32,
    pid: u32,
    exit_status: i32,
    exit_seq: u32,
    reserved1: u32,
    doorbell_res_id: u32,
    doorbell_rights: u32,
    doorbell_mac: u64,
    reserved2: [u8; 32],
}

const RIGHT_R: u32 = abi::capability::Rights::R.bits();
const RIGHT_W: u32 = abi::capability::Rights::W.bits();
const RIGHT_X: u32 = abi::capability::Rights::X.bits();
const RIGHT_M: u32 = abi::capability::Rights::M.bits();
const RIGHT_D: u32 = abi::capability::Rights::D.bits();

const PERM_R: u32 = 1 << 0;
const PERM_W: u32 = 1 << 1;
const PERM_X: u32 = 1 << 2;
const PERM_UC: u32 = 1 << 3;

#[inline(always)]
fn sanitize_serial_byte(byte: u8) -> u8 {
    match byte {
        b'\n' | b'\r' | b'\t' | 0x20..=0x7e => byte,
        _ => b'?',
    }
}

pub(crate) fn sys_write_uart(fd: u64, buf: u64, count: u64) -> isize {
    use abi::errno::EINVAL;

    if fd != 1 && fd != 2 {
        return -errno::ENOSYS;
    }
    if buf == 0 || count == 0 {
        return 0;
    }
    let len = match usize::try_from(count) {
        Ok(value) if value <= 4096 => value,
        _ => return -EINVAL,
    };
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(len).is_err() {
        return -errno::ENOMEM;
    }
    bytes.resize(len, 0);
    // A service's diagnostic line, read with no lock held: wait for a writer
    // of its address space instead of losing the line (12-10).
    if copy_unlocked_from_user(buf, bytes.as_mut_slice()).is_err() {
        return -errno::EFAULT;
    }
    for byte in &mut bytes {
        *byte = sanitize_serial_byte(*byte);
    }
    crate::arch::aarch64::uart::uart_put_service_bytes(&bytes);
    count as isize
}

pub(crate) fn sys_read_uart(fd: u64, buf: u64, count: u64) -> isize {
    use abi::errno::{EAGAIN, EINVAL};

    if fd != 0 {
        return -EINVAL;
    }
    let Some(_uart_rx_access) = crate::arch::aarch64::uart_rx_lease::try_begin_legacy_uart_rx_v1()
    else {
        return -EBUSY;
    };
    if buf == 0 || count == 0 {
        return 0;
    }
    let len = match usize::try_from(count) {
        Ok(v) if v <= 4096 => v,
        Err(_) => return -EINVAL,
        _ => return -EINVAL,
    };
    if !validate_user_range(buf, len) {
        return -EINVAL;
    }
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(len).is_err() {
        return -errno::ENOMEM;
    }
    while bytes.len() < len {
        let Some(b) = crate::arch::aarch64::uart::uart_read_byte() else {
            break;
        };
        bytes.push(b);
    }
    if bytes.is_empty() {
        return -EAGAIN;
    }
    if copy_bytes_to_user(buf, bytes.as_slice()).is_err() {
        return -errno::EFAULT;
    }
    bytes.len() as isize
}

pub(crate) fn sys_mmap(addr: u64, len: u64, prot: u64, flags: u64, fd: u64, offset: u64) -> isize {
    use abi::errno::ENOSYS;

    let pid = match crate::proc::current_pid() {
        Some(pid) => pid,
        None => {
            crate::serial_println!(
                "[MMAP] reject missing current PID addr=0x{:x} len=0x{:x}",
                addr,
                len
            );
            return -errno::ESRCH;
        }
    };
    if offset != 0 {
        crate::serial_println!(
            "[MMAP] reject: offset unsupported pid={} offset=0x{:x}",
            pid,
            offset
        );
        return -ENOSYS;
    }
    let is_anonymous = (flags & 0x20) != 0;
    if !is_anonymous && fd != u64::MAX && (fd as i64) != -1 {
        crate::serial_println!("[MMAP] reject: fd unsupported pid={} fd={}", pid, fd);
        return -ENOSYS;
    }
    let addr_opt = if addr == 0 { None } else { Some(addr) };
    let len = match usize::try_from(len) {
        Ok(v) => v,
        Err(_) => return -errno::EINVAL,
    };
    match crate::memory::proc_mem::mmap_anonymous(pid, addr_opt, len, prot as u32, flags as u32) {
        Ok(start) => start as isize,
        Err(errno) => {
            crate::serial_println!(
                "[MMAP] failed pid={} addr=0x{:x} len=0x{:x} prot=0x{:x} flags=0x{:x} errno={}",
                pid,
                addr,
                len,
                prot,
                flags,
                errno
            );
            -errno
        }
    }
}

pub(crate) fn sys_munmap(addr: u64, len: u64) -> isize {
    if addr == 0 {
        return -errno::EINVAL;
    }
    let pid = match crate::proc::current_pid() {
        Some(pid) => pid,
        None => return -errno::EPERM,
    };
    let len = match usize::try_from(len) {
        Ok(v) => v,
        Err(_) => return -errno::EINVAL,
    };
    match crate::memory::proc_mem::munmap(pid, addr, len) {
        Ok(()) => 0,
        Err(errno) => -errno,
    }
}

pub(crate) fn sys_mprotect(addr: u64, len: u64, prot: u64) -> isize {
    if addr == 0 || (addr & 0xFFF) != 0 {
        return -errno::EINVAL;
    }
    let pid = match crate::proc::current_pid() {
        Some(pid) => pid,
        None => return -errno::EPERM,
    };
    let len = match usize::try_from(len) {
        Ok(v) => v,
        Err(_) => return -errno::EINVAL,
    };
    if len == 0 {
        return 0;
    }
    let settled = u64::from(abi::syscall::PROT_SETTLED_V1);
    let changed = if prot & settled != 0 {
        u32::try_from(prot & !settled)
            .map_err(|_| errno::EINVAL)
            .and_then(|prot| crate::memory::proc_mem::settle_low_blocks(pid, addr, len, prot))
    } else {
        crate::memory::proc_mem::mprotect(pid, addr, len, prot as u32)
    };
    match changed {
        Ok(()) => 0,
        Err(code) => {
            crate::serial_println!(
                "[MPROTECT] failed pid={} addr=0x{:x} len=0x{:x} prot=0x{:x} errno={}",
                pid,
                addr,
                len,
                prot,
                code
            );
            -code
        }
    }
}

fn log_sink_capability_bytes(value: &abi::log::LogSinkCapabilityV1) -> &[u8] {
    unsafe {
        core::slice::from_raw_parts(
            (value as *const abi::log::LogSinkCapabilityV1).cast::<u8>(),
            core::mem::size_of::<abi::log::LogSinkCapabilityV1>(),
        )
    }
}

fn copy_log_sink_capability_from_user(
    cap_ptr: u64,
    cap_len: u64,
) -> Result<abi::log::LogSinkCapabilityV1, ()> {
    if cap_ptr == 0 || cap_len as usize != core::mem::size_of::<abi::log::LogSinkCapabilityV1>() {
        return Err(());
    }
    let mut value = abi::log::LogSinkCapabilityV1::default();
    let bytes = unsafe {
        core::slice::from_raw_parts_mut(
            (&mut value as *mut abi::log::LogSinkCapabilityV1).cast::<u8>(),
            core::mem::size_of::<abi::log::LogSinkCapabilityV1>(),
        )
    };
    copy_unlocked_from_user(cap_ptr, bytes).map_err(|_| ())?;
    Ok(value)
}

fn sys_log_register_sink(ring_uva: u64, total_len: u64, cap_ptr: u64, cap_len: u64) -> isize {
    let ring_uva = match usize::try_from(ring_uva) {
        Ok(v) => v,
        Err(_) => return -errno::EINVAL,
    };
    let total_len = match usize::try_from(total_len) {
        Ok(v) => v,
        Err(_) => return -errno::EINVAL,
    };
    if cap_ptr == 0 {
        return crate::log::sys_log_register_sink_current(ring_uva, total_len) as isize;
    }
    let request = match copy_log_sink_capability_from_user(cap_ptr, cap_len) {
        Ok(value) => value,
        Err(()) => return -errno::EINVAL,
    };
    crate::log::sys_log_register_sink_current_strict(ring_uva, total_len, &request, |capability| {
        copy_bytes_to_user(cap_ptr, log_sink_capability_bytes(capability)).is_ok()
    }) as isize
}

fn sys_log_bind(sink_id: u64, cap_ptr: u64, cap_len: u64) -> isize {
    let sink_id = match usize::try_from(sink_id) {
        Ok(v) => v,
        Err(_) => return -errno::EINVAL,
    };
    if cap_ptr == 0 {
        return crate::log::sys_log_bind_current(sink_id) as isize;
    }
    let capability = match copy_log_sink_capability_from_user(cap_ptr, cap_len) {
        Ok(value) => value,
        Err(()) => return -errno::EINVAL,
    };
    crate::log::sys_log_bind_current_strict(sink_id, &capability) as isize
}

fn sys_exo_set_pgfault(handler: u64) -> isize {
    crate::serial_println!("[DEBUG] sys_exo_set_pgfault: handler=0x{:x}", handler);
    crate::exo::exo_set_pgfault(handler);
    0
}

fn sys_exo_set_pgfault_v1(cfg_ptr: u64, cfg_len: u64) -> isize {
    use abi::errno::{EINVAL, EPERM};
    use abi::pgfault::{ExoPgfaultConfigV1, PGFAULT_CONFIG_VERSION_V1};

    if cfg_ptr == 0 || (cfg_len as usize) < core::mem::size_of::<ExoPgfaultConfigV1>() {
        return -EINVAL;
    }
    let Some(pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let mut raw = [0u8; core::mem::size_of::<ExoPgfaultConfigV1>()];
    if copy_unlocked_from_user(cfg_ptr, &mut raw).is_err() {
        return -EINVAL;
    }
    let cfg = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const ExoPgfaultConfigV1) };
    if cfg.version != PGFAULT_CONFIG_VERSION_V1 {
        return -EINVAL;
    }
    crate::proc::pgfault::set_config(pid, &cfg);
    crate::serial_println!(
        "[PF][upcall] config pid={} handler=0x{:x} stack=0x{:x} flags=0x{:x}",
        pid,
        cfg.handler,
        cfg.stack_top,
        cfg.flags
    );
    0
}

fn sys_exo_pgfault_return(tf: &mut TrapFrame) -> Result<(), isize> {
    use abi::errno::{EINVAL, EPERM};

    let Some(pid) = crate::proc::current_pid() else {
        return Err(-EPERM);
    };
    let elsewhere =
        el0_abort_access::resume_after_fault(tf.x(0), tf.x(1), tf.x(2)).map_err(|errno| -errno)?;
    let Some(mut ctx) = crate::proc::pgfault::take_context(pid) else {
        return Err(-EINVAL);
    };
    if let Some((pc, sp, value)) = elsewhere {
        ctx.elr_el1 = pc;
        ctx.sp_el0 = sp;
        ctx.regs[0] = value;
    }
    crate::proc::pgfault::end(pid);
    tf.set_regs(&ctx.regs);
    unsafe {
        asm!(
            "msr sp_el0, {sp}",
            "msr elr_el1, {pc}",
            "msr spsr_el1, {psr}",
            "msr tpidr_el0, {tp}",
            sp = in(reg) ctx.sp_el0,
            pc = in(reg) ctx.elr_el1,
            psr = in(reg) ctx.spsr_el1,
            tp = in(reg) ctx.tpidr_el0,
            options(nostack, preserves_flags)
        );
    }
    Ok(())
}

#[cfg(kagiroi_linux_personality_active)]
include!("rootfs_bound_read.rs");

#[cfg(kagiroi_linux_personality_active)]
fn sys_exo_rootfs_metadata_v1(
    [path_ptr, path_len, out_ptr, out_len, query, coordinate]: [u64; 6],
) -> isize {
    use abi::errno::{EFAULT, EINVAL};
    use abi::rootfs;
    if out_ptr == 0 {
        return -EINVAL;
    }
    let result = (|| match query {
        0 if coordinate == 0 && out_len == rootfs::METADATA_BYTES_V2 as u64 => {
            let path_bytes = copy_rootfs_path(path_ptr, path_len)?;
            let path = decode_rootfs_path(&path_bytes)?;
            #[cfg(kagiroi_linux_personality_active)]
            let metadata = crate::storage::boot_namespace::rootfs_metadata_path(path)?;
            copy_unlocked_to_user(out_ptr, metadata.bytes()).map_err(|_| -EFAULT)?;
            Ok(0)
        }
        #[cfg(kagiroi_linux_personality_active)]
        rootfs::PUBLIC_COMPONENT_QUERY_V2
            if out_len == rootfs::PUBLIC_COMPONENT_BYTES_V2 as u64 =>
        {
            let name = copy_rootfs_path(path_ptr, path_len)?;
            let (header, payload) = crate::storage::boot_namespace::public_component(
                coordinate,
                decode_rootfs_path(&name)?,
            )?;
            let start = out_ptr
                .checked_add(rootfs::PUBLIC_COMPONENT_HEADER_V2 as u64)
                .ok_or(-EFAULT)?;
            let bytes = payload.bytes();
            if !bytes.is_empty() {
                copy_unlocked_to_user(start, bytes).map_err(|_| -EFAULT)?;
            }
            copy_unlocked_to_user(out_ptr, &header.encode()).map_err(|_| -EFAULT)?;
            Ok((rootfs::PUBLIC_COMPONENT_HEADER_V2 + bytes.len()) as isize)
        }
        _ => Err(-EINVAL),
    })();
    result.unwrap_or_else(|errno| errno)
}

#[cfg(kagiroi_linux_personality_active)]
fn sys_exo_linux_compat_ephemeral_private_file_v1(
    request_ptr: u64,
    request_len: u64,
    reserved: u64,
) -> isize {
    use abi::linux_compat_ephemeral::{
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_BIND_CONSUMER_V1,
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_PUBLISH_V1,
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_REVOKE_OWNER_V1,
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_UNBIND_CONSUMER_OWNER_V1,
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_UNBIND_CONSUMER_PERMIT_V1,
        LinuxCompatEphemeralPrivateFileRequestV1,
        validate_linux_compat_ephemeral_private_file_request_v1,
    };

    if request_ptr == 0
        || reserved != 0
        || request_len as usize != LinuxCompatEphemeralPrivateFileRequestV1::wire_size()
    {
        return -errno::EINVAL;
    }
    let mut request_bytes = [0u8; core::mem::size_of::<LinuxCompatEphemeralPrivateFileRequestV1>()];
    if copy_unlocked_from_user(request_ptr, &mut request_bytes).is_err() {
        crate::cap::secret_bytes::zeroize(request_bytes.as_mut_slice());
        return -errno::EFAULT;
    }
    let mut request = unsafe {
        core::ptr::read_unaligned(
            request_bytes
                .as_ptr()
                .cast::<LinuxCompatEphemeralPrivateFileRequestV1>(),
        )
    };
    if validate_linux_compat_ephemeral_private_file_request_v1(&request).is_err() {
        request.volatile_zeroize_authority();
        crate::cap::secret_bytes::zeroize(request_bytes.as_mut_slice());
        return -errno::EINVAL;
    }
    let owner_pid = match crate::proc::current_pid() {
        Some(pid) if abi::proc::exact_pid_identity_is_valid_v1(pid) => pid,
        _ => {
            request.volatile_zeroize_authority();
            crate::cap::secret_bytes::zeroize(request_bytes.as_mut_slice());
            return -errno::ESRCH;
        }
    };
    let result = (|| match request.operation {
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_PUBLISH_V1 => {
            let mut path_bytes = vec![0u8; request.path_len as usize];
            if copy_unlocked_from_user(request.path_ptr, path_bytes.as_mut_slice()).is_err() {
                return -errno::EFAULT;
            }
            if path_bytes.contains(&0) {
                return -errno::EINVAL;
            }
            let path = match core::str::from_utf8(path_bytes.as_slice()) {
                Ok(path) => path,
                Err(_) => return -errno::EINVAL,
            };
            let mut data = vec![0u8; request.data_len as usize];
            if copy_unlocked_from_user(request.data_ptr, data.as_mut_slice()).is_err() {
                crate::cap::secret_bytes::zeroize(data.as_mut_slice());
                return -errno::EFAULT;
            }
            let owner_root = match request.take_publish_owner_root() {
                Ok(owner_root) => owner_root,
                Err(_) => return -errno::EINVAL,
            };
            match crate::storage::private_input::linux_compat_ephemeral_private_file_publish_v1(
                owner_pid, path, data, owner_root,
            ) {
                Ok(generation) => generation as isize,
                Err(error) => -error,
            }
        }
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_BIND_CONSUMER_V1 => {
            let permit = match request.take_consumer_permit() {
                Ok(permit) => permit,
                Err(_) => return -errno::EINVAL,
            };
            match crate::storage::private_input::linux_compat_ephemeral_private_file_bind_consumer_v1(
                owner_pid,
                &permit,
                request.consumer_pid,
                request.consumer_tgid,
            ) {
                Ok(()) => 0,
                Err(error) => -error,
            }
        }
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_UNBIND_CONSUMER_PERMIT_V1 => {
            let permit = match request.take_consumer_permit() {
                Ok(permit) => permit,
                Err(_) => return -errno::EINVAL,
            };
            match crate::storage::private_input::linux_compat_ephemeral_private_file_unbind_consumer_permit_v1(
                owner_pid,
                &permit,
                request.consumer_pid,
                request.consumer_tgid,
            ) {
                Ok(outcome) => outcome as isize,
                Err(error) => -error,
            }
        }
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_UNBIND_CONSUMER_OWNER_V1 => {
            let consumer_pid = request.consumer_pid;
            let consumer_tgid = request.consumer_tgid;
            let epoch = request.permit_epoch;
            let binding_context = request.binding_context_value();
            let authority = match request.take_owner_authority() {
                Ok(authority) => authority,
                Err(_) => return -errno::EINVAL,
            };
            match crate::storage::private_input::linux_compat_ephemeral_private_file_unbind_consumer_owner_v1(
                owner_pid,
                &authority,
                consumer_pid,
                consumer_tgid,
                epoch,
                binding_context,
            ) {
                Ok(outcome) => outcome as isize,
                Err(error) => -error,
            }
        }
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_OP_REVOKE_OWNER_V1 => {
            let authority = match request.take_owner_authority() {
                Ok(authority) => authority,
                Err(_) => return -errno::EINVAL,
            };
            match crate::storage::private_input::linux_compat_ephemeral_private_file_revoke_v1(
                owner_pid, &authority,
            ) {
                Ok(outcome) => outcome as isize,
                Err(error) => -error,
            }
        }
        _ => -errno::EINVAL,
    })();
    request.volatile_zeroize_authority();
    crate::cap::secret_bytes::zeroize(request_bytes.as_mut_slice());
    result
}

fn sys_exo_bind_stdout(ring_uva: u64, total_len: u64) -> isize {
    let ring_uva = match usize::try_from(ring_uva) {
        Ok(v) => v,
        Err(_) => return -errno::EINVAL,
    };
    let total_len = match usize::try_from(total_len) {
        Ok(v) => v,
        Err(_) => return -errno::EINVAL,
    };
    crate::log::sys_exo_bind_stdout_current(ring_uva, total_len) as isize
}

fn sys_sched_pull_next(_core: u64) -> isize {
    -errno::ENOSYS
}

fn sys_sched_fetch_preempted(_core: u64) -> isize {
    -errno::ENOSYS
}

fn sys_sched_preempt_event_query(core: u64, out_ptr: u64, out_len: u64) -> isize {
    let Ok(core_id) = usize::try_from(core) else {
        return -errno::EINVAL;
    };
    let required = core::mem::size_of::<abi::sched::SchedPreemptEventV1>();
    if out_ptr == 0 || out_len != required as u64 {
        return -errno::EINVAL;
    }
    let Some(consumer_pid) = crate::proc::current_pid() else {
        return -errno::ESRCH;
    };
    let authority =
        match crate::sched::acquire_preempt_event_consumer_authority(core_id, consumer_pid) {
            Ok(authority) => authority,
            Err(error) => return error,
        };
    let event = match crate::sched::query_preempted_event(core_id) {
        Ok(event) => event,
        Err(error) => return error,
    };
    let prepared = if event.state == abi::sched::PREEMPT_EVENT_STATE_PUBLISHED {
        match crate::sched::prepare_preempted_event_query(event, &authority) {
            Ok(prepared) => Some(prepared),
            Err(error) => return error,
        }
    } else {
        None
    };
    let bytes = unsafe {
        core::slice::from_raw_parts(
            (&event as *const abi::sched::SchedPreemptEventV1).cast::<u8>(),
            required,
        )
    };
    if copy_bytes_to_user(out_ptr, bytes).is_err() {
        return -errno::EFAULT;
    }
    if let Some(prepared) = prepared {
        prepared.commit();
    }
    0
}

fn sys_sched_preempt_event_ack(event_ptr: u64, event_len: u64) -> isize {
    let required = core::mem::size_of::<abi::sched::SchedPreemptEventV1>();
    if event_ptr == 0 || event_len != required as u64 {
        return -errno::EINVAL;
    }
    let mut raw = [0u8; core::mem::size_of::<abi::sched::SchedPreemptEventV1>()];
    if copy_unlocked_from_user(event_ptr, &mut raw).is_err() {
        return -errno::EFAULT;
    }
    let event = unsafe {
        core::ptr::read_unaligned(raw.as_ptr().cast::<abi::sched::SchedPreemptEventV1>())
    };
    let Some(consumer_pid) = crate::proc::current_pid() else {
        return -errno::ESRCH;
    };
    let core_id = match usize::try_from(event.core_id) {
        Ok(core_id) => core_id,
        Err(_) => return -errno::EINVAL,
    };
    let authority =
        match crate::sched::acquire_preempt_event_consumer_authority(core_id, consumer_pid) {
            Ok(authority) => authority,
            Err(error) => return error,
        };
    match crate::sched::ack_preempted_event(event, &authority) {
        Ok(()) => 0,
        Err(error) => error,
    }
}

fn sys_exo_sched_config_set(pid: u64, cfg_ptr: u64, cfg_len: u64) -> isize {
    use abi::errno::{EINVAL, ESRCH};
    use abi::sched::ProcSchedConfigV1;

    if cfg_ptr == 0 || cfg_len < core::mem::size_of::<ProcSchedConfigV1>() as u64 {
        return -EINVAL;
    }
    let Some(target_pid) = resolve_target_pid(pid) else {
        return -ESRCH;
    };
    let mut raw = [0u8; core::mem::size_of::<ProcSchedConfigV1>()];
    if copy_unlocked_from_user(cfg_ptr, &mut raw).is_err() {
        return -EINVAL;
    }
    let req = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const ProcSchedConfigV1) };
    match crate::sched::config_set(target_pid, &req) {
        Ok(()) => 0,
        Err(crate::sched::ConfigError::InvalidPid) => -ESRCH,
        Err(crate::sched::ConfigError::InvalidMask) => -EINVAL,
        Err(crate::sched::ConfigError::InvalidPolicy) => -EINVAL,
        Err(crate::sched::ConfigError::InvalidVersion) => -EINVAL,
    }
}

fn sys_exo_sched_config_get(pid: u64, out_ptr: u64, out_len: u64) -> isize {
    use abi::errno::{EINVAL, ESRCH};
    use abi::sched::ProcSchedConfigV1;

    if out_ptr == 0 || out_len < core::mem::size_of::<ProcSchedConfigV1>() as u64 {
        return -EINVAL;
    }
    let Some(target_pid) = resolve_target_pid(pid) else {
        return -ESRCH;
    };
    let mut cfg = ProcSchedConfigV1::default();
    if let Err(err) = crate::sched::config_get(target_pid, &mut cfg) {
        return match err {
            crate::sched::ConfigError::InvalidPid => -ESRCH,
            crate::sched::ConfigError::InvalidMask => -EINVAL,
            crate::sched::ConfigError::InvalidPolicy => -EINVAL,
            crate::sched::ConfigError::InvalidVersion => -EINVAL,
        };
    }
    let bytes = unsafe {
        core::slice::from_raw_parts(
            &cfg as *const ProcSchedConfigV1 as *const u8,
            core::mem::size_of::<ProcSchedConfigV1>(),
        )
    };
    if copy_unlocked_to_user(out_ptr, bytes).is_err() {
        return -EINVAL;
    }
    0
}

fn sys_exo_sched_affinity_set(pid: u64, cfg_ptr: u64, cfg_len: u64) -> isize {
    use abi::errno::{EINVAL, ESRCH};
    use abi::sched::ProcSchedAffinityV1;

    if cfg_ptr == 0 || cfg_len < core::mem::size_of::<ProcSchedAffinityV1>() as u64 {
        return -EINVAL;
    }
    let Some(target_pid) = resolve_target_pid(pid) else {
        return -ESRCH;
    };
    let mut raw = [0u8; core::mem::size_of::<ProcSchedAffinityV1>()];
    if copy_unlocked_from_user(cfg_ptr, &mut raw).is_err() {
        return -EINVAL;
    }
    let req = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const ProcSchedAffinityV1) };
    match crate::sched::affinity_set(target_pid, &req) {
        Ok(()) => 0,
        Err(crate::sched::ConfigError::InvalidPid) => -ESRCH,
        Err(crate::sched::ConfigError::InvalidMask) => -EINVAL,
        Err(crate::sched::ConfigError::InvalidPolicy) => -EINVAL,
        Err(crate::sched::ConfigError::InvalidVersion) => -EINVAL,
    }
}

fn sys_exo_sched_affinity_get(pid: u64, out_ptr: u64, out_len: u64) -> isize {
    use abi::errno::{EINVAL, ESRCH};
    use abi::sched::ProcSchedAffinityV1;

    if out_ptr == 0 || out_len < core::mem::size_of::<ProcSchedAffinityV1>() as u64 {
        return -EINVAL;
    }
    let Some(target_pid) = resolve_target_pid(pid) else {
        return -ESRCH;
    };
    let mut cfg = ProcSchedAffinityV1::default();
    if let Err(err) = crate::sched::affinity_get(target_pid, &mut cfg) {
        return match err {
            crate::sched::ConfigError::InvalidPid => -ESRCH,
            crate::sched::ConfigError::InvalidMask => -EINVAL,
            crate::sched::ConfigError::InvalidPolicy => -EINVAL,
            crate::sched::ConfigError::InvalidVersion => -EINVAL,
        };
    }
    let bytes = unsafe {
        core::slice::from_raw_parts(
            &cfg as *const ProcSchedAffinityV1 as *const u8,
            core::mem::size_of::<ProcSchedAffinityV1>(),
        )
    };
    if copy_unlocked_to_user(out_ptr, bytes).is_err() {
        return -EINVAL;
    }
    0
}

fn sys_exo_irq_affinity_set(irq_line: u64, cfg_ptr: u64, cfg_len: u64) -> isize {
    use abi::errno::{EINVAL, EPERM};
    use abi::event::IrqAffinityV1;

    if cfg_ptr == 0 || cfg_len < core::mem::size_of::<IrqAffinityV1>() as u64 {
        return -EINVAL;
    }
    let Some(owner_pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let irq_line = irq_line as u32;
    if !crate::event::is_valid_irq_line(irq_line) {
        return -EINVAL;
    }
    if !crate::event::is_irq_owner(owner_pid, irq_line) {
        return -EPERM;
    }
    let mut raw = [0u8; core::mem::size_of::<IrqAffinityV1>()];
    if copy_unlocked_from_user(cfg_ptr, &mut raw).is_err() {
        return -EINVAL;
    }
    let req = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const IrqAffinityV1) };
    if req.version != abi::event::IRQ_AFFINITY_VERSION_V1 {
        return -EINVAL;
    }
    let online = crate::sched::arch::online_cpu_bitmap();
    let mask = req.mask & online;
    if mask == 0 {
        return -EINVAL;
    }
    if crate::event::set_irq_affinity_mask(owner_pid, irq_line, mask) {
        0
    } else {
        -EPERM
    }
}

fn sys_exo_irq_affinity_get(irq_line: u64, out_ptr: u64, out_len: u64) -> isize {
    use abi::errno::EINVAL;
    use abi::event::IrqAffinityV1;

    if out_ptr == 0 || out_len < core::mem::size_of::<IrqAffinityV1>() as u64 {
        return -EINVAL;
    }
    let irq_line = irq_line as u32;
    if !crate::event::is_valid_irq_line(irq_line) {
        return -EINVAL;
    }
    let mask = crate::event::irq_affinity_mask(irq_line);
    let cfg = IrqAffinityV1 {
        version: abi::event::IRQ_AFFINITY_VERSION_V1,
        mask,
        reserved: 0,
    };
    let bytes = unsafe {
        core::slice::from_raw_parts(
            &cfg as *const IrqAffinityV1 as *const u8,
            core::mem::size_of::<IrqAffinityV1>(),
        )
    };
    if copy_unlocked_to_user(out_ptr, bytes).is_err() {
        return -EINVAL;
    }
    0
}

fn sys_sched_reservation_create(spec_ptr: u64, spec_len: u64, out_ptr: u64, out_len: u64) -> isize {
    use abi::errno::{EINVAL, EPERM};
    if spec_ptr == 0 || out_ptr == 0 {
        return -EINVAL;
    }
    if spec_len < core::mem::size_of::<abi::sched::SchedReservationV1>() as u64
        || out_len < core::mem::size_of::<crate::cap::Capability>() as u64
    {
        return -EINVAL;
    }
    let Some(owner_pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let mut raw = [0u8; core::mem::size_of::<abi::sched::SchedReservationV1>()];
    if copy_unlocked_from_user(spec_ptr, &mut raw).is_err() {
        return -EINVAL;
    }
    let spec =
        unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const abi::sched::SchedReservationV1) };
    match crate::sched::reservation::create(owner_pid, &spec) {
        Ok(cap) => {
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    &cap as *const crate::cap::Capability as *const u8,
                    core::mem::size_of::<crate::cap::Capability>(),
                )
            };
            if copy_unlocked_to_user(out_ptr, bytes).is_err() {
                return -EINVAL;
            }
            0
        }
        Err(err) => crate::sched::reservation::errno_from(err),
    }
}

fn sys_sched_reservation_update(cap_ptr: u64, spec_ptr: u64, spec_len: u64) -> isize {
    use abi::errno::{EINVAL, EPERM};
    if cap_ptr == 0 || spec_ptr == 0 {
        return -EINVAL;
    }
    if spec_len < core::mem::size_of::<abi::sched::SchedReservationV1>() as u64 {
        return -EINVAL;
    }
    let Some(owner_pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let mut cap_raw = [0u8; core::mem::size_of::<crate::cap::Capability>()];
    if copy_unlocked_from_user(cap_ptr, &mut cap_raw).is_err() {
        return -EINVAL;
    }
    let cap =
        unsafe { core::ptr::read_unaligned(cap_raw.as_ptr() as *const crate::cap::Capability) };
    if !crate::cap::verify(&cap) {
        return -EPERM;
    }
    let rights = crate::cap::Rights::from_bits_truncate(cap.rights);
    if !rights.contains(crate::cap::Rights::W) {
        return -EPERM;
    }
    let mut raw = [0u8; core::mem::size_of::<abi::sched::SchedReservationV1>()];
    if copy_unlocked_from_user(spec_ptr, &mut raw).is_err() {
        return -EINVAL;
    }
    let spec =
        unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const abi::sched::SchedReservationV1) };
    match crate::sched::reservation::update(owner_pid, &cap, &spec) {
        Ok(()) => 0,
        Err(err) => crate::sched::reservation::errno_from(err),
    }
}

fn sys_sched_reservation_attach(cap_ptr: u64, pid: u64) -> isize {
    use abi::errno::{EINVAL, EPERM};
    if cap_ptr == 0 {
        return -EINVAL;
    }
    let Ok(target_pid) = u32::try_from(pid) else {
        return -EINVAL;
    };
    let Some(owner_pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let mut cap_raw = [0u8; core::mem::size_of::<crate::cap::Capability>()];
    if copy_unlocked_from_user(cap_ptr, &mut cap_raw).is_err() {
        return -EINVAL;
    }
    let cap =
        unsafe { core::ptr::read_unaligned(cap_raw.as_ptr() as *const crate::cap::Capability) };
    if !crate::cap::verify(&cap) {
        return -EPERM;
    }
    let rights = crate::cap::Rights::from_bits_truncate(cap.rights);
    if !rights.contains(crate::cap::Rights::W) {
        return -EPERM;
    }
    match crate::sched::reservation::attach(owner_pid, &cap, target_pid) {
        Ok(()) => 0,
        Err(err) => crate::sched::reservation::errno_from(err),
    }
}

fn sys_sched_reservation_stats(cap_ptr: u64, out_ptr: u64, out_len: u64) -> isize {
    use abi::errno::{EINVAL, EPERM};
    if cap_ptr == 0 || out_ptr == 0 {
        return -EINVAL;
    }
    if out_len < core::mem::size_of::<abi::sched::SchedReservationStatsV1>() as u64 {
        return -EINVAL;
    }
    let Some(owner_pid) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let mut cap_raw = [0u8; core::mem::size_of::<crate::cap::Capability>()];
    if copy_unlocked_from_user(cap_ptr, &mut cap_raw).is_err() {
        return -EINVAL;
    }
    let cap =
        unsafe { core::ptr::read_unaligned(cap_raw.as_ptr() as *const crate::cap::Capability) };
    if !crate::cap::verify(&cap) {
        return -EPERM;
    }
    let rights = crate::cap::Rights::from_bits_truncate(cap.rights);
    if !rights.contains(crate::cap::Rights::R) {
        return -EPERM;
    }
    match crate::sched::reservation::stats(owner_pid, &cap) {
        Ok(stats) => {
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    &stats as *const abi::sched::SchedReservationStatsV1 as *const u8,
                    core::mem::size_of::<abi::sched::SchedReservationStatsV1>(),
                )
            };
            if copy_unlocked_to_user(out_ptr, bytes).is_err() {
                return -EINVAL;
            }
            0
        }
        Err(err) => crate::sched::reservation::errno_from(err),
    }
}
