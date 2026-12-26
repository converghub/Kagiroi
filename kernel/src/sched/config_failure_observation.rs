//! Lock-free fixed first config failure; fatal guard behavior is unchanged.
use core::sync::atomic::{AtomicU64, Ordering};
#[repr(C)]
pub(crate) struct Recorder {
    words: [AtomicU64; 12],
}
impl Recorder {
    const fn new() -> Self {
        Self {
            words: [const { AtomicU64::new(0) }; 12],
        }
    }
    fn retain(&self, record: abi::sched_config_failure::Record) {
        if self.words[0]
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let words = record.words();
        for (i, w) in words.iter().enumerate().skip(1) {
            self.words[i].store(*w, Ordering::Relaxed);
        }
        self.words[0].store(2, Ordering::Release);
    }
}
const _: () = assert!(core::mem::size_of::<Recorder>() == abi::sched_config_failure::BYTES);
#[used]
#[unsafe(no_mangle)]
static KAGIROI_SCHED_CONFIG_FAILURE_V1: Recorder = Recorder::new();
pub(super) fn retain(record: abi::sched_config_failure::Record) {
    KAGIROI_SCHED_CONFIG_FAILURE_V1.retain(record);
}
