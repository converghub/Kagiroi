/// Offset of __kernel_rt_sigreturn in matching AArch64 vDSO images.
pub const AARCH64_VDSO_SIGRETURN_OFFSET: usize = 3072;

pub const LINUX_FORWARD_ABI_VERSION: u16 = 1;

pub const LINUX_FWD_CLASS_IPC: u64 = 1 << 0;
pub const LINUX_FWD_CLASS_FS: u64 = 1 << 1;
pub const LINUX_FWD_CLASS_MM: u64 = 1 << 2;
pub const LINUX_FWD_CLASS_PROC: u64 = 1 << 3;
pub const LINUX_FWD_CLASS_SIGNAL: u64 = 1 << 4;
pub const LINUX_FWD_CLASS_TIME: u64 = 1 << 5;
pub const LINUX_FWD_CLASS_NET: u64 = 1 << 6;
pub const LINUX_FWD_CLASS_MISC: u64 = 1 << 7;

pub const LINUX_FWD_CLASS_ALL: u64 = LINUX_FWD_CLASS_IPC
    | LINUX_FWD_CLASS_FS
    | LINUX_FWD_CLASS_MM
    | LINUX_FWD_CLASS_PROC
    | LINUX_FWD_CLASS_SIGNAL
    | LINUX_FWD_CLASS_TIME
    | LINUX_FWD_CLASS_NET
    | LINUX_FWD_CLASS_MISC;

/// Return the live bound PID in the result register, or zero while unbound.
/// Operation numbers 1 through 3 are retired. The other two arguments are zero.
pub const LINUX_FWD_CFG_GET_PID: u64 = 4;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LinuxForwardMode {
    #[default]
    LegacyOnly = 0,
    Mixed = 1,
    ForwardOnly = 2,
}

impl LinuxForwardMode {
    #[inline]
    pub fn from_u64(value: u64) -> Option<Self> {
        match value {
            0 => Some(Self::LegacyOnly),
            1 => Some(Self::Mixed),
            2 => Some(Self::ForwardOnly),
            _ => None,
        }
    }
}

/// Linux ELF AT_UID, AT_EUID, AT_GID and AT_EGID. The loader obtains these
/// from initial enrollment or the origin-bound image-replacement request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinuxAuxIdsV1 {
    pub uid: u32,
    pub euid: u32,
    pub gid: u32,
    pub egid: u32,
}

/// High bit of initial-user x5. The lower bits retain the exact tmpfs byte limit.
pub const INITIAL_USER_FIDO_HID_REQUEST: u64 = 1 << 63;
pub const INITIAL_USER_BROWSER_NET_REQUEST: u64 = 1 << 62;

/// Initial Linux IDs selected by the loader. This value conveys no authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InitialUserV1 {
    uid: u32,
    gid: u32,
    fido_hid: bool,
    display_service: bool,
    browser_net: bool,
}

impl InitialUserV1 {
    pub const fn new(uid: u64, gid: u64) -> Option<Self> {
        if uid == 0 || gid == 0 || uid >= u32::MAX as u64 || gid >= u32::MAX as u64 {
            return None;
        }
        Some(Self {
            uid: uid as u32,
            gid: gid as u32,
            fido_hid: false,
            display_service: false,
            browser_net: false,
        })
    }
    pub const fn with_browser_network(mut self, enabled: bool) -> Self {
        self.browser_net = enabled;
        self
    }
    pub const fn browser_network_requested(self) -> bool {
        self.browser_net
    }
    pub const fn with_display_service(mut self, enabled: bool) -> Self {
        self.display_service = enabled;
        self
    }
    pub const fn display_service_requested(self) -> bool {
        self.display_service
    }

    pub const fn with_fido_hid(mut self, requested: bool) -> Self {
        self.fido_hid = requested;
        self
    }

    pub const fn fido_hid_requested(self) -> bool {
        self.fido_hid
    }

    pub const fn auxv(self) -> LinuxAuxIdsV1 {
        LinuxAuxIdsV1 {
            uid: self.uid,
            euid: self.uid,
            gid: self.gid,
            egid: self.gid,
        }
    }
    pub const fn uid(self) -> u32 {
        self.uid
    }
    pub const fn gid(self) -> u32 {
        self.gid
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
/// Forwarding fields produced by the runtime for existing service observers.
pub struct LinuxForwardStateV1 {
    pub version: u16,
    pub mode: u8,
    pub reserved0: u8,
    pub reserved_alignment: u32,
    pub forward_mask: u64,
    pub bound_server_pid: u32,
    pub reserved1: u32,
    pub forwarded_calls: u64,
    pub fallback_calls: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c_layout_sizes_are_expected() {
        assert_eq!(core::mem::size_of::<LinuxForwardStateV1>(), 40);
        assert_eq!(
            core::mem::offset_of!(LinuxForwardStateV1, reserved_alignment),
            4
        );
        assert_eq!(core::mem::offset_of!(LinuxForwardStateV1, forward_mask), 8);
        assert_eq!(
            core::mem::offset_of!(LinuxForwardStateV1, bound_server_pid),
            16
        );
        assert_eq!(
            core::mem::offset_of!(LinuxForwardStateV1, forwarded_calls),
            24
        );
    }
}
