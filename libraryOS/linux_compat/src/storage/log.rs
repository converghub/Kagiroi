use alloc::string::String;
use core::fmt::Write;

const STORAGELOG_PREFIX: &str = "[STORAGELOG]";
pub const COMPONENT_DISPLAYOS: &str = "displayos";
pub const COMPONENT_STORAGEOS: &str = "storageos";
pub const COMPONENT_KERNEL: &str = "kernel";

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

fn push_quoted_value(buf: &mut String, value: &str) {
    buf.push('"');
    for &b in value.as_bytes() {
        match b {
            b'\\' => buf.push_str("\\\\"),
            b'"' => buf.push_str("\\\""),
            b'\n' => buf.push_str("\\n"),
            b'\r' => buf.push_str("\\r"),
            b'\t' => buf.push_str("\\t"),
            0x20..=0x7E => buf.push(b as char),
            _ => {
                let _ = write!(buf, "\\x{:02x}", b);
            }
        }
    }
    buf.push('"');
}

fn push_value(buf: &mut String, value: &str) {
    if token_value_ok(value) {
        buf.push_str(value);
    } else {
        push_quoted_value(buf, value);
    }
}

pub struct StorageLogBuilder {
    buf: String,
}

impl StorageLogBuilder {
    pub fn new(component: &str, event: &str) -> Self {
        let mut buf = String::new();
        buf.push_str(STORAGELOG_PREFIX);
        buf.push_str("[component=");
        push_value(&mut buf, component);
        buf.push_str("] event=");
        push_value(&mut buf, event);
        buf.push(' ');
        Self { buf }
    }

    pub fn phase(&mut self, phase: &str) {
        self.push_kv("phase", phase);
    }

    pub fn opcode(&mut self, opcode: &str) {
        self.push_kv("opcode", opcode);
    }

    pub fn seq(&mut self, seq: u64) {
        self.push_hex64("seq", seq);
    }

    pub fn wait_seq(&mut self, seq: u64) {
        self.push_hex64("wait_seq", seq);
    }

    pub fn token(&mut self, token: u64) {
        self.push_hex64("token", token);
    }

    pub fn pid(&mut self, pid: u64) {
        self.push_dec("pid", pid);
    }

    pub fn guard_id(&mut self, guard_id: u64) {
        self.push_dec("guard_id", guard_id);
    }

    pub fn dec(&mut self, key: &str, value: u64) {
        self.push_dec(key, value);
    }

    pub fn hex(&mut self, key: &str, value: u64) {
        self.push_hex64(key, value);
    }

    pub fn namespace(&mut self, ns: u32) {
        self.push_hex32("namespace", ns);
    }

    pub fn status(&mut self, status: u32) {
        self.push_hex32("status", status);
    }

    pub fn bool_flag(&mut self, key: &str, flag: bool) {
        self.push_kv(key, if flag { "1" } else { "0" });
    }

    pub fn note(&mut self, key: &str, value: &str) {
        self.push_kv(key, value);
    }

    fn push_kv(&mut self, key: &str, value: &str) {
        self.buf.push_str(key);
        self.buf.push('=');
        push_value(&mut self.buf, value);
        self.buf.push(' ');
    }

    fn push_dec(&mut self, key: &str, value: u64) {
        let _ = write!(self.buf, "{}={} ", key, value);
    }

    fn push_hex64(&mut self, key: &str, value: u64) {
        let _ = write!(self.buf, "{}=0x{:016x} ", key, value);
    }

    fn push_hex32(&mut self, key: &str, value: u32) {
        let _ = write!(self.buf, "{}=0x{:08x} ", key, value);
    }

    pub fn finish(mut self) -> String {
        while self.buf.ends_with(' ') {
            self.buf.pop();
        }
        self.buf
    }
}

pub fn format_storage_log(
    component: &str,
    event: &str,
    build: impl FnOnce(&mut StorageLogBuilder),
) -> String {
    let mut builder = StorageLogBuilder::new(component, event);
    build(&mut builder);
    builder.finish()
}
