#![allow(dead_code)]

pub use libos_common::foreign_boundary::{
    BorrowCapturePolicyV1, FOREIGN_BOUNDARY_SCHEMA_V1, FOREIGN_CALL_RECEIPT_SCHEMA_V1,
    FOREIGN_CALL_RECEIPT_SCHEMA_V2, FOREIGN_CALL_RECEIPT_SCHEMA_VERSION_V1,
    FOREIGN_CALL_RECEIPT_SCHEMA_VERSION_V2, FOREIGN_PTR_BORROW_READ, FOREIGN_PTR_BORROW_WRITE,
    FOREIGN_PTR_CAPTURE, FOREIGN_PTR_COPY_FREE, FOREIGN_PTR_SHARED_VIEW, ForeignAbiKind,
    ForeignBorrowMode, ForeignBoundaryError, ForeignCallReceiptV1, ForeignCallReceiptV2,
    ForeignCaptureMode, GuestPtrV1, foreign_borrow_mode, foreign_call_receipt_digest_v2,
    foreign_capture_mode, issue_foreign_call_receipt, issue_foreign_call_receipt_v2,
    validate_foreign_call_receipt_v2, validate_foreign_view, validate_guest_ptr,
};

pub fn linux_syscall_borrow_policy(max_view_len: u64) -> BorrowCapturePolicyV1 {
    BorrowCapturePolicyV1::borrow_only(ForeignAbiKind::LinuxSyscall, max_view_len)
}

pub fn issue_linux_syscall_receipt(
    call_id: u64,
    trace_id: u128,
    ptr: GuestPtrV1,
    status_code: i32,
) -> Result<ForeignCallReceiptV1, ForeignBoundaryError> {
    issue_foreign_call_receipt(
        call_id,
        trace_id,
        ptr,
        linux_syscall_borrow_policy(ptr.len.max(1)),
        status_code,
    )
}

pub fn issue_linux_syscall_receipt_v2(
    call_id: u64,
    trace_id: u128,
    ptr: GuestPtrV1,
    status_code: i32,
) -> Result<ForeignCallReceiptV2, ForeignBoundaryError> {
    issue_foreign_call_receipt_v2(
        call_id,
        trace_id,
        ptr,
        linux_syscall_borrow_policy(ptr.len.max(1)),
        status_code,
    )
}
