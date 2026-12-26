#![allow(dead_code)]

use abi::proof::{Digest256, TraceId128};
use sha2::{Digest, Sha256};

pub const FOREIGN_BOUNDARY_SCHEMA_V1: &str = "kagiroi.foreign_boundary.v1";
pub const FOREIGN_CALL_RECEIPT_SCHEMA_V1: &str = "kagiroi.foreign_call_receipt.v1";
pub const FOREIGN_CALL_RECEIPT_SCHEMA_V2: &str = "kagiroi.foreign_call_receipt.v2";
pub const FOREIGN_CALL_RECEIPT_SCHEMA_VERSION_V1: u32 = 1;
pub const FOREIGN_CALL_RECEIPT_SCHEMA_VERSION_V2: u32 = 2;

pub const FOREIGN_PTR_BORROW_READ: u32 = 1 << 0;
pub const FOREIGN_PTR_BORROW_WRITE: u32 = 1 << 1;
pub const FOREIGN_PTR_CAPTURE: u32 = 1 << 2;
pub const FOREIGN_PTR_SHARED_VIEW: u32 = 1 << 3;
pub const FOREIGN_PTR_COPY_FREE: u32 = 1 << 4;

const FOREIGN_PTR_KNOWN_FLAGS: u32 = FOREIGN_PTR_BORROW_READ
    | FOREIGN_PTR_BORROW_WRITE
    | FOREIGN_PTR_CAPTURE
    | FOREIGN_PTR_SHARED_VIEW
    | FOREIGN_PTR_COPY_FREE;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForeignAbiKind {
    C = 1,
    LinuxSyscall = 2,
    WinApi = 3,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForeignBorrowMode {
    None = 0,
    Read = 1,
    Write = 2,
    ReadWrite = 3,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForeignCaptureMode {
    BorrowOnly = 0,
    Capture = 1,
    CopyFreeSharedView = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForeignBoundaryError {
    NullGuestPointer,
    EmptyView,
    AddressOverflow,
    InvalidAlignment,
    UnknownPointerFlags,
    ViewTooLarge,
    CaptureDenied,
    CopyFreeRequiresSharedBorrow,
    TraceMissing,
    WrongReceiptVersion,
    ReceiptFieldMismatch,
    ReceiptDigestMismatch,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GuestPtrV1 {
    pub addr: u64,
    pub len: u64,
    pub align: u32,
    pub flags: u32,
}

impl GuestPtrV1 {
    pub const fn new(addr: u64, len: u64, align: u32, flags: u32) -> Self {
        Self {
            addr,
            len,
            align,
            flags,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BorrowCapturePolicyV1 {
    pub abi: ForeignAbiKind,
    pub max_view_len: u64,
    pub allowed_flags: u32,
    pub denied_flags: u32,
    pub require_trace: bool,
}

impl BorrowCapturePolicyV1 {
    pub const fn borrow_only(abi: ForeignAbiKind, max_view_len: u64) -> Self {
        Self {
            abi,
            max_view_len,
            allowed_flags: FOREIGN_PTR_BORROW_READ
                | FOREIGN_PTR_BORROW_WRITE
                | FOREIGN_PTR_SHARED_VIEW
                | FOREIGN_PTR_COPY_FREE,
            denied_flags: FOREIGN_PTR_CAPTURE,
            require_trace: true,
        }
    }

    pub const fn capture_allowed(abi: ForeignAbiKind, max_view_len: u64) -> Self {
        Self {
            abi,
            max_view_len,
            allowed_flags: FOREIGN_PTR_BORROW_READ
                | FOREIGN_PTR_BORROW_WRITE
                | FOREIGN_PTR_CAPTURE
                | FOREIGN_PTR_SHARED_VIEW,
            denied_flags: FOREIGN_PTR_COPY_FREE,
            require_trace: true,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ForeignCallReceiptV1 {
    pub schema_version: u32,
    pub abi: u32,
    pub call_id: u64,
    pub trace_id_hi: u64,
    pub trace_id_lo: u64,
    pub guest_addr: u64,
    pub guest_len: u64,
    pub ptr_flags: u32,
    pub status_code: i32,
    pub evidence_digest: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ForeignCallReceiptV2 {
    pub schema_version: u32,
    pub abi: u32,
    pub borrow_mode: u32,
    pub capture_mode: u32,
    pub call_id: u64,
    pub trace_id: TraceId128,
    pub guest_addr: u64,
    pub guest_len: u64,
    pub ptr_align: u32,
    pub ptr_flags: u32,
    pub allowed_flags: u32,
    pub denied_flags: u32,
    pub status_code: i32,
    pub evidence_digest: Digest256,
}

pub fn validate_guest_ptr(ptr: GuestPtrV1) -> Result<(), ForeignBoundaryError> {
    if ptr.addr == 0 {
        return Err(ForeignBoundaryError::NullGuestPointer);
    }
    if ptr.len == 0 {
        return Err(ForeignBoundaryError::EmptyView);
    }
    if ptr.addr.checked_add(ptr.len).is_none() {
        return Err(ForeignBoundaryError::AddressOverflow);
    }
    if ptr.align != 0
        && (!ptr.align.is_power_of_two() || !ptr.addr.is_multiple_of(ptr.align as u64))
    {
        return Err(ForeignBoundaryError::InvalidAlignment);
    }
    if ptr.flags & !FOREIGN_PTR_KNOWN_FLAGS != 0 {
        return Err(ForeignBoundaryError::UnknownPointerFlags);
    }
    Ok(())
}

pub fn validate_foreign_view(
    ptr: GuestPtrV1,
    policy: BorrowCapturePolicyV1,
) -> Result<(), ForeignBoundaryError> {
    validate_guest_ptr(ptr)?;
    if ptr.len > policy.max_view_len {
        return Err(ForeignBoundaryError::ViewTooLarge);
    }
    if ptr.flags & policy.denied_flags != 0 || ptr.flags & !policy.allowed_flags != 0 {
        return Err(ForeignBoundaryError::CaptureDenied);
    }
    if ptr.flags & FOREIGN_PTR_COPY_FREE != 0
        && ptr.flags & (FOREIGN_PTR_SHARED_VIEW | FOREIGN_PTR_CAPTURE) != FOREIGN_PTR_SHARED_VIEW
    {
        return Err(ForeignBoundaryError::CopyFreeRequiresSharedBorrow);
    }
    Ok(())
}

pub fn issue_foreign_call_receipt(
    call_id: u64,
    trace_id: u128,
    ptr: GuestPtrV1,
    policy: BorrowCapturePolicyV1,
    status_code: i32,
) -> Result<ForeignCallReceiptV1, ForeignBoundaryError> {
    if policy.require_trace && trace_id == 0 {
        return Err(ForeignBoundaryError::TraceMissing);
    }
    validate_foreign_view(ptr, policy)?;
    Ok(ForeignCallReceiptV1 {
        schema_version: 1,
        abi: policy.abi as u32,
        call_id,
        trace_id_hi: (trace_id >> 64) as u64,
        trace_id_lo: trace_id as u64,
        guest_addr: ptr.addr,
        guest_len: ptr.len,
        ptr_flags: ptr.flags,
        status_code,
        evidence_digest: receipt_digest(call_id, trace_id, ptr, policy, status_code),
    })
}

pub fn issue_foreign_call_receipt_v2(
    call_id: u64,
    trace_id: u128,
    ptr: GuestPtrV1,
    policy: BorrowCapturePolicyV1,
    status_code: i32,
) -> Result<ForeignCallReceiptV2, ForeignBoundaryError> {
    if policy.require_trace && trace_id == 0 {
        return Err(ForeignBoundaryError::TraceMissing);
    }
    validate_foreign_view(ptr, policy)?;
    Ok(ForeignCallReceiptV2 {
        schema_version: FOREIGN_CALL_RECEIPT_SCHEMA_VERSION_V2,
        abi: policy.abi as u32,
        borrow_mode: foreign_borrow_mode(ptr).as_raw(),
        capture_mode: foreign_capture_mode(ptr).as_raw(),
        call_id,
        trace_id: trace_id128(trace_id),
        guest_addr: ptr.addr,
        guest_len: ptr.len,
        ptr_align: ptr.align,
        ptr_flags: ptr.flags,
        allowed_flags: policy.allowed_flags,
        denied_flags: policy.denied_flags,
        status_code,
        evidence_digest: foreign_call_receipt_digest_v2(
            call_id,
            trace_id,
            ptr,
            policy,
            status_code,
        ),
    })
}

pub fn validate_foreign_call_receipt_v2(
    receipt: ForeignCallReceiptV2,
    call_id: u64,
    trace_id: u128,
    ptr: GuestPtrV1,
    policy: BorrowCapturePolicyV1,
    status_code: i32,
) -> Result<(), ForeignBoundaryError> {
    if receipt.schema_version != FOREIGN_CALL_RECEIPT_SCHEMA_VERSION_V2 {
        return Err(ForeignBoundaryError::WrongReceiptVersion);
    }
    if policy.require_trace && trace_id == 0 {
        return Err(ForeignBoundaryError::TraceMissing);
    }
    validate_foreign_view(ptr, policy)?;
    if receipt.abi != policy.abi as u32
        || receipt.borrow_mode != foreign_borrow_mode(ptr).as_raw()
        || receipt.capture_mode != foreign_capture_mode(ptr).as_raw()
        || receipt.call_id != call_id
        || receipt.trace_id != trace_id128(trace_id)
        || receipt.guest_addr != ptr.addr
        || receipt.guest_len != ptr.len
        || receipt.ptr_align != ptr.align
        || receipt.ptr_flags != ptr.flags
        || receipt.allowed_flags != policy.allowed_flags
        || receipt.denied_flags != policy.denied_flags
        || receipt.status_code != status_code
    {
        return Err(ForeignBoundaryError::ReceiptFieldMismatch);
    }
    let expected = foreign_call_receipt_digest_v2(call_id, trace_id, ptr, policy, status_code);
    if receipt.evidence_digest.is_zero() || receipt.evidence_digest != expected {
        return Err(ForeignBoundaryError::ReceiptDigestMismatch);
    }
    Ok(())
}

pub fn foreign_call_receipt_digest_v2(
    call_id: u64,
    trace_id: u128,
    ptr: GuestPtrV1,
    policy: BorrowCapturePolicyV1,
    status_code: i32,
) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.foreign_call_receipt.v2");
    hasher.update(FOREIGN_CALL_RECEIPT_SCHEMA_VERSION_V2.to_le_bytes());
    hasher.update((policy.abi as u32).to_le_bytes());
    hasher.update(foreign_borrow_mode(ptr).as_raw().to_le_bytes());
    hasher.update(foreign_capture_mode(ptr).as_raw().to_le_bytes());
    hasher.update(call_id.to_le_bytes());
    hasher.update(trace_id.to_be_bytes());
    hasher.update(ptr.addr.to_le_bytes());
    hasher.update(ptr.len.to_le_bytes());
    hasher.update(ptr.align.to_le_bytes());
    hasher.update(ptr.flags.to_le_bytes());
    hasher.update(policy.max_view_len.to_le_bytes());
    hasher.update(policy.allowed_flags.to_le_bytes());
    hasher.update(policy.denied_flags.to_le_bytes());
    hasher.update((policy.require_trace as u8).to_le_bytes());
    hasher.update(status_code.to_le_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    Digest256::from_bytes(out)
}

fn receipt_digest(
    call_id: u64,
    trace_id: u128,
    ptr: GuestPtrV1,
    policy: BorrowCapturePolicyV1,
    status_code: i32,
) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for word in [
        call_id,
        (trace_id >> 64) as u64,
        trace_id as u64,
        ptr.addr,
        ptr.len,
        ((ptr.align as u64) << 32) | ptr.flags as u64,
        ((policy.abi as u32 as u64) << 32) | policy.allowed_flags as u64,
        ((policy.denied_flags as u64) << 32) | status_code as u32 as u64,
    ] {
        h ^= word;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

impl ForeignBorrowMode {
    pub const fn as_raw(self) -> u32 {
        self as u32
    }
}

impl ForeignCaptureMode {
    pub const fn as_raw(self) -> u32 {
        self as u32
    }
}

pub const fn foreign_borrow_mode(ptr: GuestPtrV1) -> ForeignBorrowMode {
    match (
        ptr.flags & FOREIGN_PTR_BORROW_READ != 0,
        ptr.flags & FOREIGN_PTR_BORROW_WRITE != 0,
    ) {
        (true, true) => ForeignBorrowMode::ReadWrite,
        (true, false) => ForeignBorrowMode::Read,
        (false, true) => ForeignBorrowMode::Write,
        (false, false) => ForeignBorrowMode::None,
    }
}

pub const fn foreign_capture_mode(ptr: GuestPtrV1) -> ForeignCaptureMode {
    if ptr.flags & FOREIGN_PTR_CAPTURE != 0 {
        ForeignCaptureMode::Capture
    } else if ptr.flags & FOREIGN_PTR_COPY_FREE != 0 {
        ForeignCaptureMode::CopyFreeSharedView
    } else {
        ForeignCaptureMode::BorrowOnly
    }
}

const fn trace_id128(trace_id: u128) -> TraceId128 {
    TraceId128::from_bytes(trace_id.to_be_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_free_view_requires_shared_borrow_without_capture() {
        let policy = BorrowCapturePolicyV1::borrow_only(ForeignAbiKind::LinuxSyscall, 4096);
        let ptr = GuestPtrV1::new(
            0x1000,
            64,
            8,
            FOREIGN_PTR_BORROW_READ | FOREIGN_PTR_SHARED_VIEW | FOREIGN_PTR_COPY_FREE,
        );
        assert_eq!(validate_foreign_view(ptr, policy), Ok(()));

        let captured = GuestPtrV1::new(
            0x1000,
            64,
            8,
            FOREIGN_PTR_BORROW_READ | FOREIGN_PTR_CAPTURE | FOREIGN_PTR_COPY_FREE,
        );
        assert_eq!(
            validate_foreign_view(captured, policy),
            Err(ForeignBoundaryError::CaptureDenied)
        );
    }

    #[test]
    fn receipt_requires_trace_and_binds_guest_view() {
        let policy = BorrowCapturePolicyV1::borrow_only(ForeignAbiKind::WinApi, 4096);
        let ptr = GuestPtrV1::new(
            0x2000,
            128,
            16,
            FOREIGN_PTR_BORROW_WRITE | FOREIGN_PTR_SHARED_VIEW | FOREIGN_PTR_COPY_FREE,
        );

        assert_eq!(
            issue_foreign_call_receipt(7, 0, ptr, policy, 0),
            Err(ForeignBoundaryError::TraceMissing)
        );

        let receipt = issue_foreign_call_receipt(7, 0xabc, ptr, policy, 0).unwrap();
        assert_eq!(receipt.schema_version, 1);
        assert_eq!(receipt.abi, ForeignAbiKind::WinApi as u32);
        assert_eq!(receipt.call_id, 7);
        assert_eq!(receipt.trace_id_lo, 0xabc);
        assert_eq!(receipt.guest_addr, 0x2000);
        assert_ne!(receipt.evidence_digest, 0);
    }

    #[test]
    fn v2_receipt_uses_digest256_trace128_and_modes() {
        let policy = BorrowCapturePolicyV1::borrow_only(ForeignAbiKind::LinuxSyscall, 4096);
        let ptr = GuestPtrV1::new(
            0x3000,
            96,
            16,
            FOREIGN_PTR_BORROW_READ | FOREIGN_PTR_SHARED_VIEW | FOREIGN_PTR_COPY_FREE,
        );
        let receipt = issue_foreign_call_receipt_v2(11, 0x1234, ptr, policy, -22).unwrap();

        assert_eq!(
            receipt.schema_version,
            FOREIGN_CALL_RECEIPT_SCHEMA_VERSION_V2
        );
        assert_eq!(receipt.borrow_mode, ForeignBorrowMode::Read.as_raw());
        assert_eq!(
            receipt.capture_mode,
            ForeignCaptureMode::CopyFreeSharedView.as_raw()
        );
        assert_eq!(receipt.trace_id, trace_id128(0x1234));
        assert!(!receipt.evidence_digest.is_zero());
        assert_eq!(
            validate_foreign_call_receipt_v2(receipt, 11, 0x1234, ptr, policy, -22),
            Ok(())
        );
    }

    #[test]
    fn v2_receipt_rejects_forged_digest_and_field_mismatch() {
        let policy = BorrowCapturePolicyV1::capture_allowed(ForeignAbiKind::C, 1024);
        let ptr = GuestPtrV1::new(
            0x4000,
            32,
            8,
            FOREIGN_PTR_BORROW_WRITE | FOREIGN_PTR_CAPTURE,
        );
        let receipt = issue_foreign_call_receipt_v2(12, 0x5678, ptr, policy, 0).unwrap();

        let mut forged = receipt;
        forged.evidence_digest = Digest256::from_bytes([7; 32]);
        assert_eq!(
            validate_foreign_call_receipt_v2(forged, 12, 0x5678, ptr, policy, 0),
            Err(ForeignBoundaryError::ReceiptDigestMismatch)
        );

        let mut mismatched = receipt;
        mismatched.guest_len = 64;
        assert_eq!(
            validate_foreign_call_receipt_v2(mismatched, 12, 0x5678, ptr, policy, 0),
            Err(ForeignBoundaryError::ReceiptFieldMismatch)
        );
    }
}
