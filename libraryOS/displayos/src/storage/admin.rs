use crate::drivers::{framebuffer, keyboard};
use crate::shell_gate::log_enter_backlog_queue_snapshot;
use crate::shell_storage_log;

pub(crate) fn storage_cmd_backlog_snapshot(label: &str) {
    let trimmed = label.trim();
    let effective = if trimmed.is_empty() {
        "manual"
    } else {
        trimmed
    };
    keyboard::request_keytrace(effective, 64);
    let ring = keyboard::ring_backlog_snapshot();
    crate::serial_println!(
        "[FSDBG] storage backlog snapshot label={} pending={} bound={} read=0x{:08x} write=0x{:08x}",
        effective,
        ring.pending,
        ring.bound as u8,
        ring.read,
        ring.write
    );
    shell_storage_log("storage_backlog_snapshot", |log| {
        log.note("label", effective);
        log.dec("pending", ring.pending as u64);
        log.dec("read", ring.read as u64);
        log.dec("write", ring.write as u64);
        log.bool_flag("bound", ring.bound);
    });
    log_enter_backlog_queue_snapshot(effective);
    framebuffer::write_str("[storage] backlog snapshot recorded\n");
}
