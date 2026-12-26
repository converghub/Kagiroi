use core::fmt::Write;
use core::sync::atomic::{AtomicU64, Ordering};
use heapless::String;

const STORAGELOG_PREFIX: &str = "[STORAGELOG]";
pub const COMPONENT_STORAGEOS: &str = "storageos";
static STORAGE_LOG_TRACE_SEQ: AtomicU64 = AtomicU64::new(0);

fn token_value_ok(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    for &b in bytes {
        match b {
            b'=' | b'"' | b'\\' => return false,
            b' ' | b'\t' | b'\r' | b'\n' => return false,
            0x00..=0x1F | 0x7F => return false,
            _ => {}
        }
    }
    true
}

fn push_str_best_effort(buf: &mut String<512>, s: &str) {
    let _ = buf.push_str(s);
}

fn push_char_best_effort(buf: &mut String<512>, ch: char) {
    let _ = buf.push(ch);
}

fn push_quoted_value(buf: &mut String<512>, value: &str) {
    push_char_best_effort(buf, '"');
    for &b in value.as_bytes() {
        match b {
            b'\\' => push_str_best_effort(buf, "\\\\"),
            b'"' => push_str_best_effort(buf, "\\\""),
            b'\n' => push_str_best_effort(buf, "\\n"),
            b'\r' => push_str_best_effort(buf, "\\r"),
            b'\t' => push_str_best_effort(buf, "\\t"),
            0x20..=0x7E => push_char_best_effort(buf, b as char),
            _ => {
                let _ = write!(buf, "\\x{:02x}", b);
            }
        }
    }
    push_char_best_effort(buf, '"');
}

fn push_value(buf: &mut String<512>, value: &str) {
    if token_value_ok(value) {
        push_str_best_effort(buf, value);
    } else {
        push_quoted_value(buf, value);
    }
}

pub struct StorageLogBuilder {
    buf: String<512>,
}

#[allow(dead_code)]
impl StorageLogBuilder {
    pub fn new(component: &str, event: &str) -> Self {
        let mut buf = String::new();
        push_str_best_effort(&mut buf, STORAGELOG_PREFIX);
        push_str_best_effort(&mut buf, "[component=");
        push_value(&mut buf, component);
        push_str_best_effort(&mut buf, "] event=");
        push_value(&mut buf, event);
        let _ = write!(buf, " trace_id=0x{:016x}", next_storage_trace_id());
        push_char_best_effort(&mut buf, ' ');
        Self { buf }
    }

    fn push_kv(&mut self, key: &str, value: &str) {
        self.buf.push_str(key).ok();
        self.buf.push('=').ok();
        push_value(&mut self.buf, value);
        self.buf.push(' ').ok();
    }

    pub fn phase(&mut self, phase: &str) {
        self.push_kv("phase", phase);
    }

    pub fn opcode(&mut self, opcode: &str) {
        self.push_kv("opcode", opcode);
    }

    pub fn seq(&mut self, seq: u64) {
        let _ = write!(self.buf, "seq=0x{:016x} ", seq);
    }

    pub fn wait_seq(&mut self, seq: u64) {
        let _ = write!(self.buf, "wait_seq=0x{:016x} ", seq);
    }

    pub fn token(&mut self, token: u64) {
        let _ = write!(self.buf, "token=0x{:016x} ", token);
    }

    pub fn pid(&mut self, pid: u64) {
        let _ = write!(self.buf, "pid={} ", pid);
    }

    pub fn guard_id(&mut self, guard_id: u64) {
        let _ = write!(self.buf, "guard_id={} ", guard_id);
    }

    pub fn namespace(&mut self, ns: u32) {
        let _ = write!(self.buf, "namespace=0x{:08x} ", ns);
    }

    pub fn status(&mut self, status: u32) {
        let _ = write!(self.buf, "status=0x{:08x} ", status);
    }

    pub fn bool_flag(&mut self, key: &str, value: bool) {
        self.push_kv(key, if value { "1" } else { "0" });
    }

    pub fn dec(&mut self, key: &str, value: u64) {
        let _ = write!(self.buf, "{}={} ", key, value);
    }

    pub fn hex(&mut self, key: &str, value: u64) {
        let _ = write!(self.buf, "{}=0x{:016x} ", key, value);
    }

    pub fn note(&mut self, key: &str, value: &str) {
        self.push_kv(key, value);
    }

    pub fn finish(mut self) -> String<512> {
        while self.buf.as_bytes().last().copied() == Some(b' ') {
            self.buf.pop();
        }
        self.buf
    }
}

pub fn format_storage_log(
    component: &str,
    event: &str,
    build: impl FnOnce(&mut StorageLogBuilder),
) -> String<512> {
    let mut builder = StorageLogBuilder::new(component, event);
    build(&mut builder);
    builder.finish()
}

fn next_storage_trace_id() -> u64 {
    let seq = STORAGE_LOG_TRACE_SEQ
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1);
    if seq == 0 { 1 } else { seq }
}

#[cfg(test)]
mod tests {
    use super::{COMPONENT_STORAGEOS, format_storage_log};

    fn extract_trace_id_hex(line: &str) -> Option<&str> {
        let marker = "trace_id=0x";
        let start = line.find(marker)? + marker.len();
        let end = start + 16;
        line.get(start..end)
    }

    fn parse_trace_id(line: &str) -> Option<u64> {
        let hex = extract_trace_id_hex(line)?;
        if !hex.as_bytes().iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        u64::from_str_radix(hex, 16).ok()
    }

    #[test]
    fn storage_log_includes_trace_id_standard_field() {
        let line = format_storage_log(COMPONENT_STORAGEOS, "completion_ready", |log| {
            log.seq(7);
            log.status(0);
        });
        let s = line.as_str();
        assert!(s.starts_with("[STORAGELOG][component=storageos] event=completion_ready "));
        assert!(s.contains("trace_id=0x"));
        assert!(s.contains("seq=0x0000000000000007"));
        assert!(s.contains("status=0x00000000"));
        assert!(!s.ends_with(' '));
        assert!(parse_trace_id(s).is_some());
    }

    #[test]
    fn storage_log_trace_id_is_non_zero_and_unique() {
        let first = format_storage_log(COMPONENT_STORAGEOS, "first", |_| {});
        let second = format_storage_log(COMPONENT_STORAGEOS, "second", |_| {});
        let first_trace = parse_trace_id(first.as_str()).expect("trace_id in first log");
        let second_trace = parse_trace_id(second.as_str()).expect("trace_id in second log");
        assert_ne!(first_trace, 0);
        assert_ne!(second_trace, 0);
        assert_ne!(first_trace, second_trace);
    }
}
