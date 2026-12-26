//! Typed StorageOS completion status shared by the request channel and backends.

use abi::storage_channel::{
    STORAGE_CHANNEL_COMPLETION_IO_ERROR_V1, STORAGE_CHANNEL_COMPLETION_NOT_FOUND_V1,
    StorageFileRejectionV1,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionStatus {
    Ok,
    Err(libos_common::Error),
    TypedErr {
        error: libos_common::Error,
        reason: CompletionReason,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionReason {
    Ok,
    InvalidArgument,
    PermissionDenied,
    NotFound,
    IOError,
    WouldBlock,
    AuthorityUnknownNamespace,
    AuthorityMissingCapability,
    AuthorityPolicyDenied,
    AuthorityRejected,
    RecoveryMissingPrecondition,
    CorruptionQuarantineRequired,
    CorruptionDigestMismatch,
    BackendNotFound,
    BackendIo,
    /// No block device runtime serves the persistent namespace.
    DeviceUnavailable,
    /// The expected slot carried a wrong sequence or channel generation.
    ChannelSequenceViolation,
    /// Opcode, block count or payload length does not match the channel shape.
    ChannelRequestInvalid,
    /// The data lane or snapshot budget is full; nothing was written.
    CapacityExhausted,
    FileNotFound,
    /// The durability chain stopped before the second flush completed.
    FileNotCommitted,
    /// KGAUTH01 plane selection failed closed; snapshot writes are refused.
    SnapshotQuarantined,
    ReaderStaleGeneration,
    ReaderInvalidProgram,
    #[cfg(any(test, feature = "reader-restart"))]
    ReaderNotReady,
}

impl CompletionStatus {
    pub fn typed(error: libos_common::Error, reason: CompletionReason) -> Self {
        CompletionStatus::TypedErr { error, reason }
    }

    pub fn as_flag(self) -> u16 {
        match self.error() {
            None => 0,
            Some(libos_common::Error::InvalidArgument) => 1,
            Some(libos_common::Error::PermissionDenied) => 2,
            Some(libos_common::Error::NotFound) => STORAGE_CHANNEL_COMPLETION_NOT_FOUND_V1,
            Some(libos_common::Error::IOError) => STORAGE_CHANNEL_COMPLETION_IO_ERROR_V1,
            Some(libos_common::Error::WouldBlock) => 5,
        }
    }

    pub fn error(self) -> Option<libos_common::Error> {
        match self {
            CompletionStatus::Ok => None,
            CompletionStatus::Err(error) => Some(error),
            CompletionStatus::TypedErr { error, .. } => Some(error),
        }
    }

    pub fn reason(self) -> CompletionReason {
        match self {
            CompletionStatus::Ok => CompletionReason::Ok,
            CompletionStatus::Err(error) => CompletionReason::from_error(error),
            CompletionStatus::TypedErr { reason, .. } => reason,
        }
    }

    pub fn reason_label(self) -> &'static str {
        self.reason().label()
    }

    pub fn reason_code(self) -> u16 {
        self.reason().code()
    }
}

impl From<libos_common::Error> for CompletionStatus {
    fn from(error: libos_common::Error) -> Self {
        CompletionStatus::Err(error)
    }
}

impl CompletionReason {
    pub fn from_error(error: libos_common::Error) -> Self {
        match error {
            libos_common::Error::InvalidArgument => CompletionReason::InvalidArgument,
            libos_common::Error::PermissionDenied => CompletionReason::PermissionDenied,
            libos_common::Error::NotFound => CompletionReason::NotFound,
            libos_common::Error::IOError => CompletionReason::IOError,
            libos_common::Error::WouldBlock => CompletionReason::WouldBlock,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            CompletionReason::Ok => "ok",
            CompletionReason::InvalidArgument => "invalid_argument",
            CompletionReason::PermissionDenied => "permission_denied",
            CompletionReason::NotFound => "not_found",
            CompletionReason::IOError => "io_error",
            CompletionReason::WouldBlock => "would_block",
            CompletionReason::AuthorityUnknownNamespace => "authority_unknown_namespace",
            CompletionReason::AuthorityMissingCapability => "authority_missing_capability",
            CompletionReason::AuthorityPolicyDenied => "authority_policy_denied",
            CompletionReason::AuthorityRejected => "authority_rejected",
            CompletionReason::RecoveryMissingPrecondition => "recovery_missing_precondition",
            CompletionReason::CorruptionQuarantineRequired => "corruption_quarantine_required",
            CompletionReason::CorruptionDigestMismatch => "corruption_digest_mismatch",
            CompletionReason::BackendNotFound => "backend_not_found",
            CompletionReason::BackendIo => "backend_io",
            CompletionReason::DeviceUnavailable => "device_unavailable",
            CompletionReason::ChannelSequenceViolation => "channel_sequence_violation",
            CompletionReason::ChannelRequestInvalid => "channel_request_invalid",
            CompletionReason::CapacityExhausted => "capacity_exhausted",
            CompletionReason::FileNotFound => "file_not_found",
            CompletionReason::FileNotCommitted => "file_not_committed",
            CompletionReason::SnapshotQuarantined => "snapshot_quarantined",
            CompletionReason::ReaderStaleGeneration => "reader_stale_generation",
            CompletionReason::ReaderInvalidProgram => "reader_invalid_program",
            #[cfg(any(test, feature = "reader-restart"))]
            CompletionReason::ReaderNotReady => "reader_not_qualified",
        }
    }

    pub fn code(self) -> u16 {
        match self {
            CompletionReason::Ok => 0,
            CompletionReason::InvalidArgument => 1,
            CompletionReason::PermissionDenied => 2,
            CompletionReason::NotFound => 3,
            CompletionReason::IOError => 4,
            CompletionReason::WouldBlock => 5,
            CompletionReason::AuthorityUnknownNamespace => 101,
            CompletionReason::AuthorityMissingCapability => 102,
            CompletionReason::AuthorityPolicyDenied => 103,
            CompletionReason::AuthorityRejected => 104,
            CompletionReason::RecoveryMissingPrecondition => 201,
            CompletionReason::CorruptionQuarantineRequired => 302,
            CompletionReason::CorruptionDigestMismatch => 301,
            CompletionReason::BackendNotFound => 401,
            CompletionReason::BackendIo => 402,
            CompletionReason::DeviceUnavailable => StorageFileRejectionV1::DeviceUnavailable as u16,
            CompletionReason::ChannelSequenceViolation => 501,
            CompletionReason::ChannelRequestInvalid => {
                abi::storage_channel::STORAGE_CHANNEL_REASON_REQUEST_INVALID_V1
            }
            CompletionReason::CapacityExhausted => StorageFileRejectionV1::CapacityExhausted as u16,
            CompletionReason::FileNotFound => StorageFileRejectionV1::FileNotFound as u16,
            CompletionReason::FileNotCommitted => StorageFileRejectionV1::FileNotCommitted as u16,
            CompletionReason::SnapshotQuarantined => 604,
            CompletionReason::ReaderInvalidProgram => abi::storage::reader::INVALID_PROGRAM as u16,
            #[cfg(any(test, feature = "reader-restart"))]
            CompletionReason::ReaderNotReady => abi::storage::reader::selection::NOT_READY as u16,
            CompletionReason::ReaderStaleGeneration => {
                abi::storage::reader::STALE_GENERATION as u16
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libos_common::Error;

    #[test]
    fn typed_completion_reason_preserves_compatible_queue_flag() {
        let status =
            CompletionStatus::typed(Error::NotFound, CompletionReason::AuthorityUnknownNamespace);

        assert_eq!(
            status.as_flag(),
            CompletionStatus::Err(Error::NotFound).as_flag()
        );
        assert_eq!(status.as_flag(), 3);
        assert_eq!(status.error(), Some(Error::NotFound));
        assert_eq!(status.reason(), CompletionReason::AuthorityUnknownNamespace);
        assert_eq!(status.reason_label(), "authority_unknown_namespace");
        assert_eq!(status.reason_code(), 101);
    }

    #[test]
    fn simple_error_completion_keeps_generic_reason() {
        let status = CompletionStatus::Err(Error::IOError);

        assert_eq!(status.as_flag(), 4);
        assert_eq!(status.error(), Some(Error::IOError));
        assert_eq!(status.reason(), CompletionReason::IOError);
        assert_eq!(status.reason_label(), "io_error");
    }
}
