//! Encode actual Worker notifications with DiagnosticsOS's native event schema.
use diagnosticsos::trace_event::TraceEvent;
use std::cell::RefCell;

thread_local! {
    static LAST_RECORD: RefCell<String> = const { RefCell::new(String::new()) };
}
#[unsafe(no_mangle)]
pub extern "C" fn app_transition(ts_ms: u64, pid: u32, started: u32) -> *const u8 {
    LAST_RECORD.with_borrow_mut(|out| {
        out.clear();
        let (from, to) = if started != 0 {
            ("created", "running")
        } else {
            ("running", "retired")
        };
        TraceEvent::app_lifecycle_transition(ts_ms, None, Some(pid), from, to)
            .encode_json(out)
            .expect("write to String");
        out.as_ptr()
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn record_size() -> usize {
    LAST_RECORD.with_borrow(|s| s.len())
}
