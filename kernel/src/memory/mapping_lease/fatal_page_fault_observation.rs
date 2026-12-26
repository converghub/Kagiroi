use super::first_failure_observation::Mirror;
use abi::fatal_page_fault_failure as wire;

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
pub(super) static KAGIROI_FATAL_PAGE_FAULT_FAILURE_V1: Mirror<{ wire::RECORD_WORDS }> =
    Mirror::new(wire::initial_words());

#[cfg(kagiroi_linux_personality_active)]
pub(super) fn record(record: wire::Record) {
    KAGIROI_FATAL_PAGE_FAULT_FAILURE_V1.record(record.words());
}
