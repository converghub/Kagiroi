//! Making a file's data, or a directory's entries, durable. Not yet every
//! edge of the Task runtime: `canonical.rs`, the fault log of `lane_sweep.rs`
//! and the budgeted plain `fsync` of `retirement_journal.rs` still sync
//! directly (left for the gate seed durability work, #259).
//!
//! Production builds use the broker's edge, `kagiroi_broker::fsio::sync_file`:
//! `sync_all` (on macOS `F_FULLFSYNC`: the drive's cache flushed). Test
//! processes use a plain `fsync`, in the same order of calls: no test removes
//! power, and `F_FULLFSYNC` is serialized over the whole host, which kept the
//! parallel fault-injection tests of the Task lane retirement from running in
//! parallel (#160 E11a review 6, §16.5) and serialized parallel test cases
//! (#239). Plain is possible only in a test build: this crate's
//! dev-dependency turns on the broker's test-only plain fsync feature, which no
//! other build has. In such a build the unit tests of this crate
//! (`cfg(test)`) are plain (`fsio::unit_test_sync`); an integration test
//! process (`tests/*.rs`, linked without `cfg(test)`) is plain once its
//! harness selects the broker's test-only strength
//! (`fsio::SyncStrength::PlainFsyncTestOnly`). Both broker functions exist in
//! every build, so this crate makes no guess about the broker's features:
//! where Cargo unifies the broker's `standard-entry` into a test build, they
//! stay `Full` (`fsio::PLAIN_FSYNC_SELECTABLE`). An ordinary build of this
//! crate always syncs with `sync_all`.

#[cfg(not(test))]
pub(crate) fn sync(file: &std::fs::File) -> std::io::Result<()> {
    kagiroi_broker::fsio::sync_file(file)
}

#[cfg(test)]
pub(crate) fn sync(file: &std::fs::File) -> std::io::Result<()> {
    kagiroi_broker::fsio::unit_test_sync(file)
}
