use core::ptr;

pub type Capability = abi::capability::CapToken;

#[cfg(target_arch = "aarch64")]
pub const PROC_IPC_SHARED_UVA: usize = 0x0000_0003_3400_0000;
#[cfg(not(any(target_arch = "aarch64", target_arch = "wasm32")))]
pub const PROC_IPC_SHARED_UVA: usize = 0x0000_6FFF_6000_0000;

pub const PROC_IPC_PAGE_SIZE: usize = 4096;

pub use abi::proc_ipc::{
    PROC_IPC_MAGIC, PROC_IPC_PAYLOAD_MAX, PROC_IPC_REPLY_MAX, PROC_IPC_RESP_XOR,
    PROC_IPC_VERSION_V1, ProcIpcSharedV1,
};

pub const PROC_IPC_TRACE_TAG_NONCE_BITS: u32 = 12;
pub const PROC_IPC_TRACE_TAG_TRACE_ID_BITS: u32 = 32 - PROC_IPC_TRACE_TAG_NONCE_BITS;
pub const PROC_IPC_TRACE_TAG_NONCE_MASK: u32 = (1u32 << PROC_IPC_TRACE_TAG_NONCE_BITS) - 1;
pub const PROC_IPC_TRACE_TAG_TRACE_ID_MASK: u32 = (1u32 << PROC_IPC_TRACE_TAG_TRACE_ID_BITS) - 1;

