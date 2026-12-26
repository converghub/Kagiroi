use abi::capability::ClaimDispositionV1;
use kagiroi_compat_rt as host;
use libos_common::{
    SYS_EXO_FORCE_REBIND_RING, SYS_EXO_RESET_RING, SYS_GET_SCANCODE, SYS_READ, SYS_REENABLE_IRQ1,
    SYS_WRITE,
    cap::{Capability, Rights},
    event::EventRing,
    resid::ResId,
};

// SYSCALL経路に一本化（int 0x21は廃止）
#[inline(always)]
#[cfg(target_arch = "x86_64")]
pub unsafe fn syscall3(nr: u64, a1: u64, a2: u64, a3: u64) -> u64 {
    unsafe {
        let ret: u64;
        core::arch::asm!(
            "syscall",
            inlateout("rax") nr => ret,
            in("rdi") a1,
            in("rsi") a2,
            in("rdx") a3,
            // 未使用の引数レジスタは 0 に固定しておく（カーネル側が誤読しないよう保守的に）
            in("r10") 0u64,
            in("r8")  0u64,
            in("r9")  0u64,
            // SYSCALL は RCX/R11 を破壊する。明示して UB を防ぐ
            lateout("rcx") _,
            lateout("r11") _,
            // SysV64 呼出規約における caller-saved レジスタ群は破壊され得る前提で宣言
            // これにより、コンパイラは r8/r9/r10 等に live 値を保持したままにしなくなる
            clobber_abi("sysv64"),
            options(nostack, preserves_flags),
        );
        ret
    }
}

#[inline(always)]
#[cfg(target_arch = "aarch64")]
pub unsafe fn syscall3(nr: u64, a1: u64, a2: u64, a3: u64) -> u64 {
    unsafe {
        let ret: u64;
        core::arch::asm!(
            "svc 0",
            in("x8") nr,
            inlateout("x0") a1 => ret,
            in("x1") a2,
            in("x2") a3,
            // 未使用の引数レジスタは 0 に固定しておく（カーネル側が誤読しないよう保守的に）
            in("x3") 0u64,
            in("x4") 0u64,
            in("x5") 0u64,
            clobber_abi("C"),
            options(nostack),
        );
        ret
    }
}

#[inline(always)]
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
pub unsafe fn syscall3(_nr: u64, _a1: u64, _a2: u64, _a3: u64) -> u64 {
    // 非対応アーキでは実 syscall は行わず ENOSYS 相当を返す。
    -(abi::errno::ENOSYS as i64) as u64
}

#[inline(always)]
#[cfg(target_arch = "x86_64")]
pub unsafe fn syscall4(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64) -> u64 {
    unsafe {
        let ret: u64;
        core::arch::asm!(
            "syscall",
            inlateout("rax") nr => ret,
            in("rdi") a1,
            in("rsi") a2,
            in("rdx") a3,
            in("r10") a4,
            // 5〜6引数は未使用。保守的に 0 を渡し、カーネル側誤用に備える
            in("r8")  0u64,
            in("r9")  0u64,
            lateout("rcx") _,
            lateout("r11") _,
            clobber_abi("sysv64"),
            options(nostack, preserves_flags),
        );
        ret
    }
}

#[inline(always)]
#[cfg(target_arch = "aarch64")]
pub unsafe fn syscall4(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64) -> u64 {
    unsafe {
        let ret: u64;
        core::arch::asm!(
            "svc 0",
            in("x8") nr,
            inlateout("x0") a1 => ret,
            in("x1") a2,
            in("x2") a3,
            in("x3") a4,
            // 5〜6引数は未使用。保守的に 0 を渡し、カーネル側誤用に備える
            in("x4") 0u64,
            in("x5") 0u64,
            clobber_abi("C"),
            options(nostack),
        );
        ret
    }
}

#[inline(always)]
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
pub unsafe fn syscall4(_nr: u64, _a1: u64, _a2: u64, _a3: u64, _a4: u64) -> u64 {
    -(abi::errno::ENOSYS as i64) as u64
}

