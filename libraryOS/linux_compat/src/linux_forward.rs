use crate::Result;
use crate::api::errno_translate;
use crate::arch::{kagiroi_exo_syscall3, kagiroi_exo_syscall4, kagiroi_exo_syscall6};
use alloc::vec::Vec;
static LAST_WAITSET_RESULT: core::sync::atomic::AtomicI64 = core::sync::atomic::AtomicI64::new(0);
#[cfg(feature = "linux-compat-server")]
pub(crate) fn last_waitset_result() -> i64 {
    LAST_WAITSET_RESULT.load(core::sync::atomic::Ordering::Acquire)
}

/// Bounds and origin authentication are enforced again by the Kernel.
pub fn workspace_channel(op: u64, a: usize, b: usize, c: usize, d: usize) -> isize {
    unsafe {
        kagiroi_exo_syscall6(
            abi::syscall::SYS_EXO_LINUX_WORKSPACE_CHANNEL_V1,
            op as usize,
            a,
            b,
            c,
            d,
            0,
        )
    }
}

#[inline(always)]
pub fn exo_linux_proc_image_enroll(
    root_cap: &libos_common::cap::Capability,
    stack: usize,
) -> Result<()> {
    exo_linux_proc_image_enroll_with_initial_cwd(root_cap, stack, None)
}

#[inline(always)]
pub fn exo_linux_proc_image_enroll_with_initial_cwd(
    root_cap: &libos_common::cap::Capability,
    stack: usize,
    initial_cwd: Option<&str>,
) -> Result<()> {
    enroll_linux_image(root_cap, stack, initial_cwd, None)
}

pub fn enroll_linux_image(
    root_cap: &libos_common::cap::Capability,
    stack: usize,
    initial_cwd: Option<&str>,
    user: Option<abi::linux_forward::InitialUserV1>,
) -> Result<()> {
    let mut cwd_bytes = Vec::new();
    let cwd_ptr = if let Some(cwd) = initial_cwd.filter(|cwd| !cwd.is_empty()) {
        cwd_bytes.extend_from_slice(cwd.as_bytes());
        cwd_bytes.push(0);
        cwd_bytes.as_ptr() as usize
    } else {
        0
    };
    let cap_ptr = root_cap as *const libos_common::cap::Capability as usize;
    crate::syscall::start_step(|| unsafe {
        match user {
            Some(user) => {
                use libos_common::spawn_policy::{DAWN_WAYLAND_SERVER, DISPLAYOS_PID};
                let options = [
                    cwd_ptr as u64,
                    u64::from(DISPLAYOS_PID),
                    DAWN_WAYLAND_SERVER.as_ptr() as u64,
                ];
                let (number, path) = if user.display_service_requested() {
                    (
                        abi::syscall::SYS_EXO_LINUX_INITIAL_SERVICE_V1,
                        options.as_ptr() as usize,
                    )
                } else {
                    (abi::syscall::SYS_EXO_LINUX_INITIAL_USER_V1, cwd_ptr)
                };
                let mut flags = abi::linux_workspace::MAX_TEMP_WORKSPACE_BYTES;
                if user.fido_hid_requested() {
                    flags |= abi::linux_forward::INITIAL_USER_FIDO_HID_REQUEST as usize;
                }
                if user.browser_network_requested() {
                    flags |= abi::linux_forward::INITIAL_USER_BROWSER_NET_REQUEST as usize;
                }
                kagiroi_exo_syscall6(
                    number,
                    cap_ptr,
                    stack,
                    path,
                    user.uid() as usize,
                    user.gid() as usize,
                    flags,
                )
            }
            None => kagiroi_exo_syscall3(
                abi::syscall::SYS_EXO_LINUX_PROC_IMAGE_ENROLL,
                cap_ptr,
                stack,
                cwd_ptr,
            ),
        }
    })
    .map(|_| ())
}

#[inline(always)]
pub fn exo_linux_waitset_wait(mask: u64, timeout_ns: u64) -> Result<usize> {
    let ret = unsafe {
        kagiroi_exo_syscall4(
            abi::syscall::SYS_EXO_WAITSET_WAIT,
            mask as usize,
            timeout_ns as usize,
            0,
            0,
        )
    };
    LAST_WAITSET_RESULT.store(ret as i64, core::sync::atomic::Ordering::Release);
    errno_translate(ret)
}