pub const fn xchan2_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> crate::xchan2::XChan2EndpointV1 {
    crate::xchan2::XChan2EndpointV1::new(
        crate::xchan2::XChan2LaneId::ProcIpc,
        PROC_IPC_MAGIC,
        PROC_IPC_VERSION_V1,
        trace_id,
        doorbell_res_id,
        abi::waitset::WAITSET_IPC_STOR | abi::waitset::WAITSET_LEASE,
        lease_res_id,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcIpcTraceMetaV1 {
    pub request_token: u64,
    pub trace_tag: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcIpcTraceTagDecoded {
    pub trace_id_low: u32,
    pub nonce_low: u32,
}

/// # Safety
///
/// The returned address is a fixed process IPC mapping. Callers must only
/// dereference it after the runtime has mapped the shared page for this process.
#[inline(always)]
pub unsafe fn shared_ptr() -> *mut ProcIpcSharedV1 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        PROC_IPC_SHARED_UVA as *mut ProcIpcSharedV1
    }
    #[cfg(target_arch = "wasm32")]
    {
        use crate::wasm_window::Window;
        static mut WINDOW: Window<PROC_IPC_PAGE_SIZE> = Window([0; PROC_IPC_PAGE_SIZE]);
        core::ptr::addr_of_mut!(WINDOW).cast()
    }
}

/// # Safety
///
/// `ptr` must point to a valid `ProcIpcSharedV1` mapping that is live for the
/// duration of the volatile reads.
#[inline(always)]
pub unsafe fn read_doorbell_cap(ptr: *const ProcIpcSharedV1) -> Result<Capability, crate::Status> {
    unsafe {
        let cap = Capability {
            res_id: ptr::read_volatile(&(*ptr).doorbell_res_id),
            rights: ptr::read_volatile(&(*ptr).doorbell_rights),
            mac: ptr::read_volatile(&(*ptr).doorbell_mac),
        };
        validate_doorbell_cap(cap)
    }
}

#[inline(always)]
pub const fn encode_trace_tag(trace_id: u64, nonce: u32) -> u32 {
    let trace_part = (trace_id as u32) & PROC_IPC_TRACE_TAG_TRACE_ID_MASK;
    let nonce_part = nonce & PROC_IPC_TRACE_TAG_NONCE_MASK;
    (trace_part << PROC_IPC_TRACE_TAG_NONCE_BITS) | nonce_part
}

#[inline(always)]
pub const fn decode_trace_tag(trace_tag: u32) -> ProcIpcTraceTagDecoded {
    ProcIpcTraceTagDecoded {
        trace_id_low: (trace_tag >> PROC_IPC_TRACE_TAG_NONCE_BITS)
            & PROC_IPC_TRACE_TAG_TRACE_ID_MASK,
        nonce_low: trace_tag & PROC_IPC_TRACE_TAG_NONCE_MASK,
    }
}

#[inline(always)]
pub const fn trace_tag_from_request_token(request_token: u64) -> u32 {
    request_token as u32
}

#[inline(always)]
pub const fn derive_request_token(trace_id: u64, nonce: u32) -> u64 {
    let tag = encode_trace_tag(trace_id, nonce) as u64;
    let mut mixed = trace_id ^ ((nonce as u64) << 32) ^ 0x9E37_79B9_7F4A_7C15;
    mixed ^= mixed >> 30;
    mixed = mixed.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    mixed ^= mixed >> 27;
    mixed = mixed.wrapping_mul(0x94D0_49BB_1331_11EB);
    mixed ^= mixed >> 31;
    let mut token = (mixed & 0xFFFF_FFFF_0000_0000) | tag;
    if token == 0 {
        token = 1;
    }
    token
}

/// # Safety
///
/// `ptr` must point to a writable `ProcIpcSharedV1` mapping owned by the current
/// runtime endpoint.
#[inline(always)]
pub unsafe fn write_trace_meta(
    ptr: *mut ProcIpcSharedV1,
    trace_id: u64,
    nonce: u32,
) -> ProcIpcTraceMetaV1 {
    unsafe {
        let request_token = derive_request_token(trace_id, nonce);
        let trace_tag = encode_trace_tag(trace_id, nonce);
        ptr::write_volatile(&mut (*ptr).request, request_token);
        ptr::write_volatile(&mut (*ptr).reserved0, trace_tag);
        ProcIpcTraceMetaV1 {
            request_token,
            trace_tag,
        }
    }
}

/// # Safety
///
/// `ptr` must point to a valid `ProcIpcSharedV1` mapping that is live for the
/// duration of the volatile reads.
#[inline(always)]
pub unsafe fn read_trace_meta(
    ptr: *const ProcIpcSharedV1,
) -> Result<ProcIpcTraceMetaV1, crate::Status> {
    unsafe {
        let request_token = ptr::read_volatile(&(*ptr).request);
        let trace_tag_raw = ptr::read_volatile(&(*ptr).reserved0);
        let trace_tag = if trace_tag_raw != 0 {
            trace_tag_raw
        } else {
            trace_tag_from_request_token(request_token)
        };
        let meta = ProcIpcTraceMetaV1 {
            request_token,
            trace_tag,
        };
        validate_trace_meta(meta)
    }
}

#[inline(always)]
pub const fn validate_trace_meta(
    meta: ProcIpcTraceMetaV1,
) -> Result<ProcIpcTraceMetaV1, crate::Status> {
    if meta.request_token == 0 || meta.trace_tag == 0 {
        return Err(crate::Status::err(
            abi::errno::EINVAL as i32,
            crate::STATUS_FLAG_ERROR,
            0,
        ));
    }
    if trace_tag_from_request_token(meta.request_token) != meta.trace_tag {
        return Err(crate::Status::err(
            abi::errno::EINVAL as i32,
            crate::STATUS_FLAG_ERROR,
            0,
        ));
    }
    Ok(meta)
}

#[inline(always)]
pub const fn validate_doorbell_cap(cap: Capability) -> Result<Capability, crate::Status> {
    if cap.res_id == 0 || cap.rights == 0 || cap.mac == 0 {
        return Err(crate::Status::err(
            abi::errno::EINVAL as i32,
            crate::STATUS_FLAG_ERROR,
            0,
        ));
    }
    Ok(cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_meta_roundtrip_uses_shared_fields() {
        let trace_id = 0x0123_4567_89AB_CDEF;
        let nonce = 0xDEAD_BEEF;
        let mut shared = ProcIpcSharedV1::default();

        let written =
            unsafe { write_trace_meta(&mut shared as *mut ProcIpcSharedV1, trace_id, nonce) };
        let read = unsafe { read_trace_meta(&shared as *const ProcIpcSharedV1) }.expect("trace");

        assert_eq!(read, written);
        assert_eq!(read.request_token, derive_request_token(trace_id, nonce));
        assert_eq!(read.trace_tag, encode_trace_tag(trace_id, nonce));

        let decoded = decode_trace_tag(read.trace_tag);
        assert_eq!(
            decoded.trace_id_low,
            (trace_id as u32) & PROC_IPC_TRACE_TAG_TRACE_ID_MASK
        );
        assert_eq!(decoded.nonce_low, nonce & PROC_IPC_TRACE_TAG_NONCE_MASK);
    }

    #[test]
    fn request_token_is_deterministic() {
        let trace_id = 0x1234_5678_9ABC_DEF0;
        let nonce = 0xCAFE_BABE;

        let token_a = derive_request_token(trace_id, nonce);
        let token_b = derive_request_token(trace_id, nonce);
        let token_c = derive_request_token(trace_id, nonce.wrapping_add(1));

        assert_eq!(token_a, token_b);
        assert_ne!(token_a, token_c);
    }

    #[test]
    fn trace_meta_rejects_request_token_tag_mismatch() {
        let meta = ProcIpcTraceMetaV1 {
            request_token: derive_request_token(0x55AA, 7),
            trace_tag: encode_trace_tag(0x1234, 7),
        };

        assert!(validate_trace_meta(meta).is_err());
    }

    #[test]
    fn read_doorbell_cap_rejects_partial_capability() {
        let shared = ProcIpcSharedV1 {
            doorbell_res_id: 1,
            doorbell_rights: 0,
            doorbell_mac: 9,
            ..Default::default()
        };

        assert!(unsafe { read_doorbell_cap(&shared as *const ProcIpcSharedV1) }.is_err());
    }
}