// 0引数用のラッパ
#[inline(always)]
unsafe fn raw_syscall0(nr: usize) -> usize {
    unsafe { syscall3(nr as u64, 0, 0, 0) as usize }
}

// 1引数用のラッパ
#[inline(always)]
unsafe fn raw_syscall1(nr: usize, a1: usize) -> usize {
    unsafe { syscall3(nr as u64, a1 as u64, 0, 0) as usize }
}

// 3引数用のラッパ
#[inline(always)]
unsafe fn raw_syscall3(nr: usize, a1: usize, a2: usize, a3: usize) -> usize {
    unsafe { syscall3(nr as u64, a1 as u64, a2 as u64, a3 as u64) as usize }
}

pub fn sys_get_scancode() -> u8 {
    unsafe { raw_syscall0(SYS_GET_SCANCODE) as u8 }
}

pub fn sys_read(fd: i32, buf: *mut u8, count: usize) -> usize {
    unsafe { raw_syscall3(SYS_READ, fd as usize, buf as usize, count) }
}

/// Acquires policy-free, generation-bound ownership of the AArch64 UART RX
/// drain. The positive return value is the opaque token for READ/RELEASE.
pub fn sys_exo_opaque_uart_rx_lease_acquire_v1() -> isize {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        return syscall4(
            abi::syscall::SYS_EXO_OPAQUE_UART_RX_LEASE_V1 as u64,
            abi::syscall::OPAQUE_UART_RX_LEASE_V1_OP_ACQUIRE,
            0,
            0,
            0,
        ) as isize;
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        -abi::errno::ENOSYS
    }
}

/// Reads at most one ABI-bounded slice while the exact caller owns `token`.
pub fn sys_exo_opaque_uart_rx_lease_read_v1(token: u32, output: *mut u8, len: usize) -> isize {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        return syscall4(
            abi::syscall::SYS_EXO_OPAQUE_UART_RX_LEASE_V1 as u64,
            abi::syscall::OPAQUE_UART_RX_LEASE_V1_OP_READ,
            token as u64,
            output as u64,
            len as u64,
        ) as isize;
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = (token, output, len);
        -abi::errno::ENOSYS
    }
}

/// Releases only the exact caller/token pair. Replayed tokens fail closed.
pub fn sys_exo_opaque_uart_rx_lease_release_v1(token: u32) -> isize {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        return syscall4(
            abi::syscall::SYS_EXO_OPAQUE_UART_RX_LEASE_V1 as u64,
            abi::syscall::OPAQUE_UART_RX_LEASE_V1_OP_RELEASE,
            token as u64,
            0,
            0,
        ) as isize;
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = token;
        -abi::errno::ENOSYS
    }
}

/// Atomically publishes one bounded private file into the Linux-compatibility
/// in-memory filesystem. The owner root comes only from the authenticated
/// frame verifier and never enters the spawn request/ring.
pub fn sys_exo_linux_compat_ephemeral_private_file_publish_v1(
    path: &str,
    data: &[u8],
    lease_deadline_tick: u64,
    owner_root: abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnerRootV1,
) -> Result<abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnerAuthorityV1, isize> {
    use abi::linux_compat_ephemeral::{
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_DATA_MAX_V1,
        LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_PATH_MAX_V1,
    };

    if path.is_empty()
        || path.len() > LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_PATH_MAX_V1
        || data.is_empty()
        || data.len() > LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_DATA_MAX_V1
        || lease_deadline_tick == 0
        || !owner_root.is_valid()
    {
        return Err(-abi::errno::EINVAL);
    }
    let path_len = u32::try_from(path.len()).map_err(|_| -abi::errno::EINVAL)?;
    let data_len = u32::try_from(data.len()).map_err(|_| -abi::errno::EINVAL)?;
    let mut request = owner_root
        .publish_request(
            path.as_ptr() as u64,
            path_len,
            data.as_ptr() as u64,
            data_len,
            lease_deadline_tick,
        )
        .map_err(|_| -abi::errno::EINVAL)?;
    #[cfg(target_arch = "aarch64")]
    let result = unsafe {
        raw_syscall3(
            abi::syscall::SYS_EXO_LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_V1,
            (&raw const request) as usize,
            abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileRequestV1::wire_size(),
            0,
        ) as isize
    };
    #[cfg(not(target_arch = "aarch64"))]
    let result = -abi::errno::ENOSYS;
    let outcome = if result > 0 {
        owner_root
            .bind_generation(result as u64)
            .map_err(|_| -abi::errno::EINVAL)
    } else {
        Err(result)
    };
    request.volatile_zeroize_authority();
    outcome
}

