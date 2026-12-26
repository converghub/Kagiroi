//! Exact current-root CPU MAP/UNMAP requests, retained by the calling owner.
use abi::capability::CapToken;
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Request {
    pub(super) header: abi::maptx::MapTxHeaderV1,
    pub(super) ops: [abi::maptx::MapTxOpV1; 4],
}
impl Request {
    pub(super) fn new(caps: &[CapToken], address: u64) -> Option<Self> {
        if !matches!(caps.len(), 1 | 4) || address == 0 || address % 4096 != 0 {
            return None;
        }
        let mut ops = [abi::maptx::MapTxOpV1::default(); 4];
        for (i, cap) in caps.iter().copied().enumerate() {
            if cap.res_id == 0
                || cap.res_id >> 28 != 0
                || cap.mac == 0
                || cap.rights != abi::syscall::UnmappedRamModeV1::Shared.rights()
                || caps[..i].iter().any(|old| old.res_id == cap.res_id)
            {
                return None;
            }
            ops[i] = abi::maptx::MapTxOpV1 {
                kind: abi::maptx::MAPTX_OP_MAP,
                flags: 0,
                perm: 1,
                vaddr: address.checked_add(i as u64 * 4096)?,
                cap_res_id: cap.res_id,
                cap_rights: cap.rights,
                cap_mac: cap.mac,
            };
        }
        Some(Self {
            header: abi::maptx::MapTxHeaderV1 {
                version: abi::maptx::MAPTX_VERSION_V1,
                flags: 0,
                op_count: caps.len() as u32,
                reserved0: 0,
            },
            ops,
        })
    }
    pub(super) fn unmap(address: u64, pages: usize) -> Option<Self> {
        if !matches!(pages, 1 | 4) || address == 0 || address % 4096 != 0 {
            return None;
        }
        let mut ops = [abi::maptx::MapTxOpV1::default(); 4];
        for (i, op) in ops[..pages].iter_mut().enumerate() {
            *op = abi::maptx::MapTxOpV1 {
                kind: abi::maptx::MAPTX_OP_UNMAP,
                vaddr: address.checked_add(i as u64 * 4096)?,
                ..abi::maptx::MapTxOpV1::default()
            };
        }
        Some(Self {
            header: abi::maptx::MapTxHeaderV1 {
                version: abi::maptx::MAPTX_VERSION_V1,
                op_count: pages as u32,
                ..abi::maptx::MapTxHeaderV1::default()
            },
            ops,
        })
    }
    pub(super) fn byte_len(&self) -> usize {
        core::mem::size_of::<abi::maptx::MapTxHeaderV1>()
            + self.header.op_count as usize * core::mem::size_of::<abi::maptx::MapTxOpV1>()
    }
}
pub(super) fn result_ok(output: &abi::maptx::MapTxResultV1) -> bool {
    output.version == abi::maptx::MAPTX_RESULT_VERSION_V1
        && output.flags == 0
        && output.failed_index == abi::maptx::MAPTX_FAILED_INDEX_NONE
        && output.reason == abi::maptx::MapTxRejectReasonV1::Ok as u32
}
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(super) fn invoke(request: &Request, output: &mut abi::maptx::MapTxResultV1) -> isize {
    unsafe {
        kagiroi_rt::sys::raw_syscall6(kagiroi_rt::sys::Syscall6Args::new(
            abi::syscall::SYS_EXO_PT_COMMIT,
            request as *const _ as usize,
            request.byte_len(),
            output as *mut _ as usize,
            core::mem::size_of::<abi::maptx::MapTxResultV1>(),
            0,
            0,
        ))
    }
}
