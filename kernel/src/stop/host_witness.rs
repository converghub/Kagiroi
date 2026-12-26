//! Host builds (unit and integration tests) have no `KAGIROI_STOP_V1`:
//! witness locks still encode their owner word and publish no wait.

pub(crate) fn lock_owner_word(location: &core::panic::Location<'_>) -> u64 {
    abi::stop_record::lock_owner::encode(
        Some(0),
        abi::stop_record::file_id(location.file().as_bytes()),
        location.line(),
    )
}

pub(crate) struct LockWaitWitnessV1;

impl LockWaitWitnessV1 {
    pub(crate) fn begin(_lock: u64, _location: &core::panic::Location<'_>) -> Self {
        Self
    }

    pub(crate) fn check_bound(&self) {}
}