/// Revokes only the exact caller-owned generation and zeroizes its payload
/// before removing the namespace entry.
pub fn sys_exo_linux_compat_ephemeral_private_file_revoke_v1(
    authority: &abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnerAuthorityV1,
) -> Result<abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOperationOutcomeV1, isize> {
    use abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOperationOutcomeV1;

    let mut request = authority
        .revoke_request()
        .map_err(|_| -abi::errno::EINVAL)?;
    #[cfg(target_arch = "aarch64")]
    let result = unsafe {
        raw_syscall3(
            abi::syscall::SYS_EXO_LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_V1,
            (&raw const request) as usize,
            abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileRequestV1::wire_size(),
            0,
        ) as isize
    };
    #[cfg(not(target_arch = "aarch64"))]
    let result = -abi::errno::ENOSYS;
    request.volatile_zeroize_authority();
    LinuxCompatEphemeralPrivateFileOperationOutcomeV1::from_syscall_result(result).ok_or(result)
}

pub fn sys_exo_linux_compat_ephemeral_private_file_unbind_consumer_v1(
    authority: &abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnerAuthorityV1,
    consumer_pid: u32,
    epoch: u64,
    binding_context: [u8; 32],
) -> Result<abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOperationOutcomeV1, isize> {
    use abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOperationOutcomeV1;

    if !abi::proc::exact_pid_identity_is_valid_v1(consumer_pid) {
        return Err(-abi::errno::EINVAL);
    }
    let mut request = authority
        .owner_unbind_request(consumer_pid, consumer_pid, epoch, binding_context)
        .map_err(|_| -abi::errno::EINVAL)?;
    #[cfg(target_arch = "aarch64")]
    let result = unsafe {
        raw_syscall3(
            abi::syscall::SYS_EXO_LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_V1,
            (&raw const request) as usize,
            abi::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileRequestV1::wire_size(),
            0,
        ) as isize
    };
    #[cfg(not(target_arch = "aarch64"))]
    let result = -abi::errno::ENOSYS;
    request.volatile_zeroize_authority();
    LinuxCompatEphemeralPrivateFileOperationOutcomeV1::from_syscall_result(result).ok_or(result)
}

pub fn sys_write(fd: i32, buf: *const u8, count: usize) -> usize {
    unsafe { raw_syscall3(SYS_WRITE, fd as usize, buf as usize, count) }
}

pub fn exo_claim_with_disposition(
    res: ResId,
    rights: Rights,
) -> libos_common::Result<(Capability, ClaimDispositionV1)> {
    host::exo_claim_with_disposition(res, rights)
}

pub fn exo_page_map(
    root: Option<&Capability>,
    cap: &Capability,
    vaddr: usize,
    perm: libos_common::cap::Perm,
) -> libos_common::Result<()> {
    match root {
        Some(r) => host::exo_page_map(r, cap, vaddr, perm),
        None => host::exo_page_map_rootless(cap, vaddr, perm),
    }
}

pub fn sys_exo_bind_irq(
    cap: *const u8,
    ring_ptr: *mut EventRing,
    ring_len: usize,
) -> libos_common::Result<()> {
    host::sys_exo_bind_irq(cap, ring_ptr, ring_len)
}

