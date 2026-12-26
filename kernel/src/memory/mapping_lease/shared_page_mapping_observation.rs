use super::first_failure_observation::Mirror;
use abi::shared_page_mapping_failure as wire;
#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
pub(super) static KAGIROI_SHARED_PAGE_MAPPING_FAILURE_V1: Mirror<{ wire::RECORD_WORDS }> =
    Mirror::new(wire::initial_words());

#[cfg(target_arch = "aarch64")]
pub(super) fn record(record: wire::Record) {
    KAGIROI_SHARED_PAGE_MAPPING_FAILURE_V1.record(record.words());
}
