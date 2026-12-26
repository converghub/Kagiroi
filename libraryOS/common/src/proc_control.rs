use core::ptr;

use crate::cap::Capability;

#[cfg(target_arch = "aarch64")]
pub const PROC_CONTROL_UVA: usize = 0x0000_0003_3400_1000;
#[cfg(not(any(target_arch = "aarch64", target_arch = "wasm32")))]
pub const PROC_CONTROL_UVA: usize = 0x0000_6FFF_6000_1000;

/// Returns the mapping location in the current execution domain. An empty
/// browser staging window has no boot records or granted device authority.
#[inline]
pub fn control_base() -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    {
        PROC_CONTROL_UVA
    }
    #[cfg(target_arch = "wasm32")]
    {
        use kagiroi_rt::wasm_window::Window;
        static mut WINDOW: Window<{ PROC_CONTROL_PAGE_SIZE }> = Window([0; PROC_CONTROL_PAGE_SIZE]);
        core::ptr::addr_of_mut!(WINDOW) as usize
    }
}
pub const PROC_CONTROL_PAGE_SIZE: usize = 4096;
pub const PROC_CONTROL_MAGIC: u32 = 0x5052_4354; // "PRCT"
pub const PROC_CONTROL_VERSION: u32 = 1;

pub const PROC_CONTROL_FLAG_EXITED: u32 = 1 << 0;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcControlPageV1 {
    pub magic: u32,
    pub version: u32,
    pub flags: u32,
    pub reserved0: u32,
    pub pid: u32,
    pub exit_status: i32,
    pub exit_seq: u32,
    pub reserved1: u32,
    pub doorbell_res_id: u32,
    pub doorbell_rights: u32,
    pub doorbell_mac: u64,
    pub reserved2: [u8; 32],
}

#[inline(always)]
/// # Safety
///
/// The fixed process-control UVA must be mapped and readable by the current
/// address space before this function is called.
pub unsafe fn control_page_ptr() -> Option<*mut ProcControlPageV1> {
    unsafe {
        let ptr = control_base() as *mut ProcControlPageV1;
        let magic = ptr::read_volatile(&(*ptr).magic);
        let version = ptr::read_volatile(&(*ptr).version);
        if magic == PROC_CONTROL_MAGIC && version == PROC_CONTROL_VERSION {
            Some(ptr)
        } else {
            None
        }
    }
}

#[inline(always)]
/// # Safety
///
/// `ptr` must point to a mapped `ProcControlPageV1` that is valid for volatile
/// reads.
pub unsafe fn read_flags(ptr: *const ProcControlPageV1) -> u32 {
    unsafe { ptr::read_volatile(&(*ptr).flags) }
}

#[inline(always)]
/// # Safety
///
/// `ptr` must point to a mapped `ProcControlPageV1` that is valid for volatile
/// reads.
pub unsafe fn read_exit_status(ptr: *const ProcControlPageV1) -> i32 {
    unsafe { ptr::read_volatile(&(*ptr).exit_status) }
}

#[inline(always)]
/// # Safety
///
/// `ptr` must point to a mapped `ProcControlPageV1` that is valid for volatile
/// reads.
pub unsafe fn read_exit_seq(ptr: *const ProcControlPageV1) -> u32 {
    unsafe { ptr::read_volatile(&(*ptr).exit_seq) }
}

#[inline(always)]
/// # Safety
///
/// `ptr` must point to a mapped `ProcControlPageV1` that is valid for volatile
/// reads of the doorbell capability fields.
pub unsafe fn read_doorbell_cap(ptr: *const ProcControlPageV1) -> Capability {
    unsafe {
        Capability {
            res_id: ptr::read_volatile(&(*ptr).doorbell_res_id),
            rights: ptr::read_volatile(&(*ptr).doorbell_rights),
            mac: ptr::read_volatile(&(*ptr).doorbell_mac),
        }
    }
}