pub fn sys_exo_bind_irq2(
    cap: *const u8,
    ring_len: usize,
    out_uva: *mut u64,
) -> libos_common::Result<()> {
    host::sys_exo_bind_irq2(cap, ring_len, out_uva)
}

pub fn exo_abort() -> libos_common::Result<()> {
    host::exo_abort()
}

pub fn sys_reenable_irq1() -> usize {
    unsafe { raw_syscall0(SYS_REENABLE_IRQ1) }
}

pub fn sys_exo_reset_ring() -> usize {
    unsafe { raw_syscall0(SYS_EXO_RESET_RING) }
}

pub fn sys_exo_force_rebind_ring(ring_uva: usize) -> usize {
    unsafe { raw_syscall1(SYS_EXO_FORCE_REBIND_RING, ring_uva) }
}

// ---- stdout ring & route control (kernel numbers reserved) ----
const SYS_EXO_BIND_STDOUT: usize = 518;
const SYS_ROUTE_SET: usize = 519; // 0=Serial, 1=StdoutRing
const SYS_EXO_MAP_CAPS: usize = 520; // (cap_array_uva, count, dest_uva, perm)
// Phase7-P2: user scheduler hint mailbox
const SYS_SCHED_SET_NEXT: usize = 523; // (core_id, pid)

pub fn sys_exo_bind_stdout(ring_ptr: *mut u8, total_len: usize) -> usize {
    unsafe { raw_syscall3(SYS_EXO_BIND_STDOUT, ring_ptr as usize, total_len, 0) }
}

pub fn sys_route_set(route: usize) -> usize {
    let rc = unsafe { raw_syscall1(SYS_ROUTE_SET, route) };
    // HUDの経路表示と実際の経路を確実に同期させる
    // これにより、Serial出力マクロの復帰先が常に正しくなる
    if rc == 0 {
        // route: 0=Serial, 1=StdoutRing
        crate::drivers::framebuffer::hud_set_route_ring(route == 1);
    }
    rc
}

pub fn sys_debug_pte_query(
    uva_start: usize,
    pages: usize,
    out_uva: usize,
) -> libos_common::Result<usize> {
    if pages == 0 || out_uva == 0 {
        return Err(libos_common::Error::InvalidArgument);
    }
    let output_bytes = pages
        .checked_mul(2)
        .and_then(|pairs| pairs.checked_mul(core::mem::size_of::<u64>()))
        .ok_or(libos_common::Error::InvalidArgument)?;
    if out_uva.checked_add(output_bytes).is_none() {
        return Err(libos_common::Error::InvalidArgument);
    }
    let written = host::sys_debug_pte_query(uva_start, pages, out_uva)?;
    if written > pages {
        return Err(libos_common::Error::IOError);
    }
    Ok(written)
}

pub fn sys_debug_dmesg_dump(max_bytes: usize) -> libos_common::Result<()> {
    if max_bytes == 0 {
        return Err(libos_common::Error::InvalidArgument);
    }
    host::sys_debug_dmesg_dump(max_bytes)
}

pub fn sys_port_out(
    port: u16,
    width: libos_common::io::PortWidth,
    value: u32,
) -> libos_common::Result<()> {
    host::port_out(width, port, value)
}

// Bulk map: Capability[count] at cap_array_uva into dest_uva.., perm is libos_common::cap::Perm bits
pub fn sys_exo_map_caps(
    cap_array_uva: usize,
    count: usize,
    dest_uva: usize,
    perm: libos_common::cap::Perm,
) -> isize {
    unsafe {
        syscall4(
            SYS_EXO_MAP_CAPS as u64,
            cap_array_uva as u64,
            count as u64,
            dest_uva as u64,
            perm.bits() as u64,
        ) as isize
    }
}

// ---- sched hint wrappers ----
pub fn sys_sched_set_next(core_id: usize, pid: u32) -> usize {
    unsafe { raw_syscall3(SYS_SCHED_SET_NEXT, core_id, pid as usize, 0) }
}
