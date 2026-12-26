use abi::linux_forward::{
    LINUX_FORWARD_ABI_VERSION, LINUX_FWD_CFG_GET_PID, LINUX_FWD_CLASS_IPC, LinuxForwardMode,
    LinuxForwardStateV1,
};
use abi::syscall::{SYS_EXO_LINUX_FWD_BIND, SYS_EXO_LINUX_FWD_CFG};

pub const XCHAN2_LINUX_FORWARD_MAGIC: u32 = 0x3244_5746; // "FWD2"

pub const fn xchan2_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> crate::xchan2::XChan2EndpointV1 {
    crate::xchan2::XChan2EndpointV1::new(
        crate::xchan2::XChan2LaneId::LinuxForward,
        XCHAN2_LINUX_FORWARD_MAGIC,
        LINUX_FORWARD_ABI_VERSION as u32,
        trace_id,
        doorbell_res_id,
        abi::waitset::WAITSET_IPC_STOR | abi::waitset::WAITSET_LEASE,
        lease_res_id,
    )
}

#[inline(always)]
pub fn bind(pid: u32) -> crate::RtResult<()> {
    crate::sys::syscall1(SYS_EXO_LINUX_FWD_BIND, pid as usize).map(|_| ())
}

#[inline(always)]
pub fn get_state() -> crate::RtResult<LinuxForwardStateV1> {
    let bound_server_pid = bound_pid()?;
    Ok(LinuxForwardStateV1 {
        version: LINUX_FORWARD_ABI_VERSION,
        mode: LinuxForwardMode::ForwardOnly as u8,
        forward_mask: u64::from(bound_server_pid != 0) * LINUX_FWD_CLASS_IPC,
        bound_server_pid,
        ..LinuxForwardStateV1::default()
    })
}

pub fn bound_pid() -> crate::RtResult<u32> {
    let pid = crate::sys::syscall3(SYS_EXO_LINUX_FWD_CFG, LINUX_FWD_CFG_GET_PID as usize, 0, 0)?;
    u32::try_from(pid)
        .map_err(|_| crate::Status::err(abi::errno::EINVAL as i32, crate::STATUS_FLAG_ERROR, 0))
}
