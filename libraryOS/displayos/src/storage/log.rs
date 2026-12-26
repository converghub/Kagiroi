// Re-export the unified storage log builder so DisplayOS shares the same
// `[STORAGELOG]` format as the compat runtime (used by libOS and xtask tooling).
pub use kagiroi_compat_rt::storage_log::*;
