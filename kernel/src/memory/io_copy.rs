//! Prepare and retry user I/O only for the current execution identity.

/// Captured identity values only; every actual admission revalidates them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IoCopyAdmissionIdentity {
    pub full_pid: u32,
    pub root: u64,
    pub incarnation: u64,
    pub revision: u64,
}

/// Only a typed, pre-copy address admission refusal is unavailable. An errno
/// from the resource or the copy itself is always an actual I/O result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IoCopyError {
    Errno(isize),
    Unavailable(IoCopyAdmissionIdentity),
    AddressScopeUnavailable,
}

impl From<isize> for IoCopyError {
    fn from(errno: isize) -> Self {
        Self::Errno(errno)
    }
}

impl IoCopyError {
    pub(crate) fn errno(self) -> isize {
        match self {
            Self::Errno(errno) => errno,
            Self::Unavailable(_) | Self::AddressScopeUnavailable => -abi::errno::EAGAIN,
        }
    }
}

/// A sibling thread changing the address space (or finishing its exit) closes
/// it to the calling task's copy for a moment; the queued data or room is
/// still there. The caller holds no lock or custody: it waits for that writer
/// and runs the whole operation again, at most `retries` times. A failed wait
/// means the address space moved on, so the next attempt takes a fresh
/// admission. Every refusal left the resource as it was.
pub(crate) fn retry_unavailable_copy<T>(
    retries: usize,
    mut attempt: impl FnMut() -> Result<T, IoCopyError>,
    mut wait: impl FnMut(IoCopyAdmissionIdentity) -> Result<(), ()>,
) -> Result<T, IoCopyError> {
    let mut result = attempt();
    for _ in 0..retries {
        let Err(IoCopyError::Unavailable(identity)) = result else {
            break;
        };
        let _ = wait(identity);
        result = attempt();
    }
    result
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) fn prepare_write_for_pid(
    pid: u32,
    dst: u64,
    len: usize,
) -> Result<impl FnOnce(&[u8]) -> Result<(), ()>, IoCopyError> {
    let prepared =
        crate::arch::aarch64::usermode::copy::prepare_user_write_range_for_pid_diagnostic(
            pid, dst, len,
        )
        .map_err(copy_failure)?;
    Ok(move |bytes: &[u8]| prepared.copy_prefix(bytes))
}
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) fn copy_failure(
    failure: crate::arch::aarch64::usermode::copy::UserCopyFailureV1,
) -> IoCopyError {
    if failure.is_pre_copy_scope_unavailable() {
        IoCopyError::AddressScopeUnavailable
    } else if let Some((full_pid, root, incarnation, revision)) =
        failure.pre_copy_admission_identity()
    {
        IoCopyError::Unavailable(IoCopyAdmissionIdentity {
            full_pid,
            root,
            incarnation,
            revision,
        })
    } else if let Some((full_pid, root, incarnation, revision)) =
        failure.prefault_access_contended_identity()
    {
        // Not a bad buffer: the same copy runs again, as after a closed
        // admission. EFAULT here ends the caller's connection.
        IoCopyError::Unavailable(IoCopyAdmissionIdentity {
            full_pid,
            root,
            incarnation,
            revision,
        })
    } else {
        IoCopyError::Errno(-abi::errno::EFAULT)
    }
}
/// Called only after the registered writer and TTBR/Proc/resource custody
/// have unwound. Values select the old target; they never grant admission.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
fn wait_for_admission(identity: IoCopyAdmissionIdentity) -> Result<(), ()> {
    let is_current = || {
        crate::proc::current_pid() == Some(identity.full_pid)
            && crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
                identity.full_pid,
            )
            .is_some_and(|p| {
                p.pid == identity.full_pid
                    && crate::arch::aarch64::paging::ttbr_base(p.root) == identity.root
                    && p.address_revision == identity.revision
            })
            && crate::memory::mapping_lease::execution_address_identity_for_pid(identity.full_pid)
                == Some((identity.root, identity.incarnation))
    };
    if !is_current() {
        return Err(());
    }
    let reader = crate::sched::prepare_execution_user_access_quiescent_reader(
        identity.full_pid,
        identity.root,
        identity.incarnation,
        identity.revision,
    )
    .map_err(|_| ())?;
    drop(reader);
    is_current().then_some(()).ok_or(())
}

/// The calling task's own syscall only, with every Kernel lock and custody
/// released. A registered completion keeps its typed refusal instead.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) fn retry_for_current<T>(
    attempt: impl FnMut() -> Result<T, IoCopyError>,
) -> Result<T, IoCopyError> {
    retry_unavailable_copy(8, attempt, wait_for_admission)
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) fn from_user_for_pid(pid: u32, src: u64, out: &mut [u8]) -> Result<(), IoCopyError> {
    crate::arch::aarch64::usermode::copy::copy_bytes_from_user_for_pid_diagnostic(pid, src, out)
        .map_err(copy_failure)
}
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    kagiroi_linux_personality_active
))]
pub(crate) fn read_current(nr: usize, source: u64, out: &mut [u8]) -> Result<(), isize> {
    crate::arch::aarch64::usermode::copy::copy_bytes_from_user_quiescent_diagnostic(source, out)
        .map_err(|failure| {
            failure.record_external_efault_for_syscall(
                abi::execution_rejection::Site::UnlockedSyscallCopyIn,
                nr,
            );
            -abi::errno::EFAULT
        })
}

#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    kagiroi_linux_personality_active
))]
pub(crate) fn write_current(nr: usize, destination: u64, bytes: &[u8]) -> Result<(), isize> {
    crate::arch::aarch64::usermode::copy::copy_bytes_to_user_quiescent_diagnostic(
        destination,
        bytes,
    )
    .map_err(|failure| {
        failure.record_external_efault_for_syscall(
            abi::execution_rejection::Site::UnlockedSyscallCopyOut,
            nr,
        );
        -abi::errno::EFAULT
    })
}

#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    kagiroi_linux_personality_active
))]
pub(crate) fn copy_local<const MAX: usize>(
    call: usize,
    source: u64,
    destination: u64,
    count: u64,
) -> Result<(), isize> {
    let count = usize::try_from(count).map_err(|_| -abi::errno::EINVAL)?;
    if !(1..=MAX).contains(&count) {
        return Err(-abi::errno::EINVAL);
    }
    let mut bytes = [0; MAX];
    let chunk = &mut bytes[..count];
    read_current(call, source, chunk).map_err(|_| -abi::errno::EAGAIN)?;
    write_current(call, destination, chunk)
}

#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    kagiroi_linux_personality_active
))]
pub(crate) fn capture_input(
    call: usize,
    source: u64,
    len: usize,
) -> Result<alloc::vec::Vec<u8>, isize> {
    let mut bytes = alloc::vec::Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| -abi::errno::ENOMEM)?;
    bytes.resize(len, 0);
    for (chunk, buffer) in bytes.chunks_mut(64 * 1024).enumerate() {
        let at = source
            .checked_add((chunk * 64 * 1024) as u64)
            .ok_or(-abi::errno::EFAULT)?;
        read_current(call, at, buffer).map_err(|_| -abi::errno::EAGAIN)?;
    }
    Ok(bytes)
}
